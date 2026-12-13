use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::attachments::{is_valid_attachment_id, is_valid_attachment_size, MAX_ATTACHMENT_BYTES};
use serde_json::Value;

use crate::metadata::normalize_response_metadata;
use crate::protocol::{
    MessageRole, MessageStatus, SessionSummary, StoredAttachment, StoredError, StoredMessage,
    ToolCall, UiToolDisplay, UiToolMode,
};
use crate::storage::atomic_file::write_file_atomic;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HistoryIndex {
    pub active_session_id: Option<String>,
    pub sessions: Vec<SessionSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadStatus {
    Loaded,
    Missing,
    Corrupt,
    Unreadable,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexLoadResult {
    pub index: HistoryIndex,
    pub status: LoadStatus,
    pub warning: Option<String>,
    pub dropped_sessions: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionLoadResult {
    pub messages: Vec<StoredMessage>,
    pub status: LoadStatus,
    pub sidecar_status: LoadStatus,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttachmentSidecarLoadResult {
    pub attachments: BTreeMap<String, Vec<StoredAttachment>>,
    pub status: LoadStatus,
    pub warning: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct AttachmentSidecarDocument {
    version: u8,
    messages: BTreeMap<String, Vec<StoredAttachment>>,
}

#[derive(Clone)]
pub struct HistoryStore {
    history_dir: Arc<PathBuf>,
}

impl HistoryStore {
    pub fn new(history_dir: impl Into<PathBuf>) -> Self {
        Self {
            history_dir: Arc::new(history_dir.into()),
        }
    }

    pub fn history_dir(&self) -> &Path {
        &self.history_dir
    }

    pub fn index_path(&self) -> PathBuf {
        self.history_dir.join("index.json")
    }

    pub fn session_path(&self, session_id: &str) -> PathBuf {
        self.history_dir.join(format!("{session_id}.json"))
    }

    pub fn attachment_sidecar_path(&self, session_id: &str) -> PathBuf {
        self.history_dir
            .join(format!("{session_id}.attachments.json"))
    }

    pub fn attachment_path(&self, session_id: &str, attachment_id: &str) -> io::Result<PathBuf> {
        if !is_safe_session_id(session_id) || !is_valid_attachment_id(attachment_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid attachment path.",
            ));
        }
        Ok(self
            .history_dir
            .join("attachments")
            .join(session_id)
            .join(attachment_id))
    }

    pub fn write_attachment(
        &self,
        session_id: &str,
        attachment_id: &str,
        bytes: &[u8],
    ) -> io::Result<()> {
        let path = self.attachment_path(session_id, attachment_id)?;
        if !is_valid_attachment_size(bytes.len() as u64) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Attachment bytes are empty or exceed the size limit.",
            ));
        }
        self.validate_attachment_directories(path.parent().expect("attachment parent"))?;
        prepare_private_dir(&self.history_dir.join("attachments"))?;
        prepare_private_dir(path.parent().expect("attachment parent"))?;
        write_file_atomic(&path, bytes, Some(0o600))
    }

    pub fn read_attachment(&self, session_id: &str, attachment_id: &str) -> io::Result<Vec<u8>> {
        let path = self.attachment_path(session_id, attachment_id)?;
        self.validate_attachment_directories(path.parent().expect("attachment parent"))?;
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Attachment is not a regular file.",
            ));
        }
        let _ = tighten_private_file(&path);
        if metadata.len() > MAX_ATTACHMENT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Attachment exceeds the size limit.",
            ));
        }

        let file = fs::File::open(&path)?;
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(MAX_ATTACHMENT_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_ATTACHMENT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Attachment exceeds the size limit.",
            ));
        }
        Ok(bytes)
    }

    fn validate_attachment_directories(&self, session_dir: &Path) -> io::Result<()> {
        for directory in [
            self.history_dir.join("attachments"),
            session_dir.to_path_buf(),
        ] {
            match fs::symlink_metadata(&directory) {
                Ok(metadata) if metadata.file_type().is_dir() => {}
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Attachment directory is not a regular directory.",
                    ))
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub fn load_index(&self) -> IndexLoadResult {
        let path = self.index_path();
        let warning = self.prepare_dirs();
        let raw = match read_history_text(&path) {
            Ok(Some(raw)) => raw,
            Ok(None) => {
                return IndexLoadResult {
                    index: HistoryIndex::default(),
                    status: LoadStatus::Missing,
                    warning,
                    dropped_sessions: 0,
                };
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                if let Err(error) = preserve_corrupt_file(&path) {
                    return IndexLoadResult {
                        index: HistoryIndex::default(),
                        status: LoadStatus::Unreadable,
                        warning: Some(combine_warning(
                            warning,
                            format!(
                                "Chat history index could not be preserved at {}: {error}. The file was left unchanged and will not be saved over.",
                                path.display()
                            ),
                        )),
                        dropped_sessions: 0,
                    };
                }
                return IndexLoadResult {
                    index: HistoryIndex::default(),
                    status: LoadStatus::Corrupt,
                    warning: Some(combine_warning(
                        warning,
                        format!(
                            "Chat history index was not valid UTF-8 and has been reset. The original file was preserved at {}.",
                            path.display()
                        ),
                    )),
                    dropped_sessions: 0,
                };
            }
            Err(error) => {
                return IndexLoadResult {
                    index: HistoryIndex::default(),
                    status: LoadStatus::Unreadable,
                    warning: Some(combine_warning(
                        warning,
                        format!(
                            "Chat history could not be loaded from {}: {error}. The file was left unchanged and will not be saved over.",
                            path.display()
                        ),
                    )),
                    dropped_sessions: 0,
                };
            }
        };

        match parse_index(&raw) {
            Ok((index, dropped)) => {
                let mut warning = warning;
                let mut status = LoadStatus::Loaded;
                if dropped > 0 {
                    if let Err(error) = preserve_corrupt_copy(&path) {
                        // The parsed index stays visible, but the file must not be
                        // rewritten while its invalid entries have no backup.
                        status = LoadStatus::Unreadable;
                        warning = Some(combine_warning(
                            warning,
                            format!(
                                "The history index contained {dropped} invalid session entr{} and could not be preserved at {}: {error}. The file was left unchanged and will not be saved over.",
                                if dropped == 1 { "y" } else { "ies" },
                                path.display()
                            ),
                        ));
                    } else {
                        warning = Some(combine_warning(
                            warning,
                            format!(
                                "The history index contained {dropped} invalid session entr{}; they were ignored. The original file was preserved.",
                                if dropped == 1 { "y" } else { "ies" }
                            ),
                        ));
                    }
                }
                if let Some(privacy) = tighten_private_file(&path) {
                    warning = Some(combine_warning(warning, privacy));
                }
                IndexLoadResult {
                    index,
                    status,
                    warning,
                    dropped_sessions: dropped,
                }
            }
            Err(error) => {
                if let Err(preserve_error) = preserve_corrupt_file(&path) {
                    return IndexLoadResult {
                        index: HistoryIndex::default(),
                        status: LoadStatus::Unreadable,
                        warning: Some(combine_warning(
                            warning,
                            format!(
                                "Chat history index was invalid and could not be preserved at {}: {preserve_error}. The file was left unchanged and will not be saved over. ({error})",
                                path.display()
                            ),
                        )),
                        dropped_sessions: 0,
                    };
                }
                IndexLoadResult {
                    index: HistoryIndex::default(),
                    status: LoadStatus::Corrupt,
                    warning: Some(combine_warning(
                        warning,
                        format!(
                            "Chat history index was invalid and has been reset. The original file was preserved. ({error})"
                        ),
                    )),
                    dropped_sessions: 0,
                }
            }
        }
    }

    pub fn index_document(index: &HistoryIndex) -> Result<Vec<u8>, String> {
        #[derive(Serialize)]
        struct IndexDocument<'a> {
            version: u8,
            #[serde(rename = "activeSessionId")]
            active_session_id: Option<&'a String>,
            sessions: &'a [SessionSummary],
        }

        serialize_document(&IndexDocument {
            version: 1,
            active_session_id: index.active_session_id.as_ref(),
            sessions: &index.sessions,
        })
    }

    pub fn save_index(&self, index: &HistoryIndex) -> Result<(), String> {
        let bytes = Self::index_document(index)?;
        write_document(&self.index_path(), &bytes)
    }

    pub fn load_session(&self, session_id: &str) -> SessionLoadResult {
        let path = self.session_path(session_id);
        let raw = match read_history_text(&path) {
            Ok(Some(raw)) => raw,
            Ok(None) => {
                let sidecar = self.load_attachment_sidecar(session_id);
                return SessionLoadResult {
                    messages: Vec::new(),
                    status: LoadStatus::Missing,
                    sidecar_status: sidecar.status,
                    warning: sidecar.warning,
                };
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                if let Err(preserve_error) = preserve_corrupt_file(&path) {
                    return SessionLoadResult {
                        messages: Vec::new(),
                        status: LoadStatus::Unreadable,
                        sidecar_status: LoadStatus::Missing,
                        warning: Some(format!(
                            "Chat history for a session was not valid UTF-8 and could not be preserved at {}: {preserve_error}. The file was left unchanged and will not be saved over.",
                            path.display()
                        )),
                    };
                }
                let sidecar = self.load_attachment_sidecar(session_id);
                return SessionLoadResult {
                    messages: Vec::new(),
                    status: LoadStatus::Corrupt,
                    sidecar_status: sidecar.status,
                    warning: Some(combine_warning(
                        sidecar.warning,
                        format!(
                            "Chat history for a session was not valid UTF-8 and has been reset. The original file was preserved at {}.",
                            path.display()
                        ),
                    )),
                };
            }
            Err(error) => {
                return SessionLoadResult {
                    messages: Vec::new(),
                    status: LoadStatus::Unreadable,
                    sidecar_status: LoadStatus::Missing,
                    warning: Some(format!(
                        "Chat history for a session could not be loaded from {}: {error}. The file was left unchanged and will not be saved over.",
                        path.display()
                    )),
                };
            }
        };

        match parse_session(&raw) {
            Ok(mut messages) => {
                let mut warning = tighten_private_file(&path);
                let sidecar = self.load_attachment_sidecar(session_id);
                if let Some(sidecar_warning) = sidecar.warning {
                    warning = Some(combine_warning(warning, sidecar_warning));
                }
                for message in &mut messages {
                    if let Some(attachments) = sidecar.attachments.get(&message.id) {
                        message.attachments = Some(attachments.clone());
                    }
                }
                SessionLoadResult {
                    messages,
                    status: LoadStatus::Loaded,
                    sidecar_status: sidecar.status,
                    warning,
                }
            }
            Err(error) => {
                if let Err(preserve_error) = preserve_corrupt_file(&path) {
                    return SessionLoadResult {
                        messages: Vec::new(),
                        status: LoadStatus::Unreadable,
                        sidecar_status: LoadStatus::Missing,
                        warning: Some(format!(
                            "Chat history for a session was invalid and could not be preserved at {}: {preserve_error}. The file was left unchanged and will not be saved over. ({error})",
                            path.display()
                        )),
                    };
                }
                let sidecar = self.load_attachment_sidecar(session_id);
                SessionLoadResult {
                    messages: Vec::new(),
                    status: LoadStatus::Corrupt,
                    sidecar_status: sidecar.status,
                    warning: Some(combine_warning(
                        sidecar.warning,
                        format!(
                            "Chat history for a session was invalid and has been reset. The original file was preserved. ({error})"
                        ),
                    )),
                }
            }
        }
    }

    /// Read-only scan of stored user prompts across the given sessions, newest
    /// first. Corrupt or unreadable files are skipped rather than reset.
    pub fn prompt_history(&self, session_ids: &[String]) -> Vec<String> {
        let mut prompts = Vec::new();
        for session_id in session_ids {
            if !is_safe_session_id(session_id) {
                continue;
            }
            let Ok(Some(raw)) = read_history_text(&self.session_path(session_id)) else {
                continue;
            };
            let Ok(messages) = parse_session(&raw) else {
                continue;
            };
            for message in messages {
                if message.role == MessageRole::User && !message.content.trim().is_empty() {
                    prompts.push((message.created_at, message.content));
                }
            }
        }
        // Stable sort keeps scan order for messages with the same timestamp.
        prompts.sort_by(|left, right| right.0.cmp(&left.0));
        prompts
            .into_iter()
            .take(PROMPT_HISTORY_LIMIT)
            .map(|(_, content)| content)
            .collect()
    }

    pub fn load_attachment_sidecar(&self, session_id: &str) -> AttachmentSidecarLoadResult {
        let path = self.attachment_sidecar_path(session_id);
        let raw = match read_history_text(&path) {
            Ok(Some(raw)) => raw,
            Ok(None) => {
                return AttachmentSidecarLoadResult {
                    attachments: BTreeMap::new(),
                    status: LoadStatus::Missing,
                    warning: None,
                };
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                if let Err(preserve_error) = preserve_corrupt_file(&path) {
                    return AttachmentSidecarLoadResult {
                        attachments: BTreeMap::new(),
                        status: LoadStatus::Unreadable,
                        warning: Some(format!(
                            "Attachment metadata at {} could not be preserved: {preserve_error}. The file was left unchanged and will not be saved over.",
                            path.display()
                        )),
                    };
                }
                return AttachmentSidecarLoadResult {
                    attachments: BTreeMap::new(),
                    status: LoadStatus::Corrupt,
                    warning: Some(format!(
                        "Attachment metadata at {} was not valid UTF-8 and has been reset. The original file was preserved.",
                        path.display()
                    )),
                };
            }
            Err(error) => {
                return AttachmentSidecarLoadResult {
                    attachments: BTreeMap::new(),
                    status: LoadStatus::Unreadable,
                    warning: Some(format!(
                        "Attachment metadata could not be loaded from {}: {error}. The file was left unchanged and will not be saved over.",
                        path.display()
                    )),
                };
            }
        };
        match serde_json::from_str::<AttachmentSidecarDocument>(&raw) {
            Ok(document) if document.version == 1 => {
                let warning = tighten_private_file(&path);
                AttachmentSidecarLoadResult {
                    attachments: document.messages,
                    status: LoadStatus::Loaded,
                    warning,
                }
            }
            _ => {
                if let Err(error) = preserve_corrupt_file(&path) {
                    return AttachmentSidecarLoadResult {
                        attachments: BTreeMap::new(),
                        status: LoadStatus::Unreadable,
                        warning: Some(format!(
                            "Attachment metadata at {} could not be preserved: {error}. The file was left unchanged and will not be saved over.",
                            path.display()
                        )),
                    };
                }
                AttachmentSidecarLoadResult {
                    attachments: BTreeMap::new(),
                    status: LoadStatus::Corrupt,
                    warning: Some(
                        "Attachment metadata was invalid or unsupported and has been reset. The original file was preserved."
                            .to_owned(),
                    ),
                }
            }
        }
    }

    fn prepare_dirs(&self) -> Option<String> {
        let mut warning = None;
        if let Err(error) = prepare_private_dir(&self.history_dir) {
            warning = Some(combine_warning(
                warning,
                format!(
                    "The history directory {} could not be made private. ({error})",
                    self.history_dir.display()
                ),
            ));
        }
        warning
    }

    pub fn session_document(
        session_id: &str,
        messages: &[StoredMessage],
    ) -> Result<Vec<u8>, String> {
        #[derive(Serialize)]
        struct SessionDocument<'a> {
            version: u8,
            #[serde(rename = "sessionId")]
            session_id: &'a str,
            messages: &'a [StoredMessage],
        }

        let mut transcript_messages = messages.to_vec();
        for message in &mut transcript_messages {
            message.attachments = None;
        }
        serialize_document(&SessionDocument {
            version: 1,
            session_id,
            messages: &transcript_messages,
        })
    }

    pub(crate) fn attachment_sidecar_document(
        messages: &[StoredMessage],
    ) -> Result<Vec<u8>, String> {
        let messages = messages
            .iter()
            .filter_map(|message| {
                message
                    .attachments
                    .as_ref()
                    .map(|attachments| (message.id.clone(), attachments.clone()))
            })
            .collect();
        serialize_document(&AttachmentSidecarDocument {
            version: 1,
            messages,
        })
    }

    pub fn save_session(&self, session_id: &str, messages: &[StoredMessage]) -> Result<(), String> {
        let sidecar = Self::attachment_sidecar_document(messages)?;
        write_document(&self.attachment_sidecar_path(session_id), &sidecar)?;
        let bytes = Self::session_document(session_id, messages)?;
        write_document(&self.session_path(session_id), &bytes)
    }

    pub fn remove_session_files(&self, session_id: &str) -> io::Result<()> {
        if !is_safe_session_id(session_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid session id.",
            ));
        }

        let mut first_error = None;
        for path in [
            self.session_path(session_id),
            self.attachment_sidecar_path(session_id),
        ] {
            if let Err(error) = fs::remove_file(path) {
                if error.kind() != io::ErrorKind::NotFound {
                    first_error.get_or_insert(error);
                }
            }
        }
        if let Err(error) =
            fs::remove_dir_all(self.history_dir.join("attachments").join(session_id))
        {
            if error.kind() != io::ErrorKind::NotFound {
                first_error.get_or_insert(error);
            }
        }

        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// Serializes a document to compact JSON bytes so the caller can write it off the runtime.
