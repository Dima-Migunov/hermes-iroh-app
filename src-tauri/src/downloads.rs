//! Outbound file downloads advertised by `serve_files` / `file_ref` frames.
//!
//! The blobs protocol handles chunk verification and range fetch, so resuming is
//! re-dialling with the cached ticket and asking the store for missing ranges.
//! Tickets are bearer credentials: they live only in memory and in the persisted
//! download state is never written (history, logs and events are ticket-free).

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iroh::endpoint::Connection;
use iroh_blobs::api::remote::GetProgressItem;
use iroh_blobs::protocol::GetRequest;
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::ticket::BlobTicket;
use n0_future::StreamExt;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::errors::{AppError, ErrorCode};
use crate::iroh::client::IrohClient;
use crate::storage::atomic_file::write_file_atomic;

pub const MAX_CONCURRENT_DOWNLOADS: usize = 2;
/// Mirrors the server's serving cap (design D7: 256 GiB).
pub const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024 * 1024;
const MAX_RECORDS: usize = 500;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(200);
const INTERRUPTED_AFTER_RESTART: &str =
    "The app closed before this download finished. Ask the assistant to send the file again.";
const RESUMED_WITHOUT_TICKET: &str =
    "This download cannot be resumed after a restart. Ask the assistant to send the file again.";
const EXPIRED_OFFER: &str = "This offer expired. Ask the assistant to send the file again.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStatus {
    Offered,
    Queued,
    Downloading,
    Paused,
    Interrupted,
    Complete,
    Failed,
    Cancelled,
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadPath {
    Direct,
    Relay,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadState {
    pub id: String,
    pub tool_call_id: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub bytes: u64,
    pub status: DownloadStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<DownloadPath>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A validated `file_ref` plus its ticket. Debug output never reveals the ticket.
#[derive(Clone)]
pub struct FileOffer {
    pub id: String,
    pub tool_call_id: String,
    pub request_id: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub(crate) ticket: String,
}

impl std::fmt::Debug for FileOffer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FileOffer")
            .field("id", &self.id)
            .field("tool_call_id", &self.tool_call_id)
            .field("request_id", &self.request_id)
            .field("name", &self.name)
            .field("mime", &self.mime)
            .field("size", &self.size)
            .field("ticket", &"<redacted>")
            .finish()
    }
}

pub type ProgressSink = Arc<dyn Fn(u64, Option<DownloadPath>) + Send + Sync>;
pub type AvailableSpace = Arc<dyn Fn(&Path) -> Result<u64, AppError> + Send + Sync>;

pub trait BlobFetcher: Send + Sync {
    fn fetch<'a>(
        &'a self,
        offer: &'a FileOffer,
        target: &'a Path,
        cancel: CancellationToken,
        progress: ProgressSink,
    ) -> Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + 'a>>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedDownload {
    id: String,
    tool_call_id: String,
    name: String,
    mime: String,
    size: u64,
    bytes: u64,
    status: DownloadStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<DownloadPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved_path: Option<String>,
}

struct Record {
    state: DownloadState,
    saved_path: Option<PathBuf>,
    attempt: u64,
    request_id: String,
}

#[derive(Default)]
struct Inner {
    records: Vec<Record>,
    tickets: HashMap<String, String>,
    cancels: HashMap<String, CancellationToken>,
}

pub struct DownloadManager {
    directory: PathBuf,
    state_path: PathBuf,
    fetcher: Arc<dyn BlobFetcher>,
    emit: Arc<dyn Fn(DownloadState) + Send + Sync>,
    available_space: AvailableSpace,
    max_concurrent: usize,
    inner: Mutex<Inner>,
}

impl DownloadManager {
    pub fn load(
        directory: PathBuf,
        state_path: PathBuf,
        fetcher: Arc<dyn BlobFetcher>,
        emit: Arc<dyn Fn(DownloadState) + Send + Sync>,
        available_space: AvailableSpace,
    ) -> Self {
        let mut records = Vec::new();
        if let Ok(bytes) = std::fs::read(&state_path) {
            if let Ok(persisted) = serde_json::from_slice::<Vec<PersistedDownload>>(&bytes) {
                for entry in persisted.into_iter().take(MAX_RECORDS) {
                    let mut state = DownloadState {
                        id: entry.id,
                        tool_call_id: entry.tool_call_id,
                        name: entry.name,
                        mime: entry.mime,
                        size: entry.size,
                        bytes: entry.bytes,
                        status: entry.status,
                        path: entry.path,
                        error: entry.error,
                    };
                    let saved_path = entry.saved_path.map(PathBuf::from);
                    match state.status {
                        DownloadStatus::Offered => {
                            state.status = DownloadStatus::Expired;
                            state.error = Some(EXPIRED_OFFER.to_owned());
                        }
                        DownloadStatus::Queued
                        | DownloadStatus::Downloading
                        | DownloadStatus::Paused => {
                            state.status = DownloadStatus::Interrupted;
                            state.error = Some(INTERRUPTED_AFTER_RESTART.to_owned());
                        }
                        DownloadStatus::Complete => {
                            let exists = saved_path.as_deref().is_some_and(Path::is_file);
                            if !exists {
                                state.status = DownloadStatus::Failed;
                                state.error =
                                    Some("The downloaded file is no longer on disk.".to_owned());
                            }
                        }
                        _ => {}
                    }
                    records.push(Record {
                        state,
                        saved_path,
                        attempt: 0,
                        request_id: String::new(),
                    });
                }
            }
        }

        Self {
            directory,
            state_path,
            fetcher,
            emit,
            available_space,
            max_concurrent: MAX_CONCURRENT_DOWNLOADS,
            inner: Mutex::new(Inner {
                records,
                ..Inner::default()
            }),
        }
    }

