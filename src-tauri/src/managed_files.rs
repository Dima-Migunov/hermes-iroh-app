//! Managed-files streaming transport, upload-session registry, and atomic local
//! download files.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use iroh::endpoint::{RecvStream, SendStream};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::downloads::{safe_file_name, truncate_component};
use crate::errors::{map_iroh_error_with, AppError, ErrorCode};
use crate::iroh::client::IrohClient;
use crate::protocol::{
    managed_files_unsupported_error, parse_files_delete_response, parse_files_list_response,
    parse_files_mkdir_response, parse_files_read_start_response, parse_files_upload_ready_response,
    parse_files_upload_response, serialize_files_delete_request, serialize_files_list_request,
    serialize_files_mkdir_request, serialize_files_read_request, serialize_files_upload_request,
    ManagedFileEntry, ManagedFileListing, ManagedFileReadStart, MANAGED_FILES_CHUNK_BYTES,
    MAX_FILES_LIST_BYTES, MAX_MANAGED_FILES_LINE_BYTES, MAX_MANAGED_FILE_BYTES,
    MAX_UPLOAD_CHUNK_BYTES,
};
use crate::storage::atomic_file::sync_parent_dir;

const MAX_DOWNLOAD_COMPONENT_BYTES: usize = 255;

/// Maximum number of live upload sessions held in app memory.
pub const MAX_UPLOAD_SESSIONS: usize = 4;
/// Abandoned upload sessions are pruned after this idle period.
pub const UPLOAD_SESSION_IDLE_TTL: Duration = Duration::from_secs(120);

fn transfer_timeout_error() -> AppError {
    AppError::new(ErrorCode::Timeout, "The file transfer timed out.")
}

fn incomplete_transfer_error() -> AppError {
    AppError::protocol("The server ended the file transfer before sending the declared size.")
}

fn extra_transfer_error() -> AppError {
    AppError::protocol("The server sent more bytes than declared.")
}

fn map_io(error: &std::io::Error) -> AppError {
    map_iroh_error_with(error, false)
}

/// Destination abstraction for a streamed download. Local commands write to an
/// atomic temporary file; tests can collect chunks in memory.
pub trait FileSink {
    fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), AppError>;
}

impl FileSink for Vec<u8> {
    fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), AppError> {
        self.extend_from_slice(chunk);
        Ok(())
    }
}

/// Buffered line reader that preserves bytes read past a header newline so a
/// coalesced header and raw body are not lost.
#[derive(Default)]
pub struct LineBuffer {
    buffer: Vec<u8>,
}

impl LineBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_buffered(&self) -> bool {
        !self.buffer.is_empty()
    }

    pub async fn read_line<R: AsyncRead + Unpin>(
        &mut self,
        reader: &mut R,
        limit: usize,
        timeout: Duration,
    ) -> Result<String, AppError> {
        loop {
            if let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
                if position > limit {
                    return Err(AppError::protocol(format!(
                        "A file response line exceeded the {limit}-byte limit."
                    )));
                }
                let mut line: Vec<u8> = self.buffer.drain(..=position).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return String::from_utf8(line)
                    .map_err(|_| AppError::protocol("The server sent an invalid file response."));
            }
            if self.buffer.len() > limit {
                return Err(AppError::protocol(format!(
                    "A file response line exceeded the {limit}-byte limit."
                )));
            }
            let mut chunk = [0u8; 4096];
            let read = tokio::time::timeout(timeout, reader.read(&mut chunk))
                .await
                .map_err(|_| transfer_timeout_error())?
                .map_err(|error| map_io(&error))?;
            if read == 0 {
                return Err(AppError::new(
                    ErrorCode::ConnectionClosed,
                    "The server closed the connection during the file operation.",
                ));
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }

    /// Drains bytes buffered after a header line, then copies exactly `remaining`
    /// bytes in at most 256 KiB reads with a per-read idle timeout.
    pub async fn copy_exact<R, S>(
        &mut self,
        reader: &mut R,
        mut remaining: u64,
        sink: &mut S,
        timeout: Duration,
    ) -> Result<(), AppError>
    where
        R: AsyncRead + Unpin,
        S: FileSink,
    {
        if !self.buffer.is_empty() {
            let buffered = std::mem::take(&mut self.buffer);
            if buffered.len() as u64 > remaining {
                return Err(extra_transfer_error());
            }
            sink.write_chunk(&buffered)?;
            remaining -= buffered.len() as u64;
        }
        let mut scratch = vec![0u8; MANAGED_FILES_CHUNK_BYTES];
        while remaining > 0 {
            let want = (remaining as usize).min(scratch.len());
            let read = tokio::time::timeout(timeout, reader.read(&mut scratch[..want]))
                .await
                .map_err(|_| transfer_timeout_error())?
                .map_err(|error| map_io(&error))?;
            if read == 0 {
                return Err(incomplete_transfer_error());
            }
            sink.write_chunk(&scratch[..read])?;
            remaining -= read as u64;
        }
        Ok(())
    }

    /// Confirms no extra bytes follow the declared size.
    pub async fn expect_eof<R: AsyncRead + Unpin>(
        &mut self,
        reader: &mut R,
        timeout: Duration,
    ) -> Result<(), AppError> {
        if !self.buffer.is_empty() {
            return Err(extra_transfer_error());
        }
        let mut probe = [0u8; 1];
        let read = tokio::time::timeout(timeout, reader.read(&mut probe))
            .await
            .map_err(|_| transfer_timeout_error())?
            .map_err(|error| map_io(&error))?;
        if read > 0 {
            return Err(extra_transfer_error());
        }
        Ok(())
    }
}

/// Writes all bytes with the file transfer's per-write idle timeout.
pub async fn write_all_bounded<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
    timeout: Duration,
) -> Result<(), AppError> {
    match tokio::time::timeout(timeout, writer.write_all(bytes)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(map_io(&error)),
        Err(_) => Err(transfer_timeout_error()),
    }
}

/// One accepted remote read stream, positioned after its `files_read_start` line.
pub struct ManagedFileReadTransfer {
    header: ManagedFileReadStart,
    send: SendStream,
    recv: RecvStream,
    lines: LineBuffer,
    timeout: Duration,
    finished: bool,
    aborted: bool,
}

impl ManagedFileReadTransfer {
    pub fn header(&self) -> &ManagedFileReadStart {
        &self.header
    }

    pub async fn copy_to(
        mut self,
        sink: &mut impl FileSink,
    ) -> Result<ManagedFileReadStart, AppError> {
        let copied = match self
            .lines
            .copy_exact(&mut self.recv, self.header.size, sink, self.timeout)
            .await
        {
            Ok(()) => self.lines.expect_eof(&mut self.recv, self.timeout).await,
            Err(error) => Err(error),
        };
        match copied {
            Ok(()) => {
                self.finished = true;
                let _ = self.send.finish();
                Ok(self.header.clone())
            }
            Err(error) => {
                self.abort();
                Err(error)
            }
        }
    }

    fn abort(&mut self) {
        if !self.aborted {
            self.aborted = true;
            let _ = self.send.reset(0u32.into());
            let _ = self.recv.stop(0u32.into());
        }
    }
}

impl Drop for ManagedFileReadTransfer {
    fn drop(&mut self) {
        if !self.finished {
            self.abort();
        }
    }
}

/// One active upload stream. Bytes are only sent after the server's
/// `files_upload_ready` line; the accumulated size can never exceed the declared
/// size.
pub struct ManagedFileUpload {
    send: SendStream,
    recv: RecvStream,
    lines: LineBuffer,
    declared: u64,
    received: u64,
    timeout: Duration,
    finished: bool,
    aborted: bool,
}