pub fn serialize_document<T: Serialize>(document: &T) -> Result<Vec<u8>, String> {
    let serialized = serde_json::to_string(document).map_err(|error| error.to_string())?;
    Ok(format!("{serialized}\n").into_bytes())
}

/// Writes pre-serialized document bytes atomically.
pub fn write_document(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_file_atomic(path, bytes, Some(0o600)).map_err(|error| error.to_string())
}

fn combine_warning(existing: Option<String>, next: String) -> String {
    match existing {
        Some(existing) => format!("{existing} {next}"),
        None => next,
    }
}

pub fn prepare_private_dir(directory: &Path) -> io::Result<()> {
    crate::storage::atomic_file::prepare_private_dir(directory)
}

/// Corrects an existing world-readable history file, returning a warning if it cannot be fixed.
pub fn tighten_private_file(path: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(path).ok()?;
        if metadata.permissions().mode() & 0o077 != 0 {
            if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
                return Some(format!(
                    "The history file {} is readable by other users and its permissions could not be corrected. ({error})",
                    path.display()
                ));
            }
        }
        None
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn parse_index(raw: &str) -> Result<(HistoryIndex, usize), String> {
    let parsed: Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    let document = parsed
        .as_object()
        .ok_or_else(|| "The history index is not an object.".to_owned())?;

    let raw_sessions = document
        .get("sessions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut dropped = 0usize;
    let mut sessions = Vec::with_capacity(raw_sessions.len());
    for value in &raw_sessions {
        let valid_id = value
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(is_safe_session_id);
        if !is_session_summary(value) || !valid_id {
            dropped += 1;
            continue;
        }
        match serde_json::from_value::<SessionSummary>(value.clone()) {
            Ok(session) => sessions.push(session),
            Err(_) => dropped += 1,
        }
    }
    let active_session_id = document
        .get("activeSessionId")
        .and_then(Value::as_str)
        .filter(|id| sessions.iter().any(|session| session.id == *id))
        .map(ToOwned::to_owned)
        .or_else(|| sessions.first().map(|session| session.id.clone()));

    Ok((
        HistoryIndex {
            active_session_id,
            sessions,
        },
        dropped,
    ))
}

fn parse_session(raw: &str) -> Result<Vec<StoredMessage>, String> {
    let parsed: Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    let document = parsed
        .as_object()
        .ok_or_else(|| "The session document is not an object.".to_owned())?;
    let messages = document
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| "The session document has invalid messages.".to_owned())?;

    if !messages.iter().all(is_stored_message) {
        return Err("The session document has invalid messages.".to_owned());
    }

    Ok(messages
        .iter()
        .map(normalize_stored_message)
        .collect::<Vec<_>>())
}