    pub fn list(&self) -> Vec<DownloadState> {
        self.lock()
            .records
            .iter()
            .map(|record| record.state.clone())
            .collect()
    }

    pub fn state(&self, id: &str) -> Option<DownloadState> {
        self.lock()
            .records
            .iter()
            .find(|record| record.state.id == id)
            .map(|record| record.state.clone())
    }

    /// Records one offered file without starting a transfer. A repeated id is
    /// idempotent so duplicate `file_ref` frames never create two offers.
    pub fn offer(self: &Arc<Self>, offer: FileOffer) -> DownloadState {
        let mut invalid = None;
        if offer.size == 0 || offer.size > MAX_DOWNLOAD_BYTES {
            invalid = Some("The offered file size is outside the supported range.");
        }

        let (state, is_new) = {
            let mut inner = self.lock();
            if let Some(existing) = inner
                .records
                .iter()
                .find(|record| record.state.id == offer.id)
            {
                return existing.state.clone();
            }

            let status = if invalid.is_some() {
                DownloadStatus::Expired
            } else {
                DownloadStatus::Offered
            };
            let state = DownloadState {
                id: offer.id.clone(),
                tool_call_id: offer.tool_call_id.clone(),
                name: offer.name.clone(),
                mime: offer.mime.clone(),
                size: offer.size,
                bytes: 0,
                status,
                path: None,
                error: invalid.map(str::to_owned),
            };
            if invalid.is_none() {
                inner.tickets.insert(offer.id.clone(), offer.ticket.clone());
            }
            inner.records.push(Record {
                state: state.clone(),
                saved_path: None,
                attempt: 0,
                request_id: offer.request_id,
            });
            trim_records(&mut inner);
            (state, true)
        };

        if is_new {
            self.persist();
            self.emit(&state);
        }
        state
    }

    /// Starts a previously offered download. Nothing is fetched before this.
    pub fn start(self: &Arc<Self>, id: &str) -> Result<DownloadState, AppError> {
        let state = {
            let mut inner = self.lock();
            let Some(index) = inner
                .records
                .iter()
                .position(|record| record.state.id == id)
            else {
                return Err(AppError::not_found("That download no longer exists."));
            };
            let status = inner.records[index].state.status;
            if matches!(
                status,
                DownloadStatus::Queued | DownloadStatus::Downloading | DownloadStatus::Complete
            ) {
                return Ok(inner.records[index].state.clone());
            }
            if !inner.tickets.contains_key(id) {
                return Err(AppError::configuration(EXPIRED_OFFER));
            }
            let record = &mut inner.records[index];
            record.state.status = DownloadStatus::Queued;
            record.state.error = None;
            record.state.clone()
        };
        self.persist();
        self.emit(&state);
        self.schedule();
        Ok(state)
    }

    /// Cancels every offer or transfer belonging to one prompt request.
    pub fn cancel_by_request(self: &Arc<Self>, request_id: &str) {
        let (states, cancels, targets) = {
            let mut inner = self.lock();
            let Inner {
                records,
                tickets,
                cancels,
            } = &mut *inner;
            let mut states = Vec::new();
            let mut cancelled = Vec::new();
            let mut targets = Vec::new();
            for record in records.iter_mut() {
                if record.request_id != request_id
                    || !matches!(
                        record.state.status,
                        DownloadStatus::Offered
                            | DownloadStatus::Queued
                            | DownloadStatus::Downloading
                            | DownloadStatus::Paused
                    )
                {
                    continue;
                }
                if let Some(cancel) = cancels.remove(&record.state.id) {
                    cancelled.push(cancel);
                }
                tickets.remove(&record.state.id);
                record.state.status = DownloadStatus::Cancelled;
                record.state.error = None;
                record.saved_path = None;
                states.push(record.state.clone());
                targets.push(self.target_path(&record.state.id, &record.state.name));
            }
            (states, cancelled, targets)
        };
        for cancel in cancels {
            cancel.cancel();
        }
        for target in &targets {
            remove_exported(target);
        }
        if !states.is_empty() {
            self.persist();
            for state in states {
                self.emit(&state);
            }
            self.schedule();
        }
    }