impl ManagedFileUpload {
    pub fn declared(&self) -> u64 {
        self.declared
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    pub async fn write_chunk(&mut self, bytes: &[u8]) -> Result<(), AppError> {
        if bytes.is_empty() {
            let error = AppError::configuration("The upload chunk is empty.");
            self.abort();
            return Err(error);
        }
        if bytes.len() > MAX_UPLOAD_CHUNK_BYTES {
            let error = AppError::configuration("The upload chunk exceeds 1 MiB.");
            self.abort();
            return Err(error);
        }
        let Some(next) = self.received.checked_add(bytes.len() as u64) else {
            let error = AppError::configuration("The upload exceeds its declared size.");
            self.abort();
            return Err(error);
        };
        if next > self.declared || next > MAX_MANAGED_FILE_BYTES {
            let error = AppError::configuration("The upload exceeds its declared size.");
            self.abort();
            return Err(error);
        }
        match write_all_bounded(&mut self.send, bytes, self.timeout).await {
            Ok(()) => {
                self.received = next;
                Ok(())
            }
            Err(error) => {
                self.abort();
                Err(error)
            }
        }
    }

    pub async fn finish(mut self) -> Result<ManagedFileEntry, AppError> {
        if self.received != self.declared {
            self.abort();
            return Err(AppError::configuration(
                "The upload ended before all bytes were sent.",
            ));
        }
        if self.send.finish().is_err() {
            self.abort();
            return Err(AppError::new(
                ErrorCode::ConnectionClosed,
                "The upload connection was closed.",
            ));
        }
        let line = match self
            .lines
            .read_line(&mut self.recv, MAX_MANAGED_FILES_LINE_BYTES, self.timeout)
            .await
        {
            Ok(line) => line,
            Err(error) => {
                self.abort();
                return Err(error);
            }
        };
        let result = match parse_files_upload_response(&line) {
            Ok(result) => result,
            Err(error) => {
                self.abort();
                return Err(error);
            }
        };
        if self.lines.has_buffered() {
            self.abort();
            return Err(AppError::protocol(
                "The server sent trailing data after the upload response.",
            ));
        }
        let mut probe = [0u8; 1];
        match tokio::time::timeout(self.timeout, self.recv.read(&mut probe)).await {
            Ok(Ok(None)) => {
                self.finished = true;
                let _ = self.recv.stop(0u32.into());
                Ok(result.entry)
            }
            Ok(Ok(Some(_))) => {
                self.abort();
                Err(AppError::protocol(
                    "The server sent trailing data after the upload response.",
                ))
            }
            Ok(Err(error)) => {
                self.abort();
                Err(map_iroh_error_with(&error, false))
            }
            Err(_) => {
                self.abort();
                Err(transfer_timeout_error())
            }
        }
    }

    pub fn cancel(mut self) {
        self.abort();
    }

    fn abort(&mut self) {
        if !self.aborted {
            self.aborted = true;
            let _ = self.send.reset(0u32.into());
            let _ = self.recv.stop(0u32.into());
        }
    }
}

impl Drop for ManagedFileUpload {
    fn drop(&mut self) {
        if !self.finished {
            self.abort();
        }
    }
}

impl IrohClient {
    async fn managed_files_stream(&self) -> Result<(SendStream, RecvStream), AppError> {
        let features = self.managed_files_features().await?;
        if !features.managed_files {
            return Err(managed_files_unsupported_error());
        }
        self.open_managed_files_stream().await
    }

    async fn send_managed_line_request<T, F>(
        &self,
        request: String,
        limit: usize,
        parse: F,
    ) -> Result<T, AppError>
    where
        F: FnOnce(&str) -> Result<T, AppError>,
    {
        let timeout = self.managed_files_timeout();
        let (mut send, mut recv) = self.managed_files_stream().await?;
        let result = async {
            write_all_bounded(&mut send, request.as_bytes(), timeout).await?;
            let _ = send.finish();
            let mut lines = LineBuffer::new();
            let line = lines.read_line(&mut recv, limit, timeout).await?;
            parse(&line)
        }
        .await;
        if result.is_err() {
            let _ = send.reset(0u32.into());
            let _ = recv.stop(0u32.into());
        }
        result
    }

    pub async fn list_managed_files(
        &self,
        path: Option<&str>,
    ) -> Result<ManagedFileListing, AppError> {
        let request = serialize_files_list_request(path)?;
        self.send_managed_line_request(request, MAX_FILES_LIST_BYTES, parse_files_list_response)
            .await
    }

    pub async fn create_managed_directory(&self, path: &str) -> Result<ManagedFileEntry, AppError> {
        let request = serialize_files_mkdir_request(path)?;
        self.send_managed_line_request(request, MAX_MANAGED_FILES_LINE_BYTES, |line| {
            parse_files_mkdir_response(line).map(|result| result.entry)
        })
        .await
    }

    pub async fn delete_managed_path(&self, path: &str, recursive: bool) -> Result<(), AppError> {
        let request = serialize_files_delete_request(path, recursive)?;
        self.send_managed_line_request(request, MAX_MANAGED_FILES_LINE_BYTES, |line| {
            parse_files_delete_response(line).map(|_| ())
        })
        .await
    }

    pub async fn open_managed_file_read(
        &self,
        path: &str,
    ) -> Result<ManagedFileReadTransfer, AppError> {
        let request = serialize_files_read_request(path)?;
        let timeout = self.managed_files_timeout();
        let (mut send, mut recv) = self.managed_files_stream().await?;
        let mut lines = LineBuffer::new();
        let header = async {
            write_all_bounded(&mut send, request.as_bytes(), timeout).await?;
            let _ = send.finish();
            let line = lines
                .read_line(&mut recv, MAX_MANAGED_FILES_LINE_BYTES, timeout)
                .await?;
            parse_files_read_start_response(&line)
        }
        .await;
        match header {
            Ok(header) => Ok(ManagedFileReadTransfer {
                header,
                send,
                recv,
                lines,
                timeout,
                finished: false,
                aborted: false,
            }),
            Err(error) => {
                let _ = send.reset(0u32.into());
                let _ = recv.stop(0u32.into());
                Err(error)
            }
        }
    }

    pub async fn begin_managed_file_upload(
        &self,
        path: &str,
        size: u64,
    ) -> Result<ManagedFileUpload, AppError> {
        let request = serialize_files_upload_request(path, size)?;
        let timeout = self.managed_files_timeout();
        let (mut send, mut recv) = self.managed_files_stream().await?;
        let mut lines = LineBuffer::new();
        let ready = async {
            write_all_bounded(&mut send, request.as_bytes(), timeout).await?;
            let line = lines
                .read_line(&mut recv, MAX_MANAGED_FILES_LINE_BYTES, timeout)
                .await?;
            parse_files_upload_ready_response(&line)
        }
        .await;
        match ready {
            Ok(_) => Ok(ManagedFileUpload {
                send,
                recv,
                lines,
                declared: size,
                received: 0,
                timeout,
                finished: false,
                aborted: false,
            }),
            Err(error) => {
                let _ = send.reset(0u32.into());
                let _ = recv.stop(0u32.into());
                Err(error)
            }
        }
    }
}

pub fn upload_unknown_error() -> AppError {
    AppError::not_found("The upload session has expired or was cancelled.")
}

struct UploadEntry {
    upload: ManagedFileUpload,
    last_used: Instant,
}

/// Live upload sessions keyed by their unguessable UUID. The registry is bounded
/// in count and evicts idle sessions; eviction and clearing cancel sessions
/// outside the lock.
pub struct UploadRegistry {
    sessions: Mutex<HashMap<String, UploadEntry>>,
    max_sessions: usize,
    idle_ttl: Duration,
}

impl UploadRegistry {
    pub fn new() -> Self {
        Self::with_limits(MAX_UPLOAD_SESSIONS, UPLOAD_SESSION_IDLE_TTL)
    }