const SESSION_ID_LIMIT: usize = 128;
const PROMPT_HISTORY_LIMIT: usize = 50;

/// Session ids become file names, so a persisted index may only name safe single components.
fn is_safe_session_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id.len() <= SESSION_ID_LIMIT
        && session_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn is_session_summary(value: &Value) -> bool {
    let Some(record) = value.as_object() else {
        return false;
    };
    ["id", "title", "createdAt", "updatedAt"]
        .iter()
        .all(|key| record.get(*key).is_some_and(Value::is_string))
}

fn is_stored_message(value: &Value) -> bool {
    let Some(record) = value.as_object() else {
        return false;
    };

    let role_valid = matches!(
        record.get("role").and_then(Value::as_str),
        Some("user" | "assistant")
    );
    let status_valid = matches!(
        record.get("status").and_then(Value::as_str),
        Some("complete" | "streaming" | "failed" | "interrupted")
    );

    ["id", "content", "createdAt"]
        .iter()
        .all(|key| record.get(*key).is_some_and(Value::is_string))
        && role_valid
        && status_valid
}

fn normalize_stored_message(value: &Value) -> StoredMessage {
    let record = value.as_object().expect("validated message object");
    let role = match record.get("role").and_then(Value::as_str) {
        Some("user") => MessageRole::User,
        _ => MessageRole::Assistant,
    };
    let status = match record.get("status").and_then(Value::as_str) {
        Some("streaming") => MessageStatus::Streaming,
        Some("failed") => MessageStatus::Failed,
        Some("interrupted") => MessageStatus::Interrupted,
        _ => MessageStatus::Complete,
    };

    StoredMessage {
        id: record
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        role,
        content: record
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        created_at: record
            .get("createdAt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        status,
        tool_calls: record.get("toolCalls").and_then(normalize_tool_calls),
        error: record.get("error").and_then(parse_stored_error),
        metadata: record.get("metadata").and_then(normalize_response_metadata),
        attachments: None,
        files: record.get("files").and_then(normalize_stored_file_refs),
    }
}

const STORED_FILE_REF_LIMIT: usize = 64;

fn normalize_stored_file_refs(value: &Value) -> Option<Vec<crate::protocol::StoredFileRef>> {
    let items = value.as_array()?;
    let mut refs = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for item in items.iter().take(STORED_FILE_REF_LIMIT) {
        let Some(file_ref) = crate::protocol::StoredFileRef::from_value(item) else {
            continue;
        };
        if !ids.insert(file_ref.id.clone()) {
            continue;
        }
        refs.push(file_ref);
    }
    (!refs.is_empty()).then_some(refs)
}

const TOOL_CALL_LIMIT: usize = 64;
const MAX_UI_METADATA_BYTES: usize = 256 * 1024;

fn bounded_ui_value(record: &serde_json::Map<String, Value>, key: &str) -> Option<Value> {
    let value = record.get(key)?;
    let encoded = serde_json::to_vec(value).ok()?;
    (encoded.len() <= MAX_UI_METADATA_BYTES).then(|| value.clone())
}

fn normalize_tool_calls(value: &Value) -> Option<Vec<ToolCall>> {
    let entries = value.as_array()?;
    let mut calls = Vec::new();

    for entry in entries {
        if calls.len() >= TOOL_CALL_LIMIT {
            break;
        }
        let Some(record) = entry.as_object() else {
            continue;
        };
        let Some(name) = record.get("name").and_then(Value::as_str) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let Some(arguments) = record.get("arguments").filter(|value| value.is_object()) else {
            continue;
        };
        let Some(line_index) = record
            .get("lineIndex")
            .and_then(Value::as_i64)
            .filter(|value| {
                *value >= 0
                    || (*value == -1
                        && (matches!(
                            record.get("mode").and_then(Value::as_str),
                            Some("present" | "prompt_user" | "render_spec")
                        ) || matches!(name, "present" | "prompt_user" | "render_spec")))
            })
        else {
            continue;
        };

        calls.push(ToolCall {
            id: record.get("id").and_then(Value::as_str).map(str::to_owned),
            name: name.to_owned(),
            arguments: arguments.clone(),
            truncated: record
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            line_index,
            content_offset: record
                .get("contentOffset")
                .and_then(Value::as_u64)
                .and_then(|value| usize::try_from(value).ok()),
            mode: record
                .get("mode")
                .and_then(|value| serde_json::from_value::<UiToolMode>(value.clone()).ok()),
            title: record
                .get("title")
                .and_then(Value::as_str)
                .filter(|value| value.chars().count() <= 200)
                .map(str::to_owned),
            display: record
                .get("display")
                .and_then(|value| serde_json::from_value::<UiToolDisplay>(value.clone()).ok()),
            result: bounded_ui_value(record, "result"),
            interactions: bounded_ui_value(record, "interactions"),
            ui_state: bounded_ui_value(record, "uiState"),
        });
    }

    if calls.is_empty() {
        None
    } else {
        Some(calls)
    }
}

fn parse_stored_error(value: &Value) -> Option<StoredError> {
    let record = value.as_object()?;
    let code = record.get("code")?.as_str()?.to_owned();
    let message = record.get("message")?.as_str()?.to_owned();
    Some(StoredError { code, message })
}

/// Reads a history file as UTF-8. Invalid UTF-8 is a corruption (preserved and reset),
/// not an unreadable file that blocks saving forever.
fn read_history_text(path: &Path) -> io::Result<Option<String>> {
    match fs::read(path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => Ok(Some(text)),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the file is not valid UTF-8",
            )),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Copies an invalid file aside. A failure means the original stays where it is; the
/// caller must refuse to reset over it.
fn preserve_corrupt_copy(path: &Path) -> io::Result<()> {
    let target = corrupt_target(path);
    fs::copy(path, target).map(|_| ())
}

/// Moves an invalid file aside. A failure leaves the file untouched, so overwriting it
/// would destroy the only copy.
fn preserve_corrupt_file(path: &Path) -> io::Result<()> {
    let target = corrupt_target(path);
    fs::rename(path, target)
}

fn corrupt_target(path: &Path) -> PathBuf {
    let suffix = Utc::now().format("%Y%m%d%H%M%S%3f").to_string();
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "history".to_owned());
    path.with_file_name(format!("{file_name}.corrupt-{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attachments::MAX_ATTACHMENT_BYTES;
    use crate::protocol::{
        AttachmentKind, ResponseMetadata, SessionSummary, StoredAttachment, StoredMessage, ToolCall,
    };
    use serde_json::json;
    use std::fs;

    use crate::test_support::temporary_directory;

    fn summary(id: &str) -> SessionSummary {
        SessionSummary {
            id: id.to_owned(),
            title: "Chat".to_owned(),
            created_at: "2026-01-01T00:00:00.000Z".to_owned(),
            updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
            custom_title: false,
        }
    }

    fn message(id: &str) -> StoredMessage {
        StoredMessage {
            id: id.to_owned(),
            role: MessageRole::Assistant,
            content: "hello".to_owned(),
            created_at: "2026-01-01T00:00:00.000Z".to_owned(),
            status: MessageStatus::Complete,
            tool_calls: None,
            error: None,
            metadata: None,
            attachments: None,
            files: None,
        }
    }

    #[test]
    fn round_trips_the_index() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let index = HistoryIndex {
            active_session_id: Some("session-1".to_owned()),
            sessions: vec![summary("session-1"), summary("session-2")],
        };

        store.save_index(&index).expect("save");
        let loaded = store.load_index();

        assert_eq!(loaded.index, index);
        assert!(loaded.warning.is_none());
    }

    #[test]
    fn loads_an_index_without_custom_title_metadata() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::write(
            store.index_path(),
            r#"{"version":1,"activeSessionId":"session-1","sessions":[{"id":"session-1","title":"Old chat","createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z"}]}"#,
        )
        .expect("seed");

        let loaded = store.load_index();

        assert!(loaded.warning.is_none());
        assert_eq!(loaded.index.sessions.len(), 1);
        assert!(!loaded.index.sessions[0].custom_title);
        assert_eq!(loaded.index.sessions[0].title, "Old chat");
    }

    #[test]
    fn round_trips_custom_title_metadata() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let mut renamed = summary("session-1");
        renamed.title = "Renamed".to_owned();
        renamed.custom_title = true;
        let index = HistoryIndex {
            active_session_id: Some("session-1".to_owned()),
            sessions: vec![renamed],
        };

        store.save_index(&index).expect("save");
        let loaded = store.load_index();

        assert_eq!(loaded.index, index);
        assert!(loaded.index.sessions[0].custom_title);
    }

    #[test]
    fn treats_a_missing_index_as_empty() {
        let directory = temporary_directory();
        let loaded = HistoryStore::new(&directory).load_index();
        assert_eq!(loaded.index, HistoryIndex::default());
    }

    #[test]
    fn preserves_a_corrupt_index() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::write(store.index_path(), "not json").expect("seed");

        let loaded = store.load_index();

        assert!(loaded.index.sessions.is_empty());
        assert_eq!(loaded.status, LoadStatus::Corrupt);
        assert!(loaded.warning.is_some());
        assert!(fs::read_dir(&directory)
            .expect("dir")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains(".corrupt-")));
    }

    #[test]
    fn reports_an_unreadable_index_without_moving_it() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::create_dir_all(&directory).expect("history dir");
        fs::create_dir(store.index_path()).expect("unreadable index");

        let loaded = store.load_index();

        assert_eq!(loaded.status, LoadStatus::Unreadable);
        assert!(loaded.index.sessions.is_empty());
        assert!(loaded
            .warning
            .as_deref()
            .is_some_and(|warning| warning.contains("left unchanged")));
        assert!(
            store.index_path().is_dir(),
            "the original path is preserved"
        );
        assert!(!fs::read_dir(&directory)
            .expect("dir")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains(".corrupt-")));
    }

    #[test]
    fn round_trips_a_session() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let messages = vec![message("message-1")];

        store.save_session("session-1", &messages).expect("save");
        let loaded = store.load_session("session-1");

        assert_eq!(loaded.messages, messages);
        assert_eq!(loaded.status, LoadStatus::Loaded);
        assert_eq!(loaded.sidecar_status, LoadStatus::Loaded);
        assert!(loaded.warning.is_none());
    }

    #[test]
    fn reports_an_unreadable_transcript_as_unreadable_not_corrupt() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::create_dir_all(&directory).expect("history dir");
        fs::create_dir(store.session_path("session-1")).expect("unreadable transcript");

        let loaded = store.load_session("session-1");

        assert_eq!(loaded.status, LoadStatus::Unreadable);
        assert!(loaded.messages.is_empty());
        assert!(loaded
            .warning
            .as_deref()
            .is_some_and(|warning| warning.contains("left unchanged")));
        assert!(store.session_path("session-1").is_dir());
        assert!(!fs::read_dir(&directory)
            .expect("dir")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains(".corrupt-")));
    }

    #[test]
    fn treats_invalid_utf8_as_corruption_not_unreadable_history() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::create_dir_all(&directory).expect("history dir");
        fs::write(store.index_path(), [0xff, 0xfe, 0xfd]).expect("index bytes");
        fs::write(store.session_path("session-1"), [0xff, 0xfe]).expect("transcript bytes");

        let index = store.load_index();
        assert_eq!(index.status, LoadStatus::Corrupt);
        assert!(index
            .warning
            .as_deref()
            .is_some_and(|warning| warning.contains("UTF-8")));
        let session = store.load_session("session-1");
        assert_eq!(session.status, LoadStatus::Corrupt);
        assert!(fs::read_dir(&directory)
            .expect("dir")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains(".corrupt-")));
    }

    #[test]
    fn keeps_an_unreadable_sidecar_and_loads_the_transcript() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        store
            .save_session("session-1", &[message("message-1")])
            .expect("save");
        fs::remove_file(store.attachment_sidecar_path("session-1")).expect("remove sidecar");
        fs::create_dir(store.attachment_sidecar_path("session-1")).expect("unreadable sidecar");

        let loaded = store.load_session("session-1");

        assert_eq!(loaded.status, LoadStatus::Loaded);
        assert_eq!(loaded.sidecar_status, LoadStatus::Unreadable);
        assert_eq!(loaded.messages, vec![message("message-1")]);
        assert!(store.attachment_sidecar_path("session-1").is_dir());
        assert!(loaded
            .warning
            .as_deref()
            .is_some_and(|warning| warning.contains("Attachment metadata")));
    }

    #[cfg(unix)]
    #[test]
    fn writes_private_history_files_and_directories() {
        use std::os::unix::fs::PermissionsExt;

        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        store
            .save_index(&HistoryIndex {
                active_session_id: Some("session-1".to_owned()),
                sessions: vec![summary("session-1")],
            })
            .expect("index");
        store
            .save_session("session-1", &[message("message-1")])
            .expect("session");
        store
            .write_attachment("session-1", "attachment-1", b"data")
            .expect("attachment");

        for path in [
            store.index_path(),
            store.session_path("session-1"),
            store.attachment_sidecar_path("session-1"),
            store
                .attachment_path("session-1", "attachment-1")
                .expect("attachment path"),
        ] {
            let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{}", path.display());
        }
        for path in [
            directory.clone(),
            directory.join("attachments"),
            directory.join("attachments").join("session-1"),
        ] {
            let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", path.display());
        }
    }

    #[cfg(unix)]
    #[test]
    fn corrects_a_world_readable_history_file_on_load() {
        use std::os::unix::fs::PermissionsExt;

        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::create_dir_all(&directory).expect("history dir");
        fs::write(
            store.session_path("session-1"),
            r#"{"version":1,"sessionId":"session-1","messages":[]}"#,
        )
        .expect("seed");
        fs::set_permissions(
            store.session_path("session-1"),
            fs::Permissions::from_mode(0o644),
        )
        .expect("public");

        let loaded = store.load_session("session-1");

        assert_eq!(loaded.status, LoadStatus::Loaded);
        assert!(loaded.warning.is_none());
        let mode = fs::metadata(store.session_path("session-1"))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn round_trips_attachment_metadata_in_a_sidecar_without_changing_the_transcript_shape() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let mut attached = message("message-1");
        attached.attachments = Some(vec![StoredAttachment {
            id: "attachment-1".to_owned(),
            kind: AttachmentKind::Image,
            name: "photo.png".to_owned(),
            mime: "image/png".to_owned(),
            size: 4,
        }]);

        store
            .save_session("session-1", &[attached.clone()])
            .expect("save");

        let transcript: Value = serde_json::from_str(
            &fs::read_to_string(store.session_path("session-1")).expect("transcript"),
        )
        .expect("json");
        assert!(transcript["messages"][0].get("attachments").is_none());

        let sidecar: Value = serde_json::from_str(
            &fs::read_to_string(directory.join("session-1.attachments.json")).expect("sidecar"),
        )
        .expect("json");
        assert_eq!(sidecar["version"], 1);
        assert_eq!(sidecar["messages"]["message-1"][0]["id"], "attachment-1");
        assert_eq!(sidecar["messages"]["message-1"][0]["name"], "photo.png");

        let loaded = store.load_session("session-1");
        assert_eq!(loaded.messages, vec![attached]);
        assert!(loaded.warning.is_none());
    }

    #[test]
    fn preserves_a_corrupt_attachment_sidecar_and_loads_the_transcript() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let mut attached = message("message-1");
        attached.attachments = Some(vec![StoredAttachment {
            id: "attachment-1".to_owned(),
            kind: AttachmentKind::File,
            name: "notes.txt".to_owned(),
            mime: "text/plain".to_owned(),
            size: 4,
        }]);
        store.save_session("session-1", &[attached]).expect("save");
        let sidecar_path = store.attachment_sidecar_path("session-1");
        fs::write(&sidecar_path, "not json").expect("corrupt sidecar");

        let loaded = store.load_session("session-1");

        assert_eq!(loaded.messages.len(), 1);
        assert!(loaded.messages[0].attachments.is_none());
        assert!(loaded.warning.is_some());
        assert!(!sidecar_path.exists());
        assert!(fs::read_dir(&directory)
            .expect("dir")
            .filter_map(Result::ok)
            .any(|entry| entry
                .file_name()
                .to_string_lossy()
                .contains("session-1.attachments.json.corrupt-")));
    }

    #[test]
    fn removes_session_transcript_sidecar_and_attachment_bytes_idempotently() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let mut attached = message("message-1");
        attached.attachments = Some(vec![StoredAttachment {
            id: "attachment-1".to_owned(),
            kind: AttachmentKind::Image,
            name: "photo.png".to_owned(),
            mime: "image/png".to_owned(),
            size: 4,
        }]);
        store.save_session("session-1", &[attached]).expect("save");
        store
            .write_attachment("session-1", "attachment-1", b"png!")
            .expect("write attachment");
        let attachment_directory = directory.join("attachments/session-1");

        store.remove_session_files("session-1").expect("remove");
        store
            .remove_session_files("session-1")
            .expect("remove again");

        assert!(!store.session_path("session-1").exists());
        assert!(!store.attachment_sidecar_path("session-1").exists());
        assert!(!attachment_directory.exists());
    }

    #[test]
    fn session_cleanup_rejects_traversal_ids() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let outside = directory.join("outside.json");
        fs::write(&outside, "keep").expect("seed outside");

        let error = store
            .remove_session_files("../outside")
            .expect_err("unsafe session id");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read_to_string(outside).expect("outside"), "keep");
    }

    #[test]
    fn writes_and_reads_attachment_bytes_at_the_session_scoped_path() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);

        store
            .write_attachment("session-1", "attachment-1", b"hello")
            .expect("write");
        let path = directory.join("attachments/session-1/attachment-1");
        assert_eq!(fs::read(&path).expect("read"), b"hello");

        store
            .write_attachment("session-1", "attachment-1", b"world")
            .expect("replace");
        assert_eq!(
            store
                .read_attachment("session-1", "attachment-1")
                .expect("read"),
            b"world"
        );
    }

    #[test]
    fn rejects_unsafe_attachment_paths_before_touching_the_filesystem() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);

        let error = store
            .write_attachment("../escape", "attachment-1", b"hello")
            .expect_err("unsafe session");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let error = store
            .read_attachment("session-1", "../escape")
            .expect_err("unsafe attachment");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!directory.join("attachments").exists());
        assert!(!directory.join("escape").exists());
    }

    #[test]
    fn returns_not_found_for_a_missing_attachment() {
        let store = HistoryStore::new(temporary_directory());

        let error = store
            .read_attachment("session-1", "attachment-1")
            .expect_err("missing attachment");

        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn rejects_a_non_regular_attachment_file() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::create_dir_all(directory.join("attachments/session-1/attachment-1"))
            .expect("seed directory");

        let error = store
            .read_attachment("session-1", "attachment-1")
            .expect_err("directory attachment");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn rejects_attachment_reads_over_the_byte_limit() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let path = directory.join("attachments/session-1/attachment-1");
        fs::create_dir_all(path.parent().expect("parent")).expect("seed parent");
        fs::write(&path, vec![0u8; MAX_ATTACHMENT_BYTES as usize + 1]).expect("seed bytes");

        let error = store
            .read_attachment("session-1", "attachment-1")
            .expect_err("oversized attachment");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_empty_and_oversized_attachment_writes() {
        let store = HistoryStore::new(temporary_directory());

        let error = store
            .write_attachment("session-1", "attachment-1", b"")
            .expect_err("empty attachment");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let error = store
            .write_attachment(
                "session-1",
                "attachment-1",
                &vec![0u8; MAX_ATTACHMENT_BYTES as usize + 1],
            )
            .expect_err("oversized attachment");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_symlink_attachment() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let outside = directory.join("outside");
        fs::write(&outside, b"hello").expect("seed outside");
        let path = directory.join("attachments/session-1/attachment-1");
        fs::create_dir_all(path.parent().expect("parent")).expect("seed parent");
        std::os::unix::fs::symlink(&outside, &path).expect("symlink");

        let error = store
            .read_attachment("session-1", "attachment-1")
            .expect_err("symlink attachment");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_symlinked_attachment_directory() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let outside = directory.join("outside");
        fs::create_dir(&outside).expect("seed outside");
        let attachments = directory.join("attachments");
        fs::create_dir(&attachments).expect("seed attachments");
        std::os::unix::fs::symlink(&outside, attachments.join("session-1"))
            .expect("symlink directory");

        let error = store
            .write_attachment("session-1", "attachment-1", b"hello")
            .expect_err("symlink directory");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let error = store
            .read_attachment("session-1", "attachment-1")
            .expect_err("symlink directory");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!outside.join("attachment-1").exists());
    }

    #[test]
    fn preserves_a_corrupt_session() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::write(store.session_path("session-1"), "{not json").expect("seed");

        let loaded = store.load_session("session-1");

        assert!(loaded.messages.is_empty());
        assert!(loaded.warning.is_some());
        assert!(fs::read_dir(&directory)
            .expect("dir")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains(".corrupt-")));
    }

    #[test]
    fn rejects_a_session_with_invalid_messages() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::write(
            store.session_path("session-1"),
            json!({ "version": 1, "sessionId": "session-1", "messages": [{ "id": "x" }] })
                .to_string(),
        )
        .expect("seed");

        let loaded = store.load_session("session-1");

        assert!(loaded.messages.is_empty());
        assert!(loaded.warning.is_some());
    }

    #[test]
    fn loads_a_pre_metadata_document() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::write(
            store.session_path("session-1"),
            r#"{"version":1,"sessionId":"session-1","messages":[{"id":"old-message","role":"assistant","content":"old answer","createdAt":"2025-01-01T00:00:00.000Z","status":"complete"}]}"#,
        )
        .expect("seed");

        let loaded = store.load_session("session-1");

        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].id, "old-message");
        assert!(loaded.messages[0].metadata.is_none());
        assert!(loaded.messages[0].tool_calls.is_none());
        assert!(loaded.messages[0].attachments.is_none());
        assert!(loaded.warning.is_none());
    }

    #[test]
    fn round_trips_tool_calls() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let mut assistant = message("message-1");
        assistant.tool_calls = Some(vec![
            ToolCall {
                id: Some("call-1".to_owned()),
                name: "search".to_owned(),
                arguments: json!({ "query": "docs", "nested": { "depth": 2 } }),
                truncated: true,
                line_index: 0,
                ..Default::default()
            },
            ToolCall {
                id: None,
                name: "read".to_owned(),
                arguments: json!({ "path": "README.md" }),
                truncated: false,
                line_index: 3,
                ..Default::default()
            },
        ]);

        store
            .save_session("session-1", std::slice::from_ref(&assistant))
            .expect("save");
        let raw: Value = serde_json::from_str(
            &fs::read_to_string(store.session_path("session-1")).expect("read"),
        )
        .expect("json");
        let calls = raw["messages"][0]["toolCalls"].as_array().expect("calls");
        assert_eq!(calls[0]["lineIndex"], 0);
        assert_eq!(calls[0]["truncated"], true);
        assert!(calls[1].get("id").is_none());
        assert!(calls[1].get("truncated").is_none());

        let loaded = store.load_session("session-1");
        assert_eq!(loaded.messages, vec![assistant]);
        assert!(loaded.warning.is_none());
    }

    #[test]
    fn skips_unusable_tool_calls_and_keeps_valid_ones() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::write(
            store.session_path("session-1"),
            json!({
                "version": 1,
                "sessionId": "session-1",
                "messages": [{
                    "id": "m1",
                    "role": "assistant",
                    "content": "answer",
                    "createdAt": "2026-01-01T00:00:00.000Z",
                    "status": "complete",
                    "toolCalls": [
                        { "name": "search", "arguments": { "query": "docs" }, "lineIndex": 0 },
                        "not an object",
                        { "name": "", "arguments": {}, "lineIndex": 1 },
                        { "name": "no-object-args", "arguments": [1, 2], "lineIndex": 2 },
                        { "name": "negative-index", "arguments": {}, "lineIndex": -1 },
                        { "name": "float-index", "arguments": {}, "lineIndex": 1.5 },
                        { "name": "string-index", "arguments": {}, "lineIndex": "3" },
                        {
                            "name": "read",
                            "arguments": { "path": "README.md" },
                            "lineIndex": 2,
                            "id": 42,
                            "truncated": "yes"
                        }
                    ]
                }]
            })
            .to_string(),
        )
        .expect("seed");

        let loaded = store.load_session("session-1");

        assert!(loaded.warning.is_none());
        let message = loaded.messages.first().expect("message");
        let calls = message.tool_calls.as_ref().expect("tool calls");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "search");
        assert_eq!(calls[0].arguments["query"], "docs");
        assert_eq!(calls[0].line_index, 0);
        assert!(!calls[0].truncated);
        assert_eq!(calls[1].name, "read");
        assert_eq!(calls[1].id, None);
        assert!(!calls[1].truncated);
        assert_eq!(calls[1].line_index, 2);
    }

    #[test]
    fn keeps_a_message_when_every_tool_call_is_unusable() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::write(
            store.session_path("session-1"),
            json!({
                "version": 1,
                "sessionId": "session-1",
                "messages": [{
                    "id": "m1",
                    "role": "assistant",
                    "content": "answer",
                    "createdAt": "2026-01-01T00:00:00.000Z",
                    "status": "complete",
                    "toolCalls": [
                        { "name": "", "arguments": {}, "lineIndex": 0 },
                        { "name": "missing-arguments", "lineIndex": 1 },
                        null
                    ]
                }]
            })
            .to_string(),
        )
        .expect("seed");

        let loaded = store.load_session("session-1");

        assert!(loaded.warning.is_none());
        assert_eq!(loaded.messages.len(), 1);
        assert!(loaded.messages[0].tool_calls.is_none());
    }

    #[test]
    fn keeps_a_message_with_unusable_metadata() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::write(
            store.session_path("session-1"),
            r#"{"version":1,"sessionId":"session-1","messages":[{"id":"kept","role":"assistant","content":"kept answer","createdAt":"2026-01-01T00:00:00.000Z","status":"complete","metadata":{"schema":"1","generated_at":"not a date","latency_ms":-1}}]}"#,
        )
        .expect("seed");

        let loaded = store.load_session("session-1");

        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].id, "kept");
        assert!(loaded.messages[0].metadata.is_none());
        assert!(loaded.warning.is_none());
    }

    #[test]
    fn drops_unknown_metadata_fields() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::write(
            store.session_path("session-1"),
            r#"{"version":1,"sessionId":"session-1","messages":[{"id":"m1","role":"assistant","content":"answer","createdAt":"2026-01-01T00:00:00.000Z","status":"complete","metadata":{"schema":1,"generated_at":"2026-11-21T12:00:00.000Z","latency_ms":812,"unknown_top":"dropped","usage":{"input_tokens":1200,"unknown_counter":4}}}]}"#,
        )
        .expect("seed");

        let loaded = store.load_session("session-1");
        let metadata: &ResponseMetadata = loaded.messages[0].metadata.as_ref().expect("metadata");

        let usage = metadata.usage.as_ref().expect("usage");
        assert_eq!(
            usage.input_tokens.as_ref().map(|value| value.to_string()),
            Some("1200".to_owned())
        );
        assert!(usage.output_tokens.is_none());
    }
    #[test]
    fn drops_persisted_index_entries_with_traversal_ids() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let raw = json!({
            "version": 1,
            "activeSessionId": "../escape",
            "sessions": [
                { "id": "safe-session", "title": "Safe", "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z" },
                { "id": "../escape", "title": "Escape", "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z" },
                { "id": "a/b", "title": "Slash", "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z" }
            ]
        })
        .to_string();
        fs::write(store.index_path(), raw).expect("seed");

        let loaded = store.load_index();

        assert_eq!(
            loaded
                .index
                .sessions
                .iter()
                .map(|session| session.id.as_str())
                .collect::<Vec<_>>(),
            vec!["safe-session"]
        );
        assert_eq!(
            loaded.index.active_session_id.as_deref(),
            Some("safe-session"),
            "an unsafe active id must fall back to the first safe session"
        );
    }

    #[test]
    fn keeps_loading_when_every_persisted_id_is_unsafe() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let raw = json!({
            "version": 1,
            "activeSessionId": "../../../etc/passwd",
            "sessions": [
                { "id": "../../../etc/passwd", "title": "Escape", "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z" }
            ]
        })
        .to_string();
        fs::write(store.index_path(), raw).expect("seed");

        let loaded = store.load_index();

        assert!(loaded.index.sessions.is_empty());
        assert!(loaded.index.active_session_id.is_none());
    }
    #[test]
    fn round_trips_optional_ui_tool_call_metadata() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let mut assistant = message("message-1");
        assistant.tool_calls = Some(vec![ToolCall {
            id: Some("call-ui".to_owned()),
            name: "prompt_user".to_owned(),
            arguments: json!({ "question": "Continue?" }),
            truncated: false,
            line_index: -1,
            content_offset: Some(3),
            mode: Some(UiToolMode::PromptUser),
            title: Some("Choose".to_owned()),
            display: Some(UiToolDisplay::Standalone),
            result: Some(json!({ "value": "Yes" })),
            interactions: Some(
                json!({ "entries": [{ "type": "action", "payload": { "$input": "Yes" } }] }),
            ),
            ui_state: Some(json!({ "city": "Paris" })),
        }]);

        store
            .save_session("session-1", std::slice::from_ref(&assistant))
            .expect("save");
        let loaded = store.load_session("session-1");
        assert_eq!(loaded.messages, vec![assistant]);
        assert!(loaded.warning.is_none());
    }

    #[test]
    fn ignores_malformed_or_oversized_optional_ui_metadata() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        fs::write(
            store.session_path("session-1"),
            json!({
                "version": 1,
                "sessionId": "session-1",
                "messages": [{
                    "id": "m1",
                    "role": "assistant",
                    "content": "answer",
                    "createdAt": "2026-01-01T00:00:00.000Z",
                    "status": "complete",
                    "toolCalls": [{
                        "name": "prompt_user",
                        "arguments": {},
                        "lineIndex": -1,
                        "mode": "unknown",
                        "title": 42,
                        "display": "popup",
                        "result": { "value": "x".repeat(300 * 1024) },
                        "interactions": "not-an-object",
                        "uiState": []
                    }]
                }]
            })
            .to_string(),
        )
        .expect("seed");

        let loaded = store.load_session("session-1");
        assert!(loaded.warning.is_none());
        let call = &loaded.messages[0].tool_calls.as_ref().expect("call")[0];
        assert_eq!(call.mode, None);
        assert_eq!(call.title, None);
        assert_eq!(call.display, None);
        assert_eq!(call.result, None);
        assert_eq!(call.interactions, Some(json!("not-an-object")));
        assert_eq!(call.ui_state, Some(json!([])));
    }

    fn user_message(id: &str, content: &str, created_at: &str) -> StoredMessage {
        StoredMessage {
            id: id.to_owned(),
            role: MessageRole::User,
            content: content.to_owned(),
            created_at: created_at.to_owned(),
            status: MessageStatus::Complete,
            tool_calls: None,
            error: None,
            metadata: None,
            attachments: None,
            files: None,
        }
    }

    #[test]
    fn prompt_history_orders_across_sessions_and_keeps_duplicates() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);

        let attachment_only = StoredMessage {
            attachments: Some(vec![StoredAttachment {
                id: "a1".to_owned(),
                kind: AttachmentKind::File,
                name: "notes.txt".to_owned(),
                mime: "text/plain".to_owned(),
                size: 5,
            }]),
            ..user_message("a1", "", "2026-01-01T00:00:09.000Z")
        };
        store
            .save_session(
                "session-a",
                &[
                    user_message("a1", "first", "2026-01-01T00:00:01.000Z"),
                    user_message("a2", "same", "2026-01-01T00:00:03.000Z"),
                    attachment_only,
                    message("a3"),
                ],
            )
            .expect("save a");
        store
            .save_session(
                "session-b",
                &[
                    user_message("b1", "second", "2026-01-01T00:00:02.000Z"),
                    user_message("b2", "same", "2026-01-01T00:00:04.000Z"),
                    user_message("b3", "   ", "2026-01-01T00:00:10.000Z"),
                ],
            )
            .expect("save b");

        let history = store.prompt_history(&["session-a".to_owned(), "session-b".to_owned()]);

        assert_eq!(history, vec!["same", "same", "second", "first"]);
    }

    #[test]
    fn prompt_history_caps_the_newest_fifty_prompts() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        let messages = (0..51)
            .map(|index| {
                user_message(
                    &format!("m{index}"),
                    &format!("prompt-{index}"),
                    &format!("2026-01-01T00:00:{index:02}.000Z"),
                )
            })
            .collect::<Vec<_>>();
        store.save_session("session-a", &messages).expect("save");

        let history = store.prompt_history(&["session-a".to_owned()]);

        assert_eq!(history.len(), 50);
        assert_eq!(history.first().map(String::as_str), Some("prompt-50"));
        assert_eq!(history.last().map(String::as_str), Some("prompt-1"));
    }

    #[test]
    fn prompt_history_skips_missing_corrupt_and_unreadable_files() {
        let directory = temporary_directory();
        let store = HistoryStore::new(&directory);
        store
            .save_session(
                "good",
                &[user_message("m1", "keep me", "2026-01-01T00:00:01.000Z")],
            )
            .expect("save good");
        fs::write(store.session_path("corrupt"), "{not json").expect("corrupt");
        fs::write(store.session_path("invalid-utf8"), [0xff, 0xfe]).expect("invalid utf8");
        fs::create_dir(store.session_path("directory")).expect("directory");
        fs::write(
            store.session_path("bad-role"),
            json!({
                "version": 1,
                "sessionId": "bad-role",
                "messages": [{
                    "id": "m1",
                    "role": "system",
                    "content": "not recalled",
                    "createdAt": "2026-01-01T00:00:02.000Z",
                    "status": "complete"
                }]
            })
            .to_string(),
        )
        .expect("bad role");

        let history = store.prompt_history(&[
            "missing".to_owned(),
            "corrupt".to_owned(),
            "invalid-utf8".to_owned(),
            "directory".to_owned(),
            "bad-role".to_owned(),
            "../escape".to_owned(),
            "good".to_owned(),
        ]);

        assert_eq!(history, vec!["keep me"]);
    }
}