    pub fn pause(self: &Arc<Self>, id: &str) -> Result<DownloadState, AppError> {
        let (state, cancel) = {
            let mut inner = self.lock();
            let Some(record) = inner
                .records
                .iter_mut()
                .find(|record| record.state.id == id)
            else {
                return Err(AppError::not_found("That download no longer exists."));
            };
            if !matches!(
                record.state.status,
                DownloadStatus::Queued | DownloadStatus::Downloading
            ) {
                return Ok(record.state.clone());
            }
            record.state.status = DownloadStatus::Paused;
            (record.state.clone(), inner.cancels.remove(id))
        };
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
        self.persist();
        self.emit(&state);
        Ok(state)
    }

    pub fn resume(self: &Arc<Self>, id: &str) -> Result<DownloadState, AppError> {
        let state = {
            let mut inner = self.lock();
            if !inner.tickets.contains_key(id) {
                let Some(record) = inner.records.iter().find(|record| record.state.id == id) else {
                    return Err(AppError::not_found("That download no longer exists."));
                };
                if record.state.status == DownloadStatus::Complete {
                    return Ok(record.state.clone());
                }
                return Err(AppError::configuration(RESUMED_WITHOUT_TICKET));
            }
            let Some(record) = inner
                .records
                .iter_mut()
                .find(|record| record.state.id == id)
            else {
                return Err(AppError::not_found("That download no longer exists."));
            };
            if matches!(
                record.state.status,
                DownloadStatus::Queued | DownloadStatus::Downloading | DownloadStatus::Complete
            ) {
                return Ok(record.state.clone());
            }
            record.state.status = DownloadStatus::Queued;
            record.state.error = None;
            record.state.clone()
        };
        self.persist();
        self.emit(&state);
        self.schedule();
        Ok(state)
    }

    /// Stops the transfer, drops the ticket and removes any exported file.
    pub fn cancel(self: &Arc<Self>, id: &str) -> Result<DownloadState, AppError> {
        let (cancel, state, saved_path) = {
            let mut inner = self.lock();
            let Some(index) = inner
                .records
                .iter()
                .position(|record| record.state.id == id)
            else {
                return Err(AppError::not_found("That download no longer exists."));
            };
            let cancel = inner.cancels.remove(id);
            inner.tickets.remove(id);
            let record = &mut inner.records[index];
            record.state.status = DownloadStatus::Cancelled;
            record.state.error = None;
            record.saved_path.take();
            let state = record.state.clone();
            let saved_path = self.target_path(id, &state.name);
            (cancel, state, saved_path)
        };
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
        remove_exported(&saved_path);
        self.persist();
        self.emit(&state);
        self.schedule();
        Ok(state)
    }

    /// The verified file path for an Open/Save As gesture.
    pub fn completed_path(&self, id: &str) -> Result<PathBuf, AppError> {
        let inner = self.lock();
        let Some(record) = inner.records.iter().find(|record| record.state.id == id) else {
            return Err(AppError::not_found("That download no longer exists."));
        };
        if record.state.status != DownloadStatus::Complete {
            return Err(AppError::configuration(
                "The file is still downloading or the download failed.",
            ));
        }
        let path = record
            .saved_path
            .clone()
            .ok_or_else(|| AppError::internal("The downloaded file path is unavailable."))?;
        if !path.is_file() {
            return Err(AppError::not_found(
                "The downloaded file is no longer on disk.",
            ));
        }
        Ok(path)
    }

    fn schedule(self: &Arc<Self>) {
        let starts = {
            let mut inner = self.lock();
            let active = inner
                .records
                .iter()
                .filter(|record| record.state.status == DownloadStatus::Downloading)
                .count();
            let mut slots = self.max_concurrent.saturating_sub(active);
            let Inner {
                records, cancels, ..
            } = &mut *inner;
            let mut starts = Vec::new();
            for record in records.iter_mut() {
                if slots == 0 {
                    break;
                }
                if record.state.status != DownloadStatus::Queued {
                    continue;
                }
                record.attempt += 1;
                record.state.status = DownloadStatus::Downloading;
                record.state.error = None;
                let cancel = CancellationToken::new();
                cancels.insert(record.state.id.clone(), cancel.clone());
                starts.push((record.state.clone(), record.attempt, cancel));
                slots -= 1;
            }
            starts
        };

        for (state, attempt, cancel) in starts {
            self.persist();
            self.emit(&state);
            let manager = Arc::clone(self);
            let id = state.id.clone();
            tokio::spawn(async move {
                manager.run_download(id, attempt, cancel).await;
            });
        }
    }