    fn with_limits(max_sessions: usize, idle_ttl: Duration) -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            max_sessions: max_sessions.max(1),
            idle_ttl,
        }
    }

    pub fn insert(&self, id: String, upload: ManagedFileUpload) {
        let mut removed = Vec::new();
        {
            let mut map = self.lock();
            let now = Instant::now();
            removed.extend(self.take_expired_locked(&mut map, now));
            if let Some(previous) = map.remove(&id) {
                removed.push(previous.upload);
            }
            if map.len() >= self.max_sessions {
                if let Some(oldest_id) = map
                    .iter()
                    .min_by_key(|(_, entry)| entry.last_used)
                    .map(|(id, _)| id.clone())
                {
                    if let Some(entry) = map.remove(&oldest_id) {
                        removed.push(entry.upload);
                    }
                }
            }
            map.insert(
                id,
                UploadEntry {
                    upload,
                    last_used: now,
                },
            );
        }
        for upload in removed {
            upload.cancel();
        }
    }

    pub fn take(&self, id: &str) -> Result<ManagedFileUpload, AppError> {
        let expired;
        let result;
        {
            let mut map = self.lock();
            let now = Instant::now();
            expired = self.take_expired_locked(&mut map, now);
            result = map.remove(id).map(|entry| entry.upload);
        }
        for upload in expired {
            upload.cancel();
        }
        result.ok_or_else(upload_unknown_error)
    }

    /// Cancels every session; used on disconnect, connection loss, and shutdown.
    pub fn clear(&self) {
        let sessions = {
            let mut map = self.lock();
            std::mem::take(&mut *map)
        };
        for (_, entry) in sessions {
            entry.upload.cancel();
        }
    }

    pub fn len(&self) -> usize {
        self.sweep_expired();
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn sweep_expired(&self) {
        let expired = {
            let mut map = self.lock();
            let now = Instant::now();
            self.take_expired_locked(&mut map, now)
        };
        for upload in expired {
            upload.cancel();
        }
    }

    fn take_expired_locked(
        &self,
        map: &mut HashMap<String, UploadEntry>,
        now: Instant,
    ) -> Vec<ManagedFileUpload> {
        let expired_ids: Vec<String> = map
            .iter()
            .filter(|(_, entry)| now.duration_since(entry.last_used) >= self.idle_ttl)
            .map(|(id, _)| id.clone())
            .collect();
        expired_ids
            .into_iter()
            .filter_map(|id| map.remove(&id))
            .map(|entry| entry.upload)
            .collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, UploadEntry>> {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Default for UploadRegistry {
    fn default() -> Self {
        Self::new()
    }
}

fn portable_download_base(display_name: &str) -> String {
    let cleaned = safe_file_name(display_name);
    let truncated = truncate_component(&cleaned, MAX_DOWNLOAD_COMPONENT_BYTES);
    let trimmed = truncated.trim_end_matches([' ', '.']);
    if trimmed.is_empty() {
        "file".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn split_extension(base: &str) -> (&str, &str) {
    match base.rfind('.') {
        Some(position) if position > 0 && position + 1 < base.len() => {
            (&base[..position], &base[position..])
        }
        _ => (base, ""),
    }
}

fn candidate_download_name(base: &str, index: u32) -> String {
    if index == 0 {
        return truncate_component(base, MAX_DOWNLOAD_COMPONENT_BYTES);
    }
    let suffix = format!(" ({index})");
    let (stem, extension) = split_extension(base);
    let extension_limit = MAX_DOWNLOAD_COMPONENT_BYTES.saturating_sub(suffix.len() + 1);
    let extension = if extension.len() > extension_limit {
        truncate_component(extension, extension_limit)
    } else {
        extension.to_owned()
    };
    let stem_limit = MAX_DOWNLOAD_COMPONENT_BYTES.saturating_sub(suffix.len() + extension.len());
    let stem = truncate_component(stem, stem_limit);
    let stem = stem.trim_end_matches([' ', '.']);
    let stem = if stem.is_empty() { "file" } else { stem };
    let candidate = format!("{stem}{suffix}{extension}");
    truncate_component(&candidate, MAX_DOWNLOAD_COMPONENT_BYTES)
}

fn unique_download_target(
    directory: &Path,
    base: &str,
) -> Result<(PathBuf, std::fs::File), AppError> {
    for index in 0..10_000u32 {
        let candidate = directory.join(candidate_download_name(base, index));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(AppError::internal("The file could not be saved.")),
        }
    }
    Err(AppError::internal("The file could not be saved."))
}

/// Streams a download into a sibling `.part` file, verifies the exact byte
/// count, fsyncs, and renames it atomically under a unique portable name.
pub struct AtomicDownload {
    directory: PathBuf,
    display_name: String,
    temp_path: PathBuf,
    file: Option<std::fs::File>,
    expected: u64,
    written: u64,
    committed: bool,
}

impl AtomicDownload {
    pub fn create(directory: &Path, display_name: &str, expected: u64) -> Result<Self, AppError> {
        if expected > MAX_MANAGED_FILE_BYTES {
            return Err(AppError::configuration(
                "The file exceeds the 100 MiB limit.",
            ));
        }
        std::fs::create_dir_all(directory)
            .map_err(|_| AppError::internal("The Downloads folder could not be created."))?;
        let temp_path = directory.join(format!(".hermes-download-{}.part", uuid::Uuid::new_v4()));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|_| AppError::internal("The file could not be saved."))?;
        Ok(Self {
            directory: directory.to_path_buf(),
            display_name: display_name.to_owned(),
            temp_path,
            file: Some(file),
            expected,
            written: 0,
            committed: false,
        })
    }

    pub fn finish(mut self) -> Result<PathBuf, AppError> {
        if self.written != self.expected {
            return Err(AppError::internal("The downloaded file was incomplete."));
        }
        let mut file = self
            .file
            .take()
            .ok_or_else(|| AppError::internal("The file could not be saved."))?;
        file.flush()
            .map_err(|_| AppError::internal("The file could not be saved."))?;
        file.sync_all()
            .map_err(|_| AppError::internal("The file could not be saved."))?;
        drop(file);
        let base = portable_download_base(&self.display_name);
        let (target, reservation) = unique_download_target(&self.directory, &base)?;
        drop(reservation);
        #[cfg(windows)]
        {
            // Windows refuses to rename over an existing placeholder.
            let _ = std::fs::remove_file(&target);
        }
        if std::fs::rename(&self.temp_path, &target).is_err() {
            let _ = std::fs::remove_file(&target);
            return Err(AppError::internal("The file could not be saved."));
        }
        let _ = sync_parent_dir(&self.directory);
        self.committed = true;
        Ok(target)
    }
}

impl FileSink for AtomicDownload {
    fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), AppError> {
        let next = self
            .written
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| AppError::internal("The file could not be saved."))?;
        if next > self.expected {
            return Err(extra_transfer_error());
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| AppError::internal("The file could not be saved."))?;
        file.write_all(chunk)
            .map_err(|_| AppError::internal("The file could not be saved."))?;
        self.written = next;
        Ok(())
    }
}

impl Drop for AtomicDownload {
    fn drop(&mut self) {
        if !self.committed {
            self.file.take();
            let _ = std::fs::remove_file(&self.temp_path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::ErrorCode;
    use crate::iroh::client::StatusCallback;
    use crate::protocol::ClientConfig;
    use iroh::endpoint::presets;
    use iroh::SecretKey;
    use iroh_tickets::endpoint::EndpointTicket;
    use std::future::Future;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio::io::{duplex, AsyncWriteExt};

    fn client_for(ticket: String) -> IrohClient {
        let config = ClientConfig {
            server_ticket: Some(ticket),
            server_node_id: None,
            relay_url: None,
        };
        IrohClient::new(
            SecretKey::generate(),
            Arc::new(move || config.clone()),
            None::<StatusCallback>,
            Some(Duration::from_secs(15)),
        )
    }

    fn test_hello_features() -> serde_json::Value {
        serde_json::json!({
            "type": "hello",
            "protocol": 4,
            "features": ["attachments", "managed-files"]
        })
    }

    async fn write_line(send: &mut SendStream, value: serde_json::Value) {
        let line = format!("{value}\n");
        let _ = send.write_all(line.as_bytes()).await;
    }

    async fn read_line(recv: &mut RecvStream) -> String {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        while !buffer.contains(&b'\n') {
            match recv.read(&mut chunk).await {
                Ok(Some(size)) => buffer.extend_from_slice(&chunk[..size]),
                Ok(None) | Err(_) => break,
            }
        }
        String::from_utf8_lossy(&buffer).into_owned()
    }

    async fn start_managed_test_server<F, Fut>(on_upload: F) -> (iroh::Endpoint, String)
    where
        F: Fn(iroh::endpoint::Connection, SendStream, RecvStream, serde_json::Value) -> Fut
            + Send
            + Sync
            + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let endpoint = iroh::Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![crate::protocol::ALPN_PROTOCOL.to_vec()])
            .bind_addr("127.0.0.1:0")
            .expect("bind")
            .bind()
            .await
            .expect("endpoint");
        let ticket = EndpointTicket::new(endpoint.addr()).to_string();
        let accepting = endpoint.clone();
        let on_upload = Arc::new(on_upload);
        tokio::spawn(async move {
            while let Some(incoming) = accepting.accept().await {
                let Ok(connection) = incoming.await else {
                    continue;
                };
                let on_upload = Arc::clone(&on_upload);
                tokio::spawn(async move {
                    loop {
                        let Ok((mut send, mut recv)) = connection.accept_bi().await else {
                            break;
                        };
                        let line = read_line(&mut recv).await;
                        let Ok(request) = serde_json::from_str::<serde_json::Value>(line.trim())
                        else {
                            break;
                        };
                        if request["type"] == "hello" {
                            write_line(&mut send, test_hello_features()).await;
                            let _ = send.finish();
                        } else {
                            let on_upload = Arc::clone(&on_upload);
                            let connection = connection.clone();
                            tokio::spawn(async move {
                                on_upload(connection, send, recv, request).await;
                            });
                        }
                    }
                });
            }
        });
        (endpoint, ticket)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn streams_coalesced_header_and_body_and_exact_size() {
        let (mut writer, mut reader) = duplex(1024);
        let header = br#"{"type":"files_read_start","path":"/a","name":"a","size":5,"mime_type":"text/plain"}"#;
        let mut bytes = header.to_vec();
        bytes.push(b'\n');
        bytes.extend_from_slice(b"hello");
        writer.write_all(&bytes).await.expect("write");
        drop(writer);

        let mut lines = LineBuffer::new();
        let line = lines
            .read_line(
                &mut reader,
                MAX_MANAGED_FILES_LINE_BYTES,
                Duration::from_secs(1),
            )
            .await
            .expect("header line");
        assert!(line.contains("files_read_start"));
        let mut sink = Vec::new();
        lines
            .copy_exact(&mut reader, 5, &mut sink, Duration::from_secs(1))
            .await
            .expect("body");
        assert_eq!(sink, b"hello");
        lines
            .expect_eof(&mut reader, Duration::from_secs(1))
            .await
            .expect("eof");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn copies_more_than_one_chunk_and_rejects_extra_bytes() {
        let size = MANAGED_FILES_CHUNK_BYTES * 2 + 17;
        let payload: Vec<u8> = (0..size).map(|index| (index % 251) as u8).collect();
        let (mut writer, mut reader) = duplex(4096);
        let header = format!("{{\"type\":\"files_read_start\",\"path\":\"/a\",\"name\":\"a\",\"size\":{size},\"mime_type\":\"application/octet-stream\"}}\n");
        let expected_payload = payload.clone();
        let task = tokio::spawn(async move {
            writer.write_all(header.as_bytes()).await.expect("header");
            writer.write_all(&payload).await.expect("payload");
        });
        let mut lines = LineBuffer::new();
        lines
            .read_line(
                &mut reader,
                MAX_MANAGED_FILES_LINE_BYTES,
                Duration::from_secs(1),
            )
            .await
            .expect("header");
        let mut sink = Vec::new();
        lines
            .copy_exact(&mut reader, size as u64, &mut sink, Duration::from_secs(1))
            .await
            .expect("copy");
        assert_eq!(sink, expected_payload);
        lines
            .expect_eof(&mut reader, Duration::from_secs(1))
            .await
            .expect("eof");
        task.await.expect("writer task");

        let (mut writer, mut reader) = duplex(1024);
        writer
            .write_all(b"{\"type\":\"files_read_start\",\"path\":\"/a\",\"name\":\"a\",\"size\":3,\"mime_type\":\"text/plain\"}\nhello")
            .await
            .expect("write");
        drop(writer);
        let mut lines = LineBuffer::new();
        lines
            .read_line(
                &mut reader,
                MAX_MANAGED_FILES_LINE_BYTES,
                Duration::from_secs(1),
            )
            .await
            .expect("header");
        let mut sink = Vec::new();
        let error = lines
            .copy_exact(&mut reader, 1, &mut sink, Duration::from_secs(1))
            .await
            .expect_err("buffered extra bytes");
        assert!(error.message.contains("more bytes"));
        assert!(sink.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rejects_extra_bytes_after_declared_size() {
        let (mut writer, mut reader) = duplex(1024);
        writer
            .write_all(b"{\"type\":\"files_read_start\",\"path\":\"/a\",\"name\":\"a\",\"size\":3,\"mime_type\":\"text/plain\"}\nabcdef")
            .await
            .expect("write");
        drop(writer);
        let mut lines = LineBuffer::new();
        let line = lines
            .read_line(
                &mut reader,
                MAX_MANAGED_FILES_LINE_BYTES,
                Duration::from_secs(1),
            )
            .await
            .expect("line");
        assert!(line.contains("files_read_start"));
        let mut sink = Vec::new();
        let error = lines
            .copy_exact(&mut reader, 3, &mut sink, Duration::from_secs(1))
            .await
            .expect_err("extra bytes");
        assert_eq!(error.code, ErrorCode::Protocol);
        assert!(error.message.contains("more bytes"));
        assert!(sink.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rejects_late_extra_bytes_after_exact_copy() {
        let (mut writer, mut reader) = duplex(1024);
        writer
            .write_all(b"{\"type\":\"files_read_start\",\"path\":\"/a\",\"name\":\"a\",\"size\":5,\"mime_type\":\"text/plain\"}\n")
            .await
            .expect("header");
        let mut lines = LineBuffer::new();
        lines
            .read_line(
                &mut reader,
                MAX_MANAGED_FILES_LINE_BYTES,
                Duration::from_secs(1),
            )
            .await
            .expect("header line");
        writer.write_all(b"hello").await.expect("body");
        let mut sink = Vec::new();
        lines
            .copy_exact(&mut reader, 5, &mut sink, Duration::from_secs(1))
            .await
            .expect("body copy");
        assert_eq!(sink, b"hello");
        writer.write_all(b"!").await.expect("late extra byte");
        let error = lines
            .expect_eof(&mut reader, Duration::from_secs(1))
            .await
            .expect_err("late extra byte");
        assert_eq!(error.code, ErrorCode::Protocol);
        assert!(error.message.contains("more bytes"));
        drop(writer);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reports_timeouts_for_stalled_reads_and_writes() {
        let (mut writer, mut reader) = duplex(1024);
        writer
            .write_all(b"{\"type\":\"files_read_start\",\"path\":\"/a\",\"name\":\"a\",\"size\":5,\"mime_type\":\"text/plain\"}\n")
            .await
            .expect("write");
        let mut lines = LineBuffer::new();
        lines
            .read_line(
                &mut reader,
                MAX_MANAGED_FILES_LINE_BYTES,
                Duration::from_secs(1),
            )
            .await
            .expect("header");
        let mut sink = Vec::new();
        let error = lines
            .copy_exact(&mut reader, 5, &mut sink, Duration::from_millis(50))
            .await
            .expect_err("body timeout");
        assert_eq!(error.code, ErrorCode::Timeout);
        drop(writer);

        let (mut writer, mut reader) = duplex(1024);
        writer.write_all(b"partial").await.expect("partial");
        let mut lines = LineBuffer::new();
        let error = lines
            .read_line(&mut reader, 100, Duration::from_millis(50))
            .await
            .expect_err("line timeout");
        assert_eq!(error.code, ErrorCode::Timeout);
        drop(writer);

        struct StallWriter;
        impl AsyncWrite for StallWriter {
            fn poll_write(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                _buf: &[u8],
            ) -> std::task::Poll<std::io::Result<usize>> {
                std::task::Poll::Pending
            }
            fn poll_flush(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
            fn poll_shutdown(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
        }
        let mut stalled = StallWriter;
        let error = write_all_bounded(&mut stalled, b"bytes", Duration::from_millis(50))
            .await
            .expect_err("write timeout");
        assert_eq!(error.code, ErrorCode::Timeout);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unsupported_server_opens_no_file_stream() {
        let opened_file_stream = Arc::new(AtomicBool::new(false));
        let observed_hello = Arc::new(std::sync::Mutex::new(String::new()));
        let opened = Arc::clone(&opened_file_stream);
        let hello_out = Arc::clone(&observed_hello);
        let endpoint = iroh::Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![crate::protocol::ALPN_PROTOCOL.to_vec()])
            .bind_addr("127.0.0.1:0")
            .expect("bind")
            .bind()
            .await
            .expect("endpoint");
        let ticket = EndpointTicket::new(endpoint.addr()).to_string();
        let accepting = endpoint.clone();
        tokio::spawn(async move {
            let Some(incoming) = accepting.accept().await else {
                return;
            };
            let Ok(connection) = incoming.await else {
                return;
            };
            let Ok((mut send, mut recv)) = connection.accept_bi().await else {
                return;
            };
            let line = read_line(&mut recv).await;
            *hello_out.lock().expect("hello lock") = line;
            write_line(
                &mut send,
                serde_json::json!({"type": "hello", "protocol": 4, "features": ["attachments"]}),
            )
            .await;
            let _ = send.finish();
            if let Ok(Ok((mut send, _recv))) =
                tokio::time::timeout(Duration::from_millis(250), connection.accept_bi()).await
            {
                opened.store(true, Ordering::SeqCst);
                let _ = send.finish();
            }
        });

        let client = client_for(ticket);
        let error = client
            .list_managed_files(None)
            .await
            .expect_err("unsupported");
        assert_eq!(
            error.message,
            "File management is not supported by this server."
        );
        assert!(observed_hello
            .lock()
            .expect("hello lock")
            .contains("\"managed-files\""));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!opened_file_stream.load(Ordering::SeqCst));
        client.close().await;
        endpoint.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lists_creates_and_deletes_with_mapped_errors() {
        let endpoint = iroh::Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![crate::protocol::ALPN_PROTOCOL.to_vec()])
            .bind_addr("127.0.0.1:0")
            .expect("bind")
            .bind()
            .await
            .expect("endpoint");
        let ticket = EndpointTicket::new(endpoint.addr()).to_string();
        let accepting = endpoint.clone();
        tokio::spawn(async move {
            let Some(incoming) = accepting.accept().await else {
                return;
            };
            let Ok(connection) = incoming.await else {
                return;
            };
            loop {
                let Ok((mut send, mut recv)) = connection.accept_bi().await else {
                    break;
                };
                let line = read_line(&mut recv).await;
                let request: serde_json::Value =
                    serde_json::from_str(line.trim()).expect("request json");
                match request["type"].as_str() {
                    Some("hello") => {
                        write_line(&mut send, test_hello_features()).await;
                    }
                    Some("files_list") => {
                        if request["path"] == "/denied" {
                            write_line(
                                &mut send,
                                serde_json::json!({"type": "error", "message": "path_forbidden"}),
                            )
                            .await;
                        } else {
                            let response = serde_json::json!({
                                "type": "files_list",
                                "path": "/home/user",
                                "parent": null,
                                "can_change_path": true,
                                "roots": [
                                    {"label": "Home", "path": "/home/user"},
                                    {"label": "Served files", "path": "/srv/files"}
                                ],
                                "entries": [
                                    {"name": "notes", "path": "/home/user/notes", "is_directory": true, "size": null, "mtime": 1.0, "mime_type": null},
                                    {"name": "bad", "path": "/home/user/bad", "is_directory": false}
                                ]
                            });
                            write_line(&mut send, response).await;
                        }
                    }
                    Some("files_mkdir") => {
                        write_line(
                            &mut send,
                            serde_json::json!({
                                "type": "files_mkdir",
                                "path": request["path"],
                                "entry": {
                                    "name": "notes2",
                                    "path": request["path"],
                                    "is_directory": true,
                                    "size": null,
                                    "mtime": null,
                                    "mime_type": null
                                }
                            }),
                        )
                        .await;
                    }
                    Some("files_delete") => {
                        if request["recursive"] != true {
                            write_line(
                                &mut send,
                                serde_json::json!({"type": "error", "message": "directory_not_empty"}),
                            )
                            .await;
                        } else {
                            write_line(
                                &mut send,
                                serde_json::json!({"type": "files_delete", "path": request["path"], "deleted": true}),
                            )
                            .await;
                        }
                    }
                    _ => {}
                }
                let _ = send.finish();
            }
        });

        let client = client_for(ticket);
        let listing = client
            .list_managed_files(Some("/home/user"))
            .await
            .expect("list");
        assert_eq!(listing.roots.len(), 2);
        assert_eq!(listing.roots[1].label, "Served files");
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "notes");

        let forbidden = client
            .list_managed_files(Some("/denied"))
            .await
            .expect_err("forbidden");
        assert_eq!(forbidden.message, "That location is not available.");

        let entry = client
            .create_managed_directory("/home/user/notes2")
            .await
            .expect("mkdir");
        assert!(entry.is_directory);
        assert_eq!(entry.path, "/home/user/notes2");

        let error = client
            .delete_managed_path("/home/user/notes2", false)
            .await
            .expect_err("not empty");
        assert_eq!(error.message, "The folder is not empty.");
        client
            .delete_managed_path("/home/user/notes2", true)
            .await
            .expect("recursive delete");
        client.close().await;
        endpoint.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reads_a_file_and_cleans_up_short_and_oversized_streams() {
        let download_dir = tempfile::tempdir().expect("dir");
        let endpoint = iroh::Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![crate::protocol::ALPN_PROTOCOL.to_vec()])
            .bind_addr("127.0.0.1:0")
            .expect("bind")
            .bind()
            .await
            .expect("endpoint");
        let ticket = EndpointTicket::new(endpoint.addr()).to_string();
        let accepting = endpoint.clone();
        tokio::spawn(async move {
            let Some(incoming) = accepting.accept().await else {
                return;
            };
            let Ok(connection) = incoming.await else {
                return;
            };
            loop {
                let Ok((mut send, mut recv)) = connection.accept_bi().await else {
                    break;
                };
                let line = read_line(&mut recv).await;
                let request: serde_json::Value =
                    serde_json::from_str(line.trim()).expect("request json");
                match request["type"].as_str() {
                    Some("hello") => {
                        write_line(&mut send, test_hello_features()).await;
                        let _ = send.finish();
                    }
                    Some("files_read") => {
                        match request["path"].as_str() {
                            Some("/good.txt") => {
                                write_line(
                                    &mut send,
                                    serde_json::json!({"type": "files_read_start", "path": "/good.txt", "name": "good.txt", "size": 5, "mime_type": "text/plain"}),
                                )
                                .await;
                                let _ = send.write_all(b"hello").await;
                            }
                            Some("/short.txt") => {
                                write_line(
                                    &mut send,
                                    serde_json::json!({"type": "files_read_start", "path": "/short.txt", "name": "short.txt", "size": 5, "mime_type": "text/plain"}),
                                )
                                .await;
                                let _ = send.write_all(b"he").await;
                            }
                            _ => {
                                write_line(
                                    &mut send,
                                    serde_json::json!({"type": "files_read_start", "path": "/huge", "name": "huge", "size": MAX_MANAGED_FILE_BYTES + 1, "mime_type": "application/octet-stream"}),
                                )
                                .await;
                            }
                        }
                        let _ = send.finish();
                    }
                    _ => {}
                }
            }
        });

        let client = client_for(ticket);
        let transfer = client
            .open_managed_file_read("/good.txt")
            .await
            .expect("header");
        assert_eq!(transfer.header().size, 5);
        let mut download =
            AtomicDownload::create(download_dir.path(), "good.txt", 5).expect("temp");
        transfer.copy_to(&mut download).await.expect("copy");
        let saved = download.finish().expect("finish");
        assert_eq!(std::fs::read(&saved).expect("read"), b"hello");
        assert_eq!(
            saved.file_name().and_then(|name| name.to_str()),
            Some("good.txt")
        );

        let transfer = client
            .open_managed_file_read("/short.txt")
            .await
            .expect("header");
        let mut download =
            AtomicDownload::create(download_dir.path(), "short.txt", 5).expect("temp");
        let error = transfer.copy_to(&mut download).await.expect_err("short");
        assert_eq!(error.code, ErrorCode::Protocol);
        drop(download);
        assert!(!download_dir.path().join("short.txt").exists());
        assert_eq!(
            std::fs::read_dir(download_dir.path())
                .expect("read dir")
                .count(),
            1,
            "only good.txt remains"
        );

        let error = client
            .open_managed_file_read("/huge")
            .await
            .err()
            .expect("oversize");
        assert_eq!(error.message, "The file exceeds the 100 MiB limit.");
        assert_eq!(
            std::fs::read_dir(download_dir.path())
                .expect("read dir")
                .count(),
            1
        );
        client.close().await;
        endpoint.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn uploads_wait_for_ready_transfer_exact_bytes_and_reject_extra_chunks() {
        let observed_body = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed_body_server = Arc::clone(&observed_body);
        let refusal_body = Arc::new(std::sync::Mutex::new(Vec::new()));
        let refusal_body_server = Arc::clone(&refusal_body);
        let endpoint = iroh::Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![crate::protocol::ALPN_PROTOCOL.to_vec()])
            .bind_addr("127.0.0.1:0")
            .expect("bind")
            .bind()
            .await
            .expect("endpoint");
        let ticket = EndpointTicket::new(endpoint.addr()).to_string();
        let accepting = endpoint.clone();
        tokio::spawn(async move {
            let Some(incoming) = accepting.accept().await else {
                return;
            };
            let Ok(connection) = incoming.await else {
                return;
            };
            loop {
                let Ok((mut send, mut recv)) = connection.accept_bi().await else {
                    break;
                };
                let line = read_line(&mut recv).await;
                let request: serde_json::Value =
                    serde_json::from_str(line.trim()).expect("request json");
                match request["type"].as_str() {
                    Some("hello") => {
                        write_line(&mut send, test_hello_features()).await;
                        let _ = send.finish();
                    }
                    Some("files_upload") => {
                        if request["path"] == "/forbidden.txt" {
                            write_line(
                                &mut send,
                                serde_json::json!({"type": "error", "message": "path_forbidden"}),
                            )
                            .await;
                            let _ = send.finish();
                            let mut body = Vec::new();
                            let mut chunk = [0u8; 64];
                            let _ = tokio::time::timeout(
                                Duration::from_millis(300),
                                recv.read(&mut chunk),
                            )
                            .await;
                            if let Ok(Ok(Some(size))) = tokio::time::timeout(
                                Duration::from_millis(50),
                                recv.read(&mut chunk),
                            )
                            .await
                            {
                                body.extend_from_slice(&chunk[..size]);
                            }
                            *refusal_body_server.lock().expect("lock") = body;
                            continue;
                        }
                        write_line(
                            &mut send,
                            serde_json::json!({"type": "files_upload_ready", "path": request["path"]}),
                        )
                        .await;
                        let expected = request["size"].as_u64().expect("size") as usize;
                        let mut body = Vec::new();
                        let mut chunk = [0u8; 4096];
                        while body.len() < expected {
                            match recv.read(&mut chunk).await {
                                Ok(Some(size)) => body.extend_from_slice(&chunk[..size]),
                                Ok(None) | Err(_) => break,
                            }
                        }
                        *observed_body_server.lock().expect("lock") = body.clone();
                        if request["path"] == "/short.txt" {
                            let _ = send.finish();
                            continue;
                        }
                        write_line(
                            &mut send,
                            serde_json::json!({
                                "type": "files_upload",
                                "path": request["path"],
                                "entry": {
                                    "name": "new.txt",
                                    "path": request["path"],
                                    "is_directory": false,
                                    "size": expected,
                                    "mtime": 1700000000.0,
                                    "mime_type": "text/plain"
                                }
                            }),
                        )
                        .await;
                        let _ = send.finish();
                    }
                    _ => {}
                }
            }
        });

        let client = client_for(ticket);
        let refused = client
            .begin_managed_file_upload("/forbidden.txt", 5)
            .await
            .err()
            .expect("refused");
        assert_eq!(refused.message, "That location is not available.");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(refusal_body.lock().expect("lock").is_empty());

        let mut upload = client
            .begin_managed_file_upload("/new.txt", 5)
            .await
            .expect("ready");
        assert_eq!(upload.declared(), 5);
        let error = upload.write_chunk(b"hello!").await.expect_err("extra");
        assert_eq!(error.code, ErrorCode::Configuration);

        let mut upload = client
            .begin_managed_file_upload("/new.txt", 5)
            .await
            .expect("ready");
        upload.write_chunk(b"hel").await.expect("chunk 1");
        let error = upload
            .write_chunk(b"lo!")
            .await
            .expect_err("accumulated extra");
        assert_eq!(error.code, ErrorCode::Configuration);

        let mut upload = client
            .begin_managed_file_upload("/new.txt", 5)
            .await
            .expect("ready");
        upload.write_chunk(b"he").await.expect("chunk 1");
        let error = upload.finish().await.expect_err("short");
        assert_eq!(error.code, ErrorCode::Configuration);

        let mut upload = client
            .begin_managed_file_upload("/new.txt", 5)
            .await
            .expect("ready");
        upload.write_chunk(b"he").await.expect("chunk 1");
        upload.write_chunk(b"llo").await.expect("chunk 2");
        let entry = upload.finish().await.expect("result");
        assert_eq!(entry.name, "new.txt");
        assert_eq!(entry.size, Some(5));
        assert_eq!(*observed_body.lock().expect("lock"), b"hello");
        client.close().await;
        endpoint.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upload_cancel_and_registry_cleanup_reject_late_operations() {
        let endpoint = iroh::Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![crate::protocol::ALPN_PROTOCOL.to_vec()])
            .bind_addr("127.0.0.1:0")
            .expect("bind")
            .bind()
            .await
            .expect("endpoint");
        let ticket = EndpointTicket::new(endpoint.addr()).to_string();
        let accepting = endpoint.clone();
        tokio::spawn(async move {
            let Some(incoming) = accepting.accept().await else {
                return;
            };
            let Ok(connection) = incoming.await else {
                return;
            };
            loop {
                let Ok((mut send, mut recv)) = connection.accept_bi().await else {
                    break;
                };
                let line = read_line(&mut recv).await;
                let request: serde_json::Value =
                    serde_json::from_str(line.trim()).expect("request json");
                match request["type"].as_str() {
                    Some("hello") => {
                        write_line(&mut send, test_hello_features()).await;
                        let _ = send.finish();
                    }
                    Some("files_upload") => {
                        write_line(
                            &mut send,
                            serde_json::json!({"type": "files_upload_ready", "path": request["path"]}),
                        )
                        .await;
                        let mut chunk = [0u8; 16];
                        let _ =
                            tokio::time::timeout(Duration::from_millis(500), recv.read(&mut chunk))
                                .await;
                    }
                    _ => {}
                }
            }
        });

        let client = client_for(ticket);
        let upload = client
            .begin_managed_file_upload("/new.txt", 5)
            .await
            .expect("ready");
        let registry = UploadRegistry::new();
        let id = uuid::Uuid::new_v4().to_string();
        registry.insert(id.clone(), upload);
        assert_eq!(registry.len(), 1);
        registry.clear();
        assert!(registry.is_empty());
        let error = registry.take(&id).err().expect("removed");
        assert_eq!(error.code, ErrorCode::NotFound);

        let upload = client
            .begin_managed_file_upload("/new.txt", 5)
            .await
            .expect("ready");
        let id = uuid::Uuid::new_v4().to_string();
        registry.insert(id.clone(), upload);
        let session = registry.take(&id).expect("take");
        session.cancel();
        assert!(registry.is_empty());
        assert_eq!(
            registry.take(&id).err().expect("late chunk").message,
            "The upload session has expired or was cancelled."
        );
        client.close().await;
        endpoint.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upload_begin_times_out_when_ready_never_arrives() {
        let endpoint = iroh::Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![crate::protocol::ALPN_PROTOCOL.to_vec()])
            .bind_addr("127.0.0.1:0")
            .expect("bind")
            .bind()
            .await
            .expect("endpoint");
        let ticket = EndpointTicket::new(endpoint.addr()).to_string();
        let accepting = endpoint.clone();
        tokio::spawn(async move {
            let Some(incoming) = accepting.accept().await else {
                return;
            };
            let Ok(connection) = incoming.await else {
                return;
            };
            loop {
                let Ok((mut send, mut recv)) = connection.accept_bi().await else {
                    break;
                };
                let line = read_line(&mut recv).await;
                let request: serde_json::Value =
                    serde_json::from_str(line.trim()).expect("request json");
                if request["type"] == "hello" {
                    write_line(&mut send, test_hello_features()).await;
                    let _ = send.finish();
                } else {
                    std::future::pending::<()>().await;
                }
            }
        });

        let mut client = client_for(ticket);
        client.set_managed_files_timeout(Duration::from_millis(100));
        let error = client
            .begin_managed_file_upload("/new.txt", 5)
            .await
            .err()
            .expect("timeout");
        assert_eq!(error.code, ErrorCode::Timeout);
        client.close().await;
        endpoint.close().await;
    }

    #[test]
    fn sanitizes_and_uniquifies_download_names() {
        let directory = tempfile::tempdir().expect("dir");
        let existing = directory.path().join("report.txt");
        std::fs::write(&existing, b"old").expect("seed");

        let mut download = AtomicDownload::create(directory.path(), "report.txt", 5).expect("tmp");
        download.write_chunk(b"hello").expect("write");
        let saved = download.finish().expect("finish");
        assert!(saved.is_absolute());
        assert_eq!(
            saved.file_name().and_then(|name| name.to_str()),
            Some("report (1).txt")
        );
        assert_eq!(std::fs::read(&saved).expect("saved"), b"hello");
        assert_eq!(std::fs::read(&existing).expect("existing"), b"old");

        for (input, kind) in [("../../evil.txt", 0), ("CON.txt", 1), ("   ", 2), ("..", 3)] {
            let mut download = AtomicDownload::create(directory.path(), input, 1).expect("tmp");
            download.write_chunk(b"x").expect("write");
            let saved = download.finish().expect("finish");
            let name = saved
                .file_name()
                .and_then(|value| value.to_str())
                .expect("name");
            let valid = match kind {
                0 => !name.contains('/') && !name.contains('\\'),
                1 => name != "CON.txt" && !name.eq_ignore_ascii_case("con.txt"),
                2 => !name.is_empty(),
                _ => name != ".." && name != ".",
            };
            assert!(valid, "{input} -> {name}");
            assert!(name.len() <= MAX_DOWNLOAD_COMPONENT_BYTES);
        }

        let long = format!("{}.txt", "a".repeat(400));
        let mut download = AtomicDownload::create(directory.path(), &long, 1).expect("tmp");
        download.write_chunk(b"x").expect("write");
        let saved = download.finish().expect("finish");
        assert!(saved.file_name().unwrap().to_str().unwrap().len() <= MAX_DOWNLOAD_COMPONENT_BYTES);
        let saved_name = saved.file_name().unwrap().to_str().unwrap();
        let mut again = AtomicDownload::create(directory.path(), &long, 1).expect("tmp");
        again.write_chunk(b"y").expect("write");
        let saved_again = again.finish().expect("finish");
        assert_ne!(
            saved_again.file_name().unwrap().to_str().unwrap(),
            saved_name
        );
        assert!(
            saved_again.file_name().unwrap().to_str().unwrap().len()
                <= MAX_DOWNLOAD_COMPONENT_BYTES
        );
    }

    #[test]
    fn failed_download_removes_temp_and_preserves_existing_file() {
        let directory = tempfile::tempdir().expect("dir");
        let existing = directory.path().join("report.txt");
        std::fs::write(&existing, b"old").expect("seed");

        let mut download = AtomicDownload::create(directory.path(), "report.txt", 5).expect("tmp");
        download.write_chunk(b"he").expect("partial");
        let error = download.finish().expect_err("short");
        assert_eq!(error.code, ErrorCode::Internal);
        assert_eq!(std::fs::read(&existing).expect("existing"), b"old");
        let names: Vec<String> = std::fs::read_dir(directory.path())
            .expect("dir")
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["report.txt".to_owned()]);

        let mut download = AtomicDownload::create(directory.path(), "report.txt", 2).expect("tmp");
        download.write_chunk(b"abc").expect_err("oversize");
        drop(download);
        let names: Vec<String> = std::fs::read_dir(directory.path())
            .expect("dir")
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["report.txt".to_owned()]);
        assert_eq!(std::fs::read(&existing).expect("existing"), b"old");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn registry_bounds_sessions_evicts_oldest_and_expires_idle() {
        let closed = Arc::new(std::sync::Mutex::new(0usize));
        let closed_server = Arc::clone(&closed);
        let (endpoint, ticket) =
            start_managed_test_server(move |_conn, mut send, mut recv, request| {
                let closed = Arc::clone(&closed_server);
                async move {
                    write_line(
                        &mut send,
                        serde_json::json!({"type": "files_upload_ready", "path": request["path"]}),
                    )
                    .await;
                    let mut chunk = [0u8; 16];
                    loop {
                        match recv.read(&mut chunk).await {
                            Ok(Some(0)) | Ok(None) | Err(_) => break,
                            Ok(Some(_)) => {}
                        }
                    }
                    *closed.lock().expect("closed lock") += 1;
                }
            })
            .await;
        let client = client_for(ticket);
        let registry = UploadRegistry::with_limits(2, Duration::from_millis(150));
        let mut sessions = Vec::new();
        for index in 0..3 {
            sessions.push(
                client
                    .begin_managed_file_upload(&format!("/f{index}"), 1)
                    .await
                    .expect("ready"),
            );
        }
        let ids: Vec<String> = (0..3).map(|_| uuid::Uuid::new_v4().to_string()).collect();
        registry.insert(ids[0].clone(), sessions.remove(0));
        registry.insert(ids[1].clone(), sessions.remove(0));
        assert_eq!(registry.len(), 2);
        registry.insert(ids[2].clone(), sessions.remove(0));
        assert_eq!(registry.len(), 2);
        let error = registry.take(&ids[0]).err().expect("evicted oldest");
        assert_eq!(error.code, ErrorCode::NotFound);
        for _ in 0..50 {
            if *closed.lock().expect("closed lock") >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(*closed.lock().expect("closed lock") >= 1);

        let taken = registry
            .take(&ids[1])
            .expect("second session still present");
        taken.cancel();
        assert_eq!(registry.len(), 1);
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(registry.len(), 0);
        let error = registry.take(&ids[2]).err().expect("expired");
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(
            error.message,
            "The upload session has expired or was cancelled."
        );

        registry.clear();
        registry.clear();
        assert!(registry.is_empty());
        client.close().await;
        endpoint.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn automatic_connection_loss_clears_sessions_and_rejects_late_use() {
        let inserted = Arc::new(tokio::sync::Notify::new());
        let inserted_server = Arc::clone(&inserted);
        let (endpoint, ticket) =
            start_managed_test_server(move |connection, mut send, _recv, request| {
                let inserted = Arc::clone(&inserted_server);
                async move {
                    write_line(
                        &mut send,
                        serde_json::json!({"type": "files_upload_ready", "path": request["path"]}),
                    )
                    .await;
                    inserted.notified().await;
                    connection.close(1u32.into(), b"drop");
                }
            })
            .await;
        let registry = Arc::new(UploadRegistry::new());
        let hook_registry = Arc::clone(&registry);
        let config = ClientConfig {
            server_ticket: Some(ticket),
            server_node_id: None,
            relay_url: None,
        };
        let client = IrohClient::new(
            SecretKey::generate(),
            Arc::new(move || config.clone()),
            None::<StatusCallback>,
            Some(Duration::from_secs(15)),
        )
        .with_connection_reset_hook(Arc::new(move || hook_registry.clear()));
        let upload = client
            .begin_managed_file_upload("/abandoned.txt", 5)
            .await
            .expect("ready");
        let id = uuid::Uuid::new_v4().to_string();
        registry.insert(id.clone(), upload);
        assert_eq!(registry.len(), 1);
        inserted.notify_one();
        for _ in 0..100 {
            if registry.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(registry.is_empty());
        for _ in 0..2 {
            let error = registry.take(&id).err().expect("late use rejected");
            assert_eq!(error.code, ErrorCode::NotFound);
            assert_eq!(
                error.message,
                "The upload session has expired or was cancelled."
            );
        }
        registry.clear();
        client.close().await;
        endpoint.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn explicit_disconnect_clears_upload_sessions() {
        let (endpoint, ticket) =
            start_managed_test_server(|_conn, mut send, mut recv, request| async move {
                write_line(
                    &mut send,
                    serde_json::json!({"type": "files_upload_ready", "path": request["path"]}),
                )
                .await;
                let mut chunk = [0u8; 16];
                while let Ok(Some(_)) = recv.read(&mut chunk).await {}
            })
            .await;
        let registry = Arc::new(UploadRegistry::new());
        let hook_registry = Arc::clone(&registry);
        let config = ClientConfig {
            server_ticket: Some(ticket),
            server_node_id: None,
            relay_url: None,
        };
        let client = IrohClient::new(
            SecretKey::generate(),
            Arc::new(move || config.clone()),
            None::<StatusCallback>,
            Some(Duration::from_secs(15)),
        )
        .with_connection_reset_hook(Arc::new(move || hook_registry.clear()));
        let upload = client
            .begin_managed_file_upload("/open.txt", 5)
            .await
            .expect("ready");
        let id = uuid::Uuid::new_v4().to_string();
        registry.insert(id.clone(), upload);
        client.disconnect().await;
        assert!(registry.is_empty());
        assert_eq!(
            registry.take(&id).err().expect("late finish rejected").code,
            ErrorCode::NotFound
        );
        client.close().await;
        endpoint.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upload_finish_rejects_trailing_response_data() {
        let expected_server = 5usize;
        let (endpoint, ticket) =
            start_managed_test_server(move |_conn, mut send, mut recv, request| async move {
                write_line(
                    &mut send,
                    serde_json::json!({"type": "files_upload_ready", "path": request["path"]}),
                )
                .await;
                let expected = request["size"].as_u64().expect("size") as usize;
                assert_eq!(expected, expected_server);
                let mut body = Vec::new();
                let mut chunk = [0u8; 64];
                while body.len() < expected {
                    match recv.read(&mut chunk).await {
                        Ok(Some(size)) => body.extend_from_slice(&chunk[..size]),
                        Ok(None) | Err(_) => break,
                    }
                }
                let result = serde_json::json!({
                    "type": "files_upload",
                    "path": request["path"],
                    "entry": {
                        "name": "new.txt",
                        "path": request["path"],
                        "is_directory": false,
                        "size": expected,
                        "mtime": null,
                        "mime_type": "text/plain"
                    }
                });
                if request["path"] == "/now.txt" {
                    let mut line = format!("{result}\n");
                    line.push_str("trailing");
                    let _ = send.write_all(line.as_bytes()).await;
                    let _ = send.finish();
                } else {
                    write_line(&mut send, result).await;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let _ = send.write_all(b"trailing").await;
                    let _ = send.finish();
                }
            })
            .await;
        let client = client_for(ticket);
        for path in ["/now.txt", "/later.txt"] {
            let mut upload = client
                .begin_managed_file_upload(path, 5)
                .await
                .expect("ready");
            upload.write_chunk(b"hello").await.expect("chunk");
            let error = upload.finish().await.expect_err("trailing data");
            assert_eq!(error.code, ErrorCode::Protocol);
            assert_eq!(
                error.message,
                "The server sent trailing data after the upload response."
            );
        }
        client.close().await;
        endpoint.close().await;
    }
}