    async fn run_download(self: Arc<Self>, id: String, attempt: u64, cancel: CancellationToken) {
        let Some((offer, target)) = self.offer_and_target(&id, attempt) else {
            return;
        };

        let needed = offer.size.saturating_mul(2);
        match (self.available_space)(&self.directory) {
            Ok(available) if available < needed => {
                self.finish_failed(
                    &id,
                    attempt,
                    "Not enough free disk space for this download.".to_owned(),
                );
                return;
            }
            Ok(_) => {}
            Err(_) => {
                self.finish_failed(
                    &id,
                    attempt,
                    "Free disk space could not be checked.".to_owned(),
                );
                return;
            }
        }

        let progress = {
            let manager = Arc::clone(&self);
            let id = id.clone();
            let last = Mutex::new((Instant::now(), 0u64));
            Arc::new(move |bytes: u64, path: Option<DownloadPath>| {
                let mut last = last.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let elapsed = last.0.elapsed();
                let already = last.1;
                let significant = bytes >= already.saturating_add(offer.size / 200).max(1);
                if elapsed < PROGRESS_EMIT_INTERVAL && !significant {
                    return;
                }
                *last = (Instant::now(), bytes);
                drop(last);
                if let Some(state) = manager.progress(&id, bytes, path) {
                    manager.emit(&state);
                }
            }) as ProgressSink
        };

        let result = self
            .fetcher
            .fetch(&offer, &target, cancel.clone(), progress)
            .await;
        if cancel.is_cancelled() {
            // Pause/cancel already recorded the terminal state for this attempt.
            remove_exported(&target);
            return;
        }
        match result {
            Ok(()) => self.finish_complete(&id, attempt, &target),
            Err(error) => {
                remove_exported(&target);
                self.finish_failed(&id, attempt, generic_download_error(&error));
            }
        }
    }

    fn offer_and_target(&self, id: &str, attempt: u64) -> Option<(FileOffer, PathBuf)> {
        let inner = self.lock();
        let record = inner.records.iter().find(|record| {
            record.state.id == id
                && record.attempt == attempt
                && record.state.status == DownloadStatus::Downloading
        })?;
        let ticket = inner.tickets.get(id)?.clone();
        let offer = FileOffer {
            id: record.state.id.clone(),
            tool_call_id: record.state.tool_call_id.clone(),
            request_id: record.request_id.clone(),
            name: record.state.name.clone(),
            mime: record.state.mime.clone(),
            size: record.state.size,
            ticket,
        };
        let target = self.target_path(id, &record.state.name);
        Some((offer, target))
    }

    fn progress(&self, id: &str, bytes: u64, path: Option<DownloadPath>) -> Option<DownloadState> {
        let mut inner = self.lock();
        let record = inner
            .records
            .iter_mut()
            .find(|record| record.state.id == id)?;
        if record.state.status != DownloadStatus::Downloading {
            return None;
        }
        record.state.bytes = bytes.min(record.state.size);
        if path.is_some() {
            record.state.path = path;
        }
        Some(record.state.clone())
    }

    fn finish_complete(self: &Arc<Self>, id: &str, attempt: u64, target: &Path) {
        let state = {
            let mut inner = self.lock();
            let Some(record) = inner.records.iter_mut().find(|record| {
                record.state.id == id
                    && record.attempt == attempt
                    && record.state.status == DownloadStatus::Downloading
            }) else {
                return;
            };
            record.state.status = DownloadStatus::Complete;
            record.state.bytes = record.state.size;
            record.state.error = None;
            record.saved_path = Some(target.to_path_buf());
            let state = record.state.clone();
            inner.cancels.remove(id);
            inner.tickets.remove(id);
            state
        };
        self.persist();
        self.emit(&state);
        self.schedule();
    }

    fn finish_failed(self: &Arc<Self>, id: &str, attempt: u64, message: String) {
        let state = {
            let mut inner = self.lock();
            let Some(record) = inner.records.iter_mut().find(|record| {
                record.state.id == id
                    && record.attempt == attempt
                    && record.state.status == DownloadStatus::Downloading
            }) else {
                return;
            };
            record.state.status = DownloadStatus::Failed;
            record.state.error = Some(message);
            record.saved_path = None;
            let state = record.state.clone();
            inner.cancels.remove(id);
            state
        };
        self.persist();
        self.emit(&state);
        self.schedule();
    }

    fn target_path(&self, id: &str, name: &str) -> PathBuf {
        self.directory
            .join(format!("{id}-{}", safe_file_name(name)))
    }

    fn persist(&self) {
        let records: Vec<PersistedDownload> = self
            .lock()
            .records
            .iter()
            .map(|record| PersistedDownload {
                id: record.state.id.clone(),
                tool_call_id: record.state.tool_call_id.clone(),
                name: record.state.name.clone(),
                mime: record.state.mime.clone(),
                size: record.state.size,
                bytes: record.state.bytes,
                status: record.state.status,
                path: record.state.path,
                error: record.state.error.clone(),
                saved_path: record
                    .saved_path
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned()),
            })
            .collect();
        if let Ok(bytes) = serde_json::to_vec(&records) {
            let _ = std::fs::create_dir_all(&self.directory);
            let _ = write_file_atomic(&self.state_path, &bytes, Some(0o600));
        }
    }

    fn emit(&self, state: &DownloadState) {
        (self.emit)(state.clone());
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn trim_records(inner: &mut Inner) {
    while inner.records.len() > MAX_RECORDS {
        let Some(index) = inner.records.iter().position(|record| {
            matches!(
                record.state.status,
                DownloadStatus::Complete
                    | DownloadStatus::Failed
                    | DownloadStatus::Cancelled
                    | DownloadStatus::Interrupted
                    | DownloadStatus::Expired
                    | DownloadStatus::Offered
            )
        }) else {
            break;
        };
        let removed = inner.records.remove(index);
        inner.tickets.remove(&removed.state.id);
        inner.cancels.remove(&removed.state.id);
    }
}

fn safe_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | ' ') {
                character
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(['.', ' ']).to_owned();
    if trimmed.is_empty() {
        "file".to_owned()
    } else {
        trimmed
    }
}

/// Errors surfaced to the UI stay generic: no paths and no ticket material.
fn generic_download_error(_error: &AppError) -> String {
    "The file transfer failed. Check the connection and try again.".to_owned()
}

fn partial_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

fn remove_exported(target: &Path) {
    let _ = std::fs::remove_file(target);
    let _ = std::fs::remove_file(partial_path(target));
}

fn connection_path(connection: &Connection) -> Option<DownloadPath> {
    connection
        .paths()
        .iter()
        .find(|path| path.is_selected())
        .map(|path| {
            if path.is_relay() {
                DownloadPath::Relay
            } else {
                DownloadPath::Direct
            }
        })
}

type EndpointProvider = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = Result<iroh::Endpoint, AppError>> + Send>>
        + Send
        + Sync,
>;

/// Real blobs client. The chat endpoint's identity is reused so the sidecar's
/// allowlist check sees the same node id.
pub struct IrohBlobFetcher {
    endpoint: EndpointProvider,
    store_dir: PathBuf,
    store: tokio::sync::OnceCell<FsStore>,
}

impl IrohBlobFetcher {
    pub fn new(client: Arc<IrohClient>, store_dir: PathBuf) -> Self {
        let endpoint_client = Arc::clone(&client);
        Self {
            endpoint: Arc::new(move || {
                let client = Arc::clone(&endpoint_client);
                Box::pin(async move { client.endpoint().await })
            }),
            store_dir,
            store: tokio::sync::OnceCell::new(),
        }
    }

    #[cfg(test)]
    fn with_endpoint(endpoint: iroh::Endpoint, store_dir: PathBuf) -> Self {
        Self {
            endpoint: Arc::new(move || {
                let endpoint = endpoint.clone();
                Box::pin(async move { Ok(endpoint.clone()) })
            }),
            store_dir,
            store: tokio::sync::OnceCell::new(),
        }
    }

    async fn store(&self) -> Result<&FsStore, AppError> {
        self.store
            .get_or_try_init(|| async {
                FsStore::load(&self.store_dir)
                    .await
                    .map_err(|_| AppError::internal("The download store could not be opened."))
            })
            .await
    }
}

impl BlobFetcher for IrohBlobFetcher {
    fn fetch<'a>(
        &'a self,
        offer: &'a FileOffer,
        target: &'a Path,
        cancel: CancellationToken,
        progress: ProgressSink,
    ) -> Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + 'a>> {
        Box::pin(async move {
            let ticket = offer
                .ticket
                .parse::<BlobTicket>()
                .map_err(|_| AppError::protocol("The file reference is invalid."))?;
            let store = self.store().await?;
            let endpoint = (self.endpoint)().await?;

            let connection = tokio::time::timeout(
                CONNECT_TIMEOUT,
                endpoint.connect(ticket.addr().clone(), iroh_blobs::ALPN),
            )
            .await
            .map_err(|_| AppError::new(ErrorCode::Timeout, "The file provider did not answer."))?
            .map_err(|_| AppError::new(ErrorCode::Network, "The file provider is unreachable."))?;

            let remote = store.remote();
            let request = GetRequest::blob(ticket.hash());
            let local = remote
                .local_for_request(request)
                .await
                .map_err(|_| AppError::internal("The download state could not be read."))?;
            let already_local = local.local_bytes();
            progress(already_local, connection_path(&connection));

            if !local.is_complete() {
                let mut stream = remote
                    .execute_get(connection.clone(), local.missing())
                    .stream();
                loop {
                    let item = tokio::select! {
                        _ = cancel.cancelled() => {
                            return Err(AppError::new(
                                ErrorCode::ConnectionClosed,
                                "The download was cancelled.",
                            ));
                        }
                        item = stream.next() => item,
                    };
                    match item {
                        Some(GetProgressItem::Progress(bytes)) => {
                            progress(already_local + bytes, connection_path(&connection));
                        }
                        Some(GetProgressItem::Done(_)) => break,
                        Some(GetProgressItem::Error(_)) | None => {
                            return Err(AppError::new(
                                ErrorCode::Network,
                                "The file transfer failed.",
                            ));
                        }
                    }
                }
            }

            if cancel.is_cancelled() {
                return Err(AppError::new(
                    ErrorCode::ConnectionClosed,
                    "The download was cancelled.",
                ));
            }

            let temporary = partial_path(target);
            store
                .blobs()
                .export(ticket.hash(), &temporary)
                .await
                .map_err(|_| AppError::internal("The downloaded file could not be saved."))?;

            let size = tokio::fs::metadata(&temporary)
                .await
                .map_err(|_| AppError::internal("The downloaded file could not be read."))?
                .len();
            if size != offer.size {
                let _ = tokio::fs::remove_file(&temporary).await;
                return Err(AppError::protocol(
                    "The downloaded file did not match its announced size.",
                ));
            }
            tokio::fs::rename(&temporary, target)
                .await
                .map_err(|_| AppError::internal("The downloaded file could not be saved."))?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    struct FakeFetcher {
        started: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
        active: Arc<AtomicUsize>,
        behavior: Behavior,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Behavior {
        WriteAndFinish,
        WaitForCancel,
        WriteThenFail,
    }

    impl BlobFetcher for FakeFetcher {
        fn fetch<'a>(
            &'a self,
            _offer: &'a FileOffer,
            target: &'a Path,
            cancel: CancellationToken,
            progress: ProgressSink,
        ) -> Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + 'a>> {
            Box::pin(async move {
                let running = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_active.fetch_max(running, Ordering::SeqCst);
                self.started.fetch_add(1, Ordering::SeqCst);
                progress(0, None);

                if self.behavior == Behavior::WaitForCancel {
                    cancel.cancelled().await;
                    self.active.fetch_sub(1, Ordering::SeqCst);
                    return Err(AppError::new(ErrorCode::ConnectionClosed, "cancelled"));
                }

                progress(1, Some(DownloadPath::Direct));
                tokio::fs::write(target, vec![0u8; _offer.size as usize])
                    .await
                    .map_err(|_| AppError::internal("write failed"))?;
                self.active.fetch_sub(1, Ordering::SeqCst);
                if self.behavior == Behavior::WriteThenFail {
                    return Err(AppError::internal("verification failed"));
                }
                Ok(())
            })
        }
    }

    struct Harness {
        directory: PathBuf,
        state_path: PathBuf,
        states: mpsc::Receiver<DownloadState>,
        started: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
        manager: Arc<DownloadManager>,
    }

    impl Harness {
        fn start(&self, id: &str) {
            self.manager.offer(offer(id));
            self.manager.start(id).expect("start download");
        }
    }

    fn harness_with(behavior: Behavior, available: u64) -> Harness {
        let directory = tempfile::tempdir().expect("temp dir").keep();
        let state_path = directory.join("downloads.json");
        let (sender, states) = mpsc::channel();
        let started = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let fetcher = Arc::new(FakeFetcher {
            started: Arc::clone(&started),
            max_active: Arc::clone(&max_active),
            active: Arc::new(AtomicUsize::new(0)),
            behavior,
        });
        let manager = Arc::new(DownloadManager::load(
            directory.clone(),
            state_path.clone(),
            fetcher,
            Arc::new(move |state| {
                let _ = sender.send(state);
            }),
            Arc::new(move |_path| Ok(available)),
        ));
        Harness {
            directory,
            state_path,
            states,
            started,
            max_active,
            manager,
        }
    }

    fn offer(id: &str) -> FileOffer {
        FileOffer {
            id: id.to_owned(),
            tool_call_id: "call-1".to_owned(),
            request_id: "request-1".to_owned(),
            name: "backup.tar".to_owned(),
            mime: "application/x-tar".to_owned(),
            size: 4,
            ticket: "secret-ticket".to_owned(),
        }
    }

    async fn wait_for(
        harness: &Harness,
        predicate: impl Fn(&DownloadState) -> bool,
    ) -> DownloadState {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Ok(state) = harness.states.try_recv() {
                if predicate(&state) {
                    return state;
                }
            }
            if Instant::now() > deadline {
                panic!("timed out waiting for a download state");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn downloads_and_verifies_a_file() {
        let harness = harness_with(Behavior::WriteAndFinish, u64::MAX);
        let state = harness.manager.offer(offer("file-1"));
        assert_eq!(state.status, DownloadStatus::Offered);
        harness.manager.start("file-1").expect("start download");

        let complete = wait_for(&harness, |state| state.status == DownloadStatus::Complete).await;
        assert_eq!(complete.bytes, 4);
        assert_eq!(complete.path, Some(DownloadPath::Direct));
        assert!(harness.directory.join("file-1-backup.tar").is_file());
        assert!(harness.manager.completed_path("file-1").is_ok());
    }

    #[tokio::test]
    async fn offers_do_not_start_until_requested() {
        let harness = harness_with(Behavior::WriteAndFinish, u64::MAX);
        let state = harness.manager.offer(offer("file-1"));
        assert_eq!(state.status, DownloadStatus::Offered);

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(harness.started.load(Ordering::SeqCst), 0);
        assert_eq!(
            harness.manager.state("file-1").expect("state").status,
            DownloadStatus::Offered
        );
    }

    #[tokio::test]
    async fn cancelling_a_request_stops_its_offered_and_active_downloads() {
        let harness = harness_with(Behavior::WaitForCancel, u64::MAX);
        harness.manager.offer(offer("file-1"));
        harness.manager.offer(offer("file-2"));
        harness.manager.start("file-2").expect("start");
        wait_for(&harness, |state| {
            state.id == "file-2" && state.status == DownloadStatus::Downloading
        })
        .await;

        harness.manager.cancel_by_request("request-1");

        assert_eq!(
            harness.manager.state("file-1").expect("offered").status,
            DownloadStatus::Cancelled
        );
        assert_eq!(
            harness.manager.state("file-2").expect("active").status,
            DownloadStatus::Cancelled
        );
    }

    #[tokio::test]
    async fn a_restored_offer_expires_without_a_ticket() {
        let harness = harness_with(Behavior::WriteAndFinish, u64::MAX);
        harness.manager.offer(offer("file-1"));
        let state_path = harness.state_path.clone();
        let directory = harness.directory.clone();
        let reloaded = Arc::new(DownloadManager::load(
            directory,
            state_path,
            Arc::new(FakeFetcher {
                started: Arc::new(AtomicUsize::new(0)),
                max_active: Arc::new(AtomicUsize::new(0)),
                active: Arc::new(AtomicUsize::new(0)),
                behavior: Behavior::WriteAndFinish,
            }),
            Arc::new(|_| {}),
            Arc::new(|_| Ok(u64::MAX)),
        ));
        let state = reloaded.state("file-1").expect("restored offer");
        assert_eq!(state.status, DownloadStatus::Expired);
        assert!(reloaded.start("file-1").is_err());
    }

    #[tokio::test]
    async fn pauses_and_resumes_from_the_cached_ticket() {
        let harness = harness_with(Behavior::WaitForCancel, u64::MAX);
        harness.start("file-1");
        wait_for(&harness, |state| {
            state.status == DownloadStatus::Downloading
        })
        .await;
        let paused = harness.manager.pause("file-1").expect("pause");
        assert_eq!(paused.status, DownloadStatus::Paused);
        assert_eq!(
            harness.manager.resume("file-1").expect("resume").status,
            DownloadStatus::Queued
        );
    }

    #[tokio::test]
    async fn cancel_removes_the_exported_file_and_ticket() {
        let harness = harness_with(Behavior::WriteAndFinish, u64::MAX);
        harness.start("file-1");
        wait_for(&harness, |state| state.status == DownloadStatus::Complete).await;
        let cancelled = harness.manager.cancel("file-1").expect("cancel");
        assert_eq!(cancelled.status, DownloadStatus::Cancelled);
        assert!(!harness.directory.join("file-1-backup.tar").is_file());
        assert!(harness.manager.resume("file-1").is_err());
    }

    #[tokio::test]
    async fn enforces_the_two_download_cap() {
        let harness = harness_with(Behavior::WaitForCancel, u64::MAX);
        for id in ["file-1", "file-2", "file-3"] {
            harness.start(id);
        }
        wait_for(&harness, |state| {
            state.status == DownloadStatus::Downloading
        })
        .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(harness.max_active.load(Ordering::SeqCst), 2);
        assert_eq!(
            harness
                .manager
                .list()
                .iter()
                .filter(|state| state.status == DownloadStatus::Downloading)
                .count(),
            2
        );
        assert_eq!(
            harness
                .manager
                .list()
                .iter()
                .filter(|state| state.status == DownloadStatus::Queued)
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn fails_before_fetching_without_disk_space() {
        let harness = harness_with(Behavior::WriteAndFinish, 1);
        harness.start("file-1");
        let failed = wait_for(&harness, |state| state.status == DownloadStatus::Failed).await;
        assert_eq!(
            failed.error.as_deref(),
            Some("Not enough free disk space for this download.")
        );
        assert_eq!(harness.started.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn deletes_the_file_when_verification_fails() {
        let harness = harness_with(Behavior::WriteThenFail, u64::MAX);
        harness.start("file-1");
        wait_for(&harness, |state| state.status == DownloadStatus::Failed).await;
        assert!(!harness.directory.join("file-1-backup.tar").is_file());
    }

    #[tokio::test]
    async fn persisted_state_never_contains_the_ticket() {
        let harness = harness_with(Behavior::WaitForCancel, u64::MAX);
        harness.start("file-1");
        let raw = std::fs::read(&harness.state_path).expect("state file");
        let text = String::from_utf8(raw).expect("utf8");
        assert!(!text.contains("secret-ticket"));
        assert!(text.contains("file-1"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fetches_a_hash_verified_file_from_a_local_provider() {
        use iroh::endpoint::presets;
        use iroh::protocol::Router;
        use iroh_blobs::api::blobs::AddPathOptions;
        use iroh_blobs::api::proto::ImportMode;
        use iroh_blobs::{BlobFormat, BlobsProtocol};
        use std::sync::atomic::AtomicU64;

        let root = tempfile::tempdir().expect("temp dir").keep();
        let source_path = root.join("source.bin");
        let content = vec![7u8; 4096];
        std::fs::write(&source_path, &content).expect("seed");

        let provider = iroh::Endpoint::builder(presets::Minimal)
            .bind()
            .await
            .expect("provider endpoint");
        let provider_store = FsStore::load(root.join("provider-store"))
            .await
            .expect("provider store");
        let tag = provider_store
            .blobs()
            .add_path_with_opts(AddPathOptions {
                path: source_path,
                mode: ImportMode::Copy,
                format: BlobFormat::Raw,
            })
            .await
            .expect("import");
        let router = Router::builder(provider.clone())
            .accept(iroh_blobs::ALPN, BlobsProtocol::new(&provider_store, None))
            .spawn();

        let ticket = BlobTicket::new(provider.addr(), tag.hash, tag.format);
        let consumer = iroh::Endpoint::builder(presets::Minimal)
            .bind()
            .await
            .expect("consumer endpoint");
        let fetcher = IrohBlobFetcher::with_endpoint(consumer.clone(), root.join("consumer-store"));
        let offer = FileOffer {
            id: "file-1".to_owned(),
            tool_call_id: "call-1".to_owned(),
            request_id: "request-1".to_owned(),
            name: "backup.tar".to_owned(),
            mime: "application/x-tar".to_owned(),
            size: content.len() as u64,
            ticket: ticket.to_string(),
        };
        let target = root.join("downloaded.bin");
        let observed = Arc::new(AtomicU64::new(0));
        let progress: ProgressSink = {
            let observed = Arc::clone(&observed);
            Arc::new(move |bytes, _path| {
                observed.fetch_max(bytes, Ordering::SeqCst);
            })
        };

        fetcher
            .fetch(&offer, &target, CancellationToken::new(), progress)
            .await
            .expect("fetch");
        assert_eq!(std::fs::read(&target).expect("target"), content);
        assert_eq!(observed.load(Ordering::SeqCst), content.len() as u64);

        consumer.close().await;
        router.shutdown().await.expect("shutdown router");
        provider.close().await;
    }

    #[tokio::test]
    async fn restores_cards_and_marks_unfinished_downloads_interrupted() {
        let directory = tempfile::tempdir().expect("temp dir").keep();
        let state_path = directory.join("downloads.json");
        let completed = directory.join("file-2-backup.tar");
        std::fs::write(&completed, b"done").expect("seed");
        let persisted = vec![
            PersistedDownload {
                id: "file-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                name: "backup.tar".to_owned(),
                mime: "application/x-tar".to_owned(),
                size: 4,
                bytes: 2,
                status: DownloadStatus::Downloading,
                path: Some(DownloadPath::Relay),
                error: None,
                saved_path: None,
            },
            PersistedDownload {
                id: "file-2".to_owned(),
                tool_call_id: "call-2".to_owned(),
                name: "backup.tar".to_owned(),
                mime: "application/x-tar".to_owned(),
                size: 4,
                bytes: 4,
                status: DownloadStatus::Complete,
                path: Some(DownloadPath::Direct),
                error: None,
                saved_path: Some(completed.to_string_lossy().into_owned()),
            },
        ];
        std::fs::write(&state_path, serde_json::to_vec(&persisted).expect("json")).expect("write");

        let manager = Arc::new(DownloadManager::load(
            directory.clone(),
            state_path,
            Arc::new(FakeFetcher {
                started: Arc::new(AtomicUsize::new(0)),
                max_active: Arc::new(AtomicUsize::new(0)),
                active: Arc::new(AtomicUsize::new(0)),
                behavior: Behavior::WriteAndFinish,
            }),
            Arc::new(|_| {}),
            Arc::new(|_| Ok(u64::MAX)),
        ));
        let states = manager.list();
        assert_eq!(states[0].status, DownloadStatus::Interrupted);
        assert_eq!(states[0].error.as_deref(), Some(INTERRUPTED_AFTER_RESTART));
        assert_eq!(states[1].status, DownloadStatus::Complete);
        assert!(manager.resume("file-1").is_err());
    }
}
