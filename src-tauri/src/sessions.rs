use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::{DateTime, SecondsFormat, Utc};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::attachments::is_safe_attachment_name;
use crate::errors::{AppError, ErrorCode};
use crate::protocol::{
    AttachmentPayload, MessageRole, MessageStatus, ResponseMetadata, SessionDeletionResult,
    SessionSnapshot, SessionSummary, StoredAttachment, StoredError, StoredMessage, ToolCall,
};
use crate::storage::history::{write_document, HistoryIndex, HistoryStore, LoadStatus};

pub const FALLBACK_TITLE: &str = "New chat";
pub const TITLE_LIMIT: usize = 60;
const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(250);
const MAX_CACHED_SESSIONS: usize = 5;
const MAX_WARNINGS: usize = 20;

pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;
pub type IdFactory = Arc<dyn Fn() -> String + Send + Sync>;
pub type ChangeListener = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct SessionStoreOptions {
    pub debounce: Duration,
    pub now: Option<Clock>,
    pub id_factory: Option<IdFactory>,
}

impl Default for SessionStoreOptions {
    fn default() -> Self {
        Self {
            debounce: DEFAULT_DEBOUNCE,
            now: None,
            id_factory: None,
        }
    }
}

struct Inner {
    history: HistoryStore,
    now: Clock,
    id_factory: IdFactory,
    debounce: Duration,
    index: HistoryIndex,
    messages: HashMap<String, Vec<StoredMessage>>,
    /// Most-recently-used first. Only clean sessions (no timer, not dirty) are evicted.
    usage: Vec<String>,
    dirty: HashSet<String>,
    /// Per-session mutation counters so an in-flight write cannot clear a newer change.
    transcript_revisions: HashMap<String, u64>,
    timers: HashMap<String, tokio::task::JoinHandle<()>>,
    /// One write lock per session so writes never overlap or reorder.
    write_locks: HashMap<String, Arc<Mutex<()>>>,
    /// Sessions whose transcript is being deleted. Writes prepared before the deletion
    /// must not recreate the file afterwards.
    deleting: HashSet<String>,
    /// Sessions whose transcript or sidecar could not be read. Saving is blocked until a
    /// later load succeeds so an unreadable file is never replaced with empty data.
    unreadable: HashSet<String>,
    index_unreadable: bool,
    index_dirty: bool,
    index_generation: u64,
    index_write_lock: Arc<Mutex<()>>,
    warnings: Vec<String>,
    listener: Option<ChangeListener>,
    notice_listener: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

#[derive(Clone)]
pub struct SessionStore {
    inner: Arc<Mutex<Inner>>,
    attachment_reads: Arc<tokio::sync::Semaphore>,
}

/// Bytes to write after the store lock is released.
struct PreparedWrite {
    store: Arc<Mutex<Inner>>,
    history: HistoryStore,
    write_lock: Arc<Mutex<()>>,
    session_id: String,
    revision: u64,
    sidecar_bytes: Vec<u8>,
    session_bytes: Vec<u8>,
}

impl PreparedWrite {
    async fn execute(self) -> Result<(), AppError> {
        let _guard = self.write_lock.lock().await;
        {
            let inner = self.store.lock().await;
            let exists = inner
                .index
                .sessions
                .iter()
                .any(|session| session.id == self.session_id);
            if inner.deleting.contains(&self.session_id) || !exists {
                return Ok(());
            }
        }

        let PreparedWrite {
            history,
            session_id,
            sidecar_bytes,
            session_bytes,
            ..
        } = self;

        tokio::task::spawn_blocking(move || -> Result<(), String> {
            write_document(
                &history.attachment_sidecar_path(&session_id),
                &sidecar_bytes,
            )?;
            write_document(&history.session_path(&session_id), &session_bytes)?;
            Ok(())
        })
        .await
        .map_err(|error| AppError::internal(format!("The history writer failed. ({error})")))?
        .map_err(history_save_error)
    }
}

/// State captured under the store lock before a deletion is persisted.
struct DeletionPlan {
    session_id: String,
    previous_index: HistoryIndex,
    previous_usage: Vec<String>,
    previous_dirty: HashSet<String>,
    cached_before: HashSet<String>,
    deleted_messages: Option<Vec<StoredMessage>>,
    replacement_id: Option<String>,
    replacement_bytes: Option<Vec<u8>>,
    sessions: Vec<SessionSummary>,
    active_session: SessionSnapshot,
    history: HistoryStore,
    write_lock: Arc<Mutex<()>>,
    listener: Option<ChangeListener>,
}

/// Serializes a session snapshot under the store lock and prepares it for an off-runtime write.
/// A tombstoned session yields no write so a deletion is never undone by an older flush.
fn prepare_session_write(
    inner: &mut Inner,
    store: &Arc<Mutex<Inner>>,
    session_id: &str,
) -> Result<Option<PreparedWrite>, AppError> {
    if let Some(handle) = inner.timers.remove(session_id) {
        handle.abort();
    }

    if inner.deleting.contains(session_id) {
        inner.dirty.remove(session_id);
        return Ok(None);
    }

    if inner.index_unreadable || inner.unreadable.contains(session_id) {
        // Keep the session dirty: a later successful read clears the block and retries.
        return Ok(None);
    }

    let Some(messages) = inner.messages.get(session_id).cloned() else {
        inner.dirty.remove(session_id);
        return Err(AppError::internal(format!(
            "Session \"{session_id}\" is not cached."
        )));
    };

    let sidecar_bytes =
        HistoryStore::attachment_sidecar_document(&messages).map_err(history_save_error)?;
    let session_bytes =
        HistoryStore::session_document(session_id, &messages).map_err(history_save_error)?;

    let write_lock = Arc::clone(
        inner
            .write_locks
            .entry(session_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    );
    let revision = inner
        .transcript_revisions
        .get(session_id)
        .copied()
        .unwrap_or(0);

    Ok(Some(PreparedWrite {
        store: Arc::clone(store),
        history: inner.history.clone(),
        write_lock,
        session_id: session_id.to_owned(),
        revision,
        sidecar_bytes,
        session_bytes,
    }))
}

impl SessionStore {
    pub fn new(history: HistoryStore, options: SessionStoreOptions) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                history,
                now: options.now.unwrap_or_else(|| Arc::new(Utc::now)),
                id_factory: options
                    .id_factory
                    .unwrap_or_else(|| Arc::new(|| Uuid::new_v4().to_string())),
                debounce: options.debounce,
                index: HistoryIndex::default(),
                messages: HashMap::new(),
                usage: Vec::new(),
                dirty: HashSet::new(),
                transcript_revisions: HashMap::new(),
                timers: HashMap::new(),
                write_locks: HashMap::new(),
                deleting: HashSet::new(),
                unreadable: HashSet::new(),
                index_unreadable: false,
                index_dirty: false,
                index_generation: 0,
                index_write_lock: Arc::new(Mutex::new(())),
                warnings: Vec::new(),
                listener: None,
                notice_listener: None,
            })),
            attachment_reads: Arc::new(tokio::sync::Semaphore::new(2)),
        }
    }

    pub async fn initialize(&self) -> Result<(), AppError> {
        let mut inner = self.inner.lock().await;

        let loaded = inner.history.load_index();
        if let Some(warning) = loaded.warning {
            push_warning(&mut inner, warning);
        }
        let dropped_sessions = loaded.dropped_sessions;
        inner.index = loaded.index;
        inner.index_unreadable = loaded.status == LoadStatus::Unreadable;
        if dropped_sessions > 0 {
            mark_index_dirty(&mut inner);
        }

        let mut initial_session = None;
        if inner.index_unreadable {
            // The index could not be read: keep it untouched and do not synthesize a
            // replacement session that would be written over the unreadable file.
        } else {
            if inner.index.sessions.is_empty() {
                let session = build_session(&inner);
                inner.index.sessions.push(session.clone());
                inner.index.active_session_id = Some(session.id.clone());
                cache_messages(&mut inner, &session.id, Vec::new());
                mark_index_dirty(&mut inner);
                initial_session = Some(session.id);
            }

            let active_is_valid = inner
                .index
                .active_session_id
                .as_ref()
                .is_some_and(|active| {
                    inner
                        .index
                        .sessions
                        .iter()
                        .any(|session| &session.id == active)
                });

            if !active_is_valid {
                inner.index.active_session_id = inner
                    .index
                    .sessions
                    .first()
                    .map(|session| session.id.clone());
                mark_index_dirty(&mut inner);
            }
        }

        let mut recovered_active = None;
        if let Some(active) = inner.index.active_session_id.clone() {
            recovered_active = load_session_inner(&mut inner, &active);
        }
        drop(inner);

        if let Some(active) = recovered_active {
            let _ = flush_session(&self.inner, &active).await;
        }

        if let Some(session_id) = initial_session {
            flush_session(&self.inner, &session_id).await?;
        }
        flush_index(&self.inner).await
    }

    pub async fn get_warnings(&self) -> Vec<String> {
        self.inner.lock().await.warnings.clone()
    }

    pub async fn set_change_listener(&self, listener: ChangeListener) {
        self.inner.lock().await.listener = Some(listener);
    }

    pub async fn set_notice_listener(&self, listener: Arc<dyn Fn(String) + Send + Sync>) {
        self.inner.lock().await.notice_listener = Some(listener);
    }

    pub async fn list(&self) -> Vec<SessionSummary> {
        let inner = self.inner.lock().await;
        let mut sessions = inner.index.sessions.clone();
        sessions.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
        sessions
    }

    pub async fn get_active_session_id(&self) -> Option<String> {
        self.inner.lock().await.index.active_session_id.clone()
    }

    pub async fn has_session(&self, session_id: &str) -> bool {
        self.inner
            .lock()
            .await
            .index
            .sessions
            .iter()
            .any(|session| session.id == session_id)
    }

    pub async fn get_snapshot(&self, session_id: &str) -> Result<SessionSnapshot, AppError> {
        let snapshot = {
            let mut inner = self.inner.lock().await;
            ensure_session(&inner, session_id)?;
            let recovered = load_session_inner(&mut inner, session_id);
            let snapshot = snapshot_locked(&inner, session_id)?;
            (snapshot, recovered)
        };
        if snapshot.1.is_some() {
            let _ = flush_session(&self.inner, session_id).await;
        }
        Ok(snapshot.0)
    }

    pub async fn get_active_snapshot(&self) -> Result<SessionSnapshot, AppError> {
        let session_id = self
            .inner
            .lock()
            .await
            .index
            .active_session_id
            .clone()
            .ok_or_else(|| AppError::not_found("No active session is available."))?;
        self.get_snapshot(&session_id).await
    }

    pub async fn prompt_history(&self) -> Vec<String> {
        let (history, session_ids) = {
            let inner = self.inner.lock().await;
            (
                inner.history.clone(),
                inner
                    .index
                    .sessions
                    .iter()
                    .map(|session| session.id.clone())
                    .collect::<Vec<_>>(),
            )
        };
        tokio::task::spawn_blocking(move || history.prompt_history(&session_ids))
            .await
            .unwrap_or_default()
    }

    pub async fn read_attachment(
        &self,
        session_id: &str,
        attachment_id: &str,
    ) -> Result<Vec<u8>, AppError> {
        let history = {
            let inner = self.inner.lock().await;
            ensure_session(&inner, session_id)?;
            inner.history.clone()
        };
        let session_id = session_id.to_owned();
        let attachment_id = attachment_id.to_owned();
        let _permit = self
            .attachment_reads
            .acquire()
            .await
            .map_err(|_| AppError::internal("The attachment reader is unavailable."))?;

        tokio::task::spawn_blocking(move || history.read_attachment(&session_id, &attachment_id))
            .await
            .map_err(|error| {
                AppError::internal(format!("The attachment reader failed. ({error})"))
            })?
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => AppError::not_found("Attachment not found."),
                std::io::ErrorKind::InvalidInput | std::io::ErrorKind::InvalidData => {
                    AppError::configuration("Invalid attachment path or size.")
                }
                _ => AppError::internal(format!("The attachment could not be read. ({error})")),
            })
    }

    pub async fn create(&self) -> Result<SessionSummary, AppError> {
        let (session, session_id, listener) = {
            let mut inner = self.inner.lock().await;
            ensure_history_writable(&inner)?;
            let session = build_session(&inner);
            inner.index.sessions.push(session.clone());
            inner.index.active_session_id = Some(session.id.clone());
            cache_messages(&mut inner, &session.id, Vec::new());
            mark_index_dirty(&mut inner);
            let session_id = session.id.clone();
            (session, session_id, inner.listener.clone())
        };

        flush_session(&self.inner, &session_id).await?;
        flush_index(&self.inner).await?;
        notify(listener);
        Ok(session)
    }

    pub async fn activate(&self, session_id: &str) -> Result<SessionSnapshot, AppError> {
        let (snapshot, listener) = {
            let mut inner = self.inner.lock().await;
            ensure_session(&inner, session_id)?;
            load_session_locked(&mut inner, session_id);
            inner.index.active_session_id = Some(session_id.to_owned());
            mark_index_dirty(&mut inner);
            (snapshot_locked(&inner, session_id)?, inner.listener.clone())
        };

        flush_index(&self.inner).await?;
        notify(listener);
        Ok(snapshot)
    }

    /// Renames a session without touching its timestamps or position in the list.
    pub async fn rename(&self, session_id: &str, title: &str) -> Result<SessionSummary, AppError> {
        let normalized = normalize_title(title)?;

        let (summary, previous, listener) = {
            let mut inner = self.inner.lock().await;
            ensure_history_writable(&inner)?;
            let (summary, previous) = {
                let session = inner
                    .index
                    .sessions
                    .iter_mut()
                    .find(|session| session.id == session_id)
                    .ok_or_else(|| {
                        AppError::not_found(format!("Session \"{session_id}\" does not exist."))
                    })?;
                let previous = (session.title.clone(), session.custom_title);
                session.title = normalized.clone();
                session.custom_title = true;
                (session.clone(), previous)
            };
            mark_index_dirty(&mut inner);
            (summary, previous, inner.listener.clone())
        };

        if let Err(error) = flush_index(&self.inner).await {
            let mut inner = self.inner.lock().await;
            if let Some(session) = inner
                .index
                .sessions
                .iter_mut()
                .find(|session| session.id == session_id)
            {
                if session.title == normalized && session.custom_title {
                    session.title = previous.0;
                    session.custom_title = previous.1;
                }
            }
            inner.index_dirty = true;
            inner.index_generation = inner.index_generation.wrapping_add(1);
            return Err(error);
        }

        notify(listener);
        Ok(summary)
    }

    /// Deletes a session and returns the remaining list with the newly active session.
    pub async fn delete(&self, session_id: &str) -> Result<SessionDeletionResult, AppError> {
        let plan = {
            let mut inner = self.inner.lock().await;

            ensure_session(&inner, session_id)?;
            ensure_session_writable(&inner, session_id)?;

            let previous_index = inner.index.clone();
            let previous_usage = inner.usage.clone();
            let previous_dirty = inner.dirty.clone();
            let cached_before: HashSet<String> = inner.messages.keys().cloned().collect();
            let deleted_messages = inner.messages.get(session_id).cloned();

            if let Some(handle) = inner.timers.remove(session_id) {
                handle.abort();
            }
            inner.deleting.insert(session_id.to_owned());

            inner
                .index
                .sessions
                .retain(|session| session.id != session_id);
            inner.messages.remove(session_id);
            inner.usage.retain(|id| id != session_id);
            inner.dirty.remove(session_id);

            let mut replacement_id = None;
            let mut replacement_bytes = None;
            if inner.index.sessions.is_empty() {
                let session = build_session(&inner);
                replacement_id = Some(session.id.clone());
                inner.index.sessions.push(session);
                inner.index.active_session_id = replacement_id.clone();
                let id = replacement_id.clone().expect("replacement id");
                cache_messages(&mut inner, &id, Vec::new());
                replacement_bytes =
                    Some(HistoryStore::session_document(&id, &[]).map_err(history_save_error)?);
            }

            let active_is_valid = inner
                .index
                .active_session_id
                .as_ref()
                .is_some_and(|active| {
                    inner
                        .index
                        .sessions
                        .iter()
                        .any(|session| &session.id == active)
                });
            if !active_is_valid {
                let mut remaining = inner.index.sessions.clone();
                remaining.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
                let next = remaining
                    .first()
                    .map(|session| session.id.clone())
                    .ok_or_else(|| AppError::internal("No session is available."))?;
                inner.index.active_session_id = Some(next);
            }

            let active_id = inner
                .index
                .active_session_id
                .clone()
                .ok_or_else(|| AppError::internal("No active session is available."))?;
            load_session_locked(&mut inner, &active_id);
            let active_session = snapshot_locked(&inner, &active_id)?;

            let mut sessions = inner.index.sessions.clone();
            sessions.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
            mark_index_dirty(&mut inner);

            let write_lock = Arc::clone(
                inner
                    .write_locks
                    .entry(session_id.to_owned())
                    .or_insert_with(|| Arc::new(Mutex::new(()))),
            );

            DeletionPlan {
                session_id: session_id.to_owned(),
                previous_index,
                previous_usage,
                previous_dirty,
                cached_before,
                deleted_messages,
                replacement_id,
                replacement_bytes,
                sessions,
                active_session,
                history: inner.history.clone(),
                write_lock,
                listener: inner.listener.clone(),
            }
        };

        let _guard = plan.write_lock.lock().await;
        let history = plan.history.clone();
        let replacement = plan
            .replacement_id
            .clone()
            .zip(plan.replacement_bytes.clone());

        let write_result = async {
            if let Some((id, bytes)) = replacement {
                tokio::task::spawn_blocking(move || {
                    write_document(&history.session_path(&id), &bytes)
                })
                .await
                .map_err(|error| {
                    AppError::internal(format!("The history writer failed. ({error})"))
                })?
                .map_err(history_save_error)?;
            }
            flush_index(&self.inner).await
        }
        .await;

        if let Err(error) = write_result {
            let replacement_path = plan
                .replacement_id
                .as_ref()
                .map(|id| plan.history.session_path(id));
            {
                let mut inner = self.inner.lock().await;
                // Restore only what this delete changed; a concurrent rename or touch
                // in another session must survive the rollback.
                if let Some(summary) = plan
                    .previous_index
                    .sessions
                    .iter()
                    .find(|session| session.id == plan.session_id)
                    .cloned()
                {
                    if !inner
                        .index
                        .sessions
                        .iter()
                        .any(|session| session.id == plan.session_id)
                    {
                        let position = plan
                            .previous_index
                            .sessions
                            .iter()
                            .position(|session| session.id == plan.session_id)
                            .unwrap_or(0)
                            .min(inner.index.sessions.len());
                        inner.index.sessions.insert(position, summary);
                    }
                }
                if plan.previous_index.active_session_id.as_deref() == Some(&plan.session_id) {
                    inner.index.active_session_id = Some(plan.session_id.clone());
                }
                inner.index_dirty = true;
                inner.index_generation = inner.index_generation.wrapping_add(1);
                if plan.previous_usage.iter().any(|id| id == &plan.session_id) {
                    inner.usage.retain(|id| id != &plan.session_id);
                    inner.usage.insert(0, plan.session_id.clone());
                }
                if plan.previous_dirty.contains(&plan.session_id) {
                    inner.dirty.insert(plan.session_id.clone());
                }

                let stale: Vec<String> = inner
                    .messages
                    .keys()
                    .filter(|id| !plan.cached_before.contains(*id))
                    .cloned()
                    .collect();
                for id in stale {
                    inner.messages.remove(&id);
                }
                if let Some(messages) = plan.deleted_messages {
                    inner.messages.insert(plan.session_id.clone(), messages);
                }
                inner.deleting.remove(&plan.session_id);
            }
            if let Some(path) = replacement_path {
                let _ = tokio::task::spawn_blocking(move || std::fs::remove_file(path)).await;
            }
            return Err(error);
        }

        let history = plan.history.clone();
        let session_id = plan.session_id.clone();
        let removal =
            tokio::task::spawn_blocking(move || history.remove_session_files(&session_id)).await;
        let removal_error = match removal {
            Ok(Ok(())) => None,
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => None,
            Ok(Err(error)) => Some(error.to_string()),
            Err(error) => Some(error.to_string()),
        };

        {
            let mut inner = self.inner.lock().await;
            if let Some(error) = removal_error {
                push_warning(
                    &mut inner,
                    format!("Chat history for the deleted session could not be removed. ({error})"),
                );
            }
            inner.deleting.remove(&plan.session_id);
        }
        notify(plan.listener);

        Ok(SessionDeletionResult {
            sessions: plan.sessions,
            active_session: plan.active_session,
            agent_session_deleted: false,
        })
    }

    pub async fn append_user_message(
        &self,
        session_id: &str,
        text: &str,
        attachments: &[AttachmentPayload],
    ) -> Result<StoredMessage, AppError> {
        let (history, write_lock) = {
            let mut inner = self.inner.lock().await;
            ensure_session(&inner, session_id)?;
            load_session_locked(&mut inner, session_id);
            ensure_session_writable(&inner, session_id)?;
            let write_lock = Arc::clone(
                inner
                    .write_locks
                    .entry(session_id.to_owned())
                    .or_insert_with(|| Arc::new(Mutex::new(()))),
            );
            (inner.history.clone(), write_lock)
        };
        let write_guard = write_lock.lock().await;
        {
            let inner = self.inner.lock().await;
            ensure_session(&inner, session_id)?;
        }

        let decoded = attachments
            .iter()
            .map(decode_attachment)
            .collect::<Result<Vec<_>, _>>()?;
        let metadata: Vec<StoredAttachment> = if decoded.is_empty() {
            Vec::new()
        } else {
            let session_id = session_id.to_owned();
            tokio::task::spawn_blocking(move || -> Result<Vec<StoredAttachment>, AppError> {
                let mut metadata = Vec::with_capacity(decoded.len());
                for (attachment, bytes) in decoded {
                    history
                        .write_attachment(&session_id, &attachment.id, &bytes)
                        .map_err(|error| {
                            AppError::internal(format!(
                                "An attachment could not be saved. ({error})"
                            ))
                        })?;
                    metadata.push(attachment);
                }
                Ok(metadata)
            })
            .await
            .map_err(|error| {
                AppError::internal(format!("The attachment writer failed. ({error})"))
            })??
        };
        let (message, listener) = {
            let mut inner = self.inner.lock().await;
            ensure_session(&inner, session_id)?;
            load_session_locked(&mut inner, session_id);
            ensure_session_writable(&inner, session_id)?;

            let created_at = now_iso(&inner);
            let message = StoredMessage {
                id: (inner.id_factory)(),
                role: MessageRole::User,
                content: text.to_owned(),
                created_at: created_at.clone(),
                status: MessageStatus::Complete,
                tool_calls: None,
                error: None,
                metadata: None,
                attachments: (!metadata.is_empty()).then_some(metadata.clone()),
                files: None,
            };

            let is_first_user_message = {
                let messages = inner.messages.entry(session_id.to_owned()).or_default();
                let is_first = !messages.iter().any(|entry| entry.role == MessageRole::User);
                messages.push(message.clone());
                is_first
            };

            if is_first_user_message {
                if let Some(session) = inner
                    .index
                    .sessions
                    .iter_mut()
                    .find(|session| session.id == session_id)
                {
                    if !session.custom_title {
                        let title_source = if text.trim().is_empty() {
                            metadata
                                .first()
                                .map(|attachment| attachment.name.as_str())
                                .filter(|name| is_safe_attachment_name(name))
                                .unwrap_or(text)
                        } else {
                            text
                        };
                        session.title = derive_title(title_source);
                    }
                }
            }
            touch_session(&mut inner, session_id, &created_at);
            mark_index_dirty(&mut inner);
            bump_transcript_revision(&mut inner, session_id);

            (message, inner.listener.clone())
        };
        drop(write_guard);

        // The user message is durable before the prompt is sent.
        flush_session(&self.inner, session_id).await?;
        notify(listener);
        Ok(message)
    }

    pub async fn begin_assistant_message(
        &self,
        session_id: &str,
    ) -> Result<StoredMessage, AppError> {
        let mut inner = self.inner.lock().await;
        ensure_session(&inner, session_id)?;
        load_session_locked(&mut inner, session_id);

        let created_at = now_iso(&inner);
        let message = StoredMessage {
            id: (inner.id_factory)(),
            role: MessageRole::Assistant,
            content: String::new(),
            created_at: created_at.clone(),
            status: MessageStatus::Streaming,
            tool_calls: None,
            error: None,
            metadata: None,
            attachments: None,
            files: None,
        };

        inner
            .messages
            .entry(session_id.to_owned())
            .or_default()
            .push(message.clone());
        touch_session(&mut inner, session_id, &created_at);
        mark_index_dirty(&mut inner);
        schedule_save(&mut inner, &self.inner, session_id);

        Ok(message)
    }

    pub async fn append_delta(&self, session_id: &str, message_id: &str, content: &str) {
        let mut inner = self.inner.lock().await;
        let Some(messages) = inner.messages.get_mut(session_id) else {
            return;
        };
        let Some(message) = messages.iter_mut().find(|message| message.id == message_id) else {
            return;
        };

        message.content.push_str(content);
        let updated_at = now_iso(&inner);
        touch_session(&mut inner, session_id, &updated_at);
        schedule_save(&mut inner, &self.inner, session_id);
    }

    pub async fn append_tool_call(
        &self,
        session_id: &str,
        message_id: &str,
        mut call: ToolCall,
    ) -> Option<usize> {
        let mut inner = self.inner.lock().await;
        let messages = inner.messages.get_mut(session_id)?;
        let message = messages
            .iter_mut()
            .find(|message| message.id == message_id)?;

        if call.line_index < 0 {
            // Unbound UI calls render at the text position where they arrived.
            call.content_offset = Some(message.content.encode_utf16().count());
        }
        let content_offset = call.content_offset;
        message.tool_calls.get_or_insert_with(Vec::new).push(call);
        let updated_at = now_iso(&inner);
        touch_session(&mut inner, session_id, &updated_at);
        schedule_save(&mut inner, &self.inner, session_id);
        content_offset
    }

    /// Persists one served file reference with the assistant message. Repeated ids are
    /// ignored so a duplicated `file_ref` frame cannot create a second card.
    pub async fn append_file_ref(
        &self,
        session_id: &str,
        message_id: &str,
        file_ref: crate::protocol::StoredFileRef,
    ) {
        let mut inner = self.inner.lock().await;
        let Some(messages) = inner.messages.get_mut(session_id) else {
            return;
        };
        let Some(message) = messages.iter_mut().find(|entry| entry.id == message_id) else {
            return;
        };
        let files = message.files.get_or_insert_with(Vec::new);
        if files.iter().any(|entry| entry.id == file_ref.id) {
            return;
        }
        files.push(file_ref);
        let updated_at = now_iso(&inner);
        touch_session(&mut inner, session_id, &updated_at);
        schedule_save(&mut inner, &self.inner, session_id);
    }

    pub async fn set_tool_result(
        &self,
        session_id: &str,
        message_id: &str,
        tool_call_id: &str,
        result: serde_json::Value,
    ) {
        let mut inner = self.inner.lock().await;
        let Some(messages) = inner.messages.get_mut(session_id) else {
            return;
        };
        let Some(message) = messages.iter_mut().find(|message| message.id == message_id) else {
            return;
        };
        let Some(call) = message.tool_calls.as_mut().and_then(|calls| {
            calls
                .iter_mut()
                .find(|call| call.id.as_deref() == Some(tool_call_id))
        }) else {
            return;
        };
        call.result = Some(result);
        let updated_at = now_iso(&inner);
        touch_session(&mut inner, session_id, &updated_at);
        schedule_save(&mut inner, &self.inner, session_id);
    }

    pub async fn complete_assistant(
        &self,
        session_id: &str,
        message_id: &str,
        metadata: Option<ResponseMetadata>,
    ) -> Result<(), AppError> {
        self.mutate_and_flush(session_id, |inner| {
            let updated_at = now_iso(inner);
            touch_session(inner, session_id, &updated_at);
            if let Some(messages) = inner.messages.get_mut(session_id) {
                if let Some(message) = messages.iter_mut().find(|entry| entry.id == message_id) {
                    message.status = MessageStatus::Complete;
                    if metadata.is_some() {
                        message.metadata = metadata;
                    }
                }
            }
        })
        .await
    }

    pub async fn interrupt_assistant(
        &self,
        session_id: &str,
        message_id: Option<&str>,
    ) -> Result<(), AppError> {
        self.mutate_and_flush(session_id, |inner| {
            let updated_at = now_iso(inner);
            touch_session(inner, session_id, &updated_at);
            if let Some(message_id) = message_id {
                if let Some(messages) = inner.messages.get_mut(session_id) {
                    if let Some(message) = messages.iter_mut().find(|entry| entry.id == message_id)
                    {
                        message.status = MessageStatus::Interrupted;
                    }
                }
            }
        })
        .await
    }

    pub async fn fail_request(
        &self,
        session_id: &str,
        assistant_message_id: Option<&str>,
        code: ErrorCode,
        message: &str,
    ) -> Result<(), AppError> {
        self.mutate_and_flush(session_id, |inner| {
            let error = StoredError {
                code: code.as_str().to_owned(),
                message: message.to_owned(),
            };

            if let Some(messages) = inner.messages.get_mut(session_id) {
                if let Some(assistant_id) = assistant_message_id {
                    if let Some(assistant) =
                        messages.iter_mut().find(|entry| entry.id == assistant_id)
                    {
                        assistant.status = MessageStatus::Failed;
                        assistant.error = Some(error.clone());
                    }
                }

                if let Some(user) = messages
                    .iter_mut()
                    .rev()
                    .find(|entry| entry.role == MessageRole::User)
                {
                    user.status = MessageStatus::Failed;
                    user.error = Some(error);
                }
            }
        })
        .await
    }

    pub async fn flush(&self, session_id: &str) -> Result<(), AppError> {
        flush_session(&self.inner, session_id).await
    }

    pub async fn flush_all(&self) -> Result<(), AppError> {
        let session_ids: Vec<String> = self.inner.lock().await.messages.keys().cloned().collect();
        let mut failures = Vec::new();

        for session_id in session_ids {
            if let Err(error) = flush_session(&self.inner, &session_id).await {
                failures.push(error.message);
            }
        }
        if let Err(error) = flush_index(&self.inner).await {
            failures.push(error.message);
        }

        if failures.is_empty() {
            Ok(())
        } else {
            Err(AppError::internal(format!(
                "Chat history could not be saved for {} session(s): {}",
                failures.len(),
                failures.join("; ")
            )))
        }
    }

    /// Applies one in-memory mutation, then persists the session.
    async fn mutate_and_flush<F>(&self, session_id: &str, mutate: F) -> Result<(), AppError>
    where
        F: FnOnce(&mut Inner),
    {
        let listener = {
            let mut inner = self.inner.lock().await;
            mutate(&mut inner);
            bump_transcript_revision(&mut inner, session_id);
            inner.listener.clone()
        };

        flush_session(&self.inner, session_id).await?;
        notify(listener);
        Ok(())
    }
}

fn build_session(inner: &Inner) -> SessionSummary {
    let timestamp = now_iso(inner);
    SessionSummary {
        id: (inner.id_factory)(),
        title: FALLBACK_TITLE.to_owned(),
        created_at: timestamp.clone(),
        updated_at: timestamp,
        custom_title: false,
    }
}

fn now_iso(inner: &Inner) -> String {
    (inner.now)().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn ensure_session(inner: &Inner, session_id: &str) -> Result<(), AppError> {
    if inner
        .index
        .sessions
        .iter()
        .any(|session| session.id == session_id)
    {
        Ok(())
    } else {
        Err(AppError::not_found(format!(
            "Session \"{session_id}\" does not exist."
        )))
    }
}

fn touch_session(inner: &mut Inner, session_id: &str, timestamp: &str) {
    if let Some(session) = inner
        .index
        .sessions
        .iter_mut()
        .find(|session| session.id == session_id)
    {
        session.updated_at = timestamp.to_owned();
    }
}

fn mark_index_dirty(inner: &mut Inner) {
    inner.index_dirty = true;
    inner.index_generation = inner.index_generation.wrapping_add(1);
}

fn ensure_history_writable(inner: &Inner) -> Result<(), AppError> {
    if inner.index_unreadable {
        return Err(AppError::configuration(
            "Chat history is read-only because the history index could not be read. Fix the file or directory permissions and restart the application.",
        ));
    }
    Ok(())
}

fn ensure_session_writable(inner: &Inner, session_id: &str) -> Result<(), AppError> {
    ensure_history_writable(inner)?;
    if inner.unreadable.contains(session_id) {
        return Err(AppError::configuration(
            "This chat is read-only because its history file could not be read. Fix the file permissions, then reopen the chat to resume saving.",
        ));
    }
    Ok(())
}

fn push_warning(inner: &mut Inner, warning: String) {
    if inner.warnings.contains(&warning) {
        return;
    }
    inner.warnings.push(warning.clone());
    if inner.warnings.len() > MAX_WARNINGS {
        let excess = inner.warnings.len() - MAX_WARNINGS;
        inner.warnings.drain(..excess);
    }
    if let Some(listener) = &inner.notice_listener {
        listener(warning);
    }
}

fn touch_usage(inner: &mut Inner, session_id: &str) {
    inner.usage.retain(|id| id != session_id);
    inner.usage.insert(0, session_id.to_owned());
}

fn is_clean(inner: &Inner, session_id: &str) -> bool {
    !inner.dirty.contains(session_id) && !inner.timers.contains_key(session_id)
}

/// Caches a session transcript and evicts least recently used clean sessions past the cap.
fn cache_messages(inner: &mut Inner, session_id: &str, messages: Vec<StoredMessage>) {
    inner.messages.insert(session_id.to_owned(), messages);
    touch_usage(inner, session_id);
    evict_clean_sessions(inner);
}

fn evict_clean_sessions(inner: &mut Inner) {
    if inner.messages.len() <= MAX_CACHED_SESSIONS {
        return;
    }

    let active = inner.index.active_session_id.clone();
    let candidates: Vec<String> = inner
        .usage
        .iter()
        .rev()
        .filter(|id| Some(*id) != active.as_ref() && is_clean(inner, id))
        .cloned()
        .collect();

    for session_id in candidates {
        if inner.messages.len() <= MAX_CACHED_SESSIONS {
            break;
        }
        inner.messages.remove(&session_id);
        inner.usage.retain(|id| id != &session_id);
    }
}

fn load_session_locked(inner: &mut Inner, session_id: &str) {
    let _ = load_session_inner(inner, session_id);
}

fn load_session_inner(inner: &mut Inner, session_id: &str) -> Option<String> {
    let retry = inner.unreadable.contains(session_id);
    if inner.messages.contains_key(session_id) && !retry {
        touch_usage(inner, session_id);
        return None;
    }

    let loaded = inner.history.load_session(session_id);
    if let Some(warning) = loaded.warning {
        push_warning(inner, warning);
    }

    if loaded.status == LoadStatus::Unreadable {
        inner.unreadable.insert(session_id.to_owned());
        if inner.messages.contains_key(session_id) {
            touch_usage(inner, session_id);
        } else {
            // Keep the in-memory view empty but do not cache it as a successful load:
            // the next snapshot retries the read.
            cache_messages(inner, session_id, Vec::new());
        }
        return None;
    }

    let mut was_unreadable = inner.unreadable.remove(session_id);
    if loaded.sidecar_status == LoadStatus::Unreadable {
        inner.unreadable.insert(session_id.to_owned());
        was_unreadable = true;
    }

    let mut recovered = false;
    let messages: Vec<StoredMessage> = loaded
        .messages
        .into_iter()
        .map(|mut message| {
            if message.status == MessageStatus::Streaming {
                recovered = true;
                message.status = MessageStatus::Interrupted;
            }
            message
        })
        .collect();

    cache_messages(inner, session_id, messages);
    if recovered || was_unreadable {
        // Rewrite the recovered status, or resume saving after a read-only spell.
        inner.dirty.insert(session_id.to_owned());
        bump_transcript_revision(inner, session_id);
        return Some(session_id.to_owned());
    }
    None
}

fn snapshot_locked(inner: &Inner, session_id: &str) -> Result<SessionSnapshot, AppError> {
    let session = inner
        .index
        .sessions
        .iter()
        .find(|session| session.id == session_id)
        .cloned()
        .ok_or_else(|| AppError::not_found(format!("Session \"{session_id}\" does not exist.")))?;

    Ok(SessionSnapshot {
        session,
        messages: inner.messages.get(session_id).cloned().unwrap_or_default(),
    })
}

fn schedule_save(inner: &mut Inner, store: &Arc<Mutex<Inner>>, session_id: &str) {
    bump_transcript_revision(inner, session_id);
    arm_save_timer(inner, store, session_id);
}

fn bump_transcript_revision(inner: &mut Inner, session_id: &str) {
    let revision = inner
        .transcript_revisions
        .entry(session_id.to_owned())
        .or_insert(0);
    *revision = revision.wrapping_add(1);
}

fn arm_save_timer(inner: &mut Inner, store: &Arc<Mutex<Inner>>, session_id: &str) {
    inner.dirty.insert(session_id.to_owned());
    if let Some(handle) = inner.timers.remove(session_id) {
        handle.abort();
    }

    let store = Arc::clone(store);
    let owned_id = session_id.to_owned();
    let debounce = inner.debounce;

    let handle = tokio::spawn(async move {
        tokio::time::sleep(debounce).await;
        {
            let mut inner = store.lock().await;
            inner.timers.remove(&owned_id);
            if !inner.dirty.contains(&owned_id) {
                return;
            }
        }
        // A failed debounce write keeps the session dirty for the next flush.
        let _ = flush_session(&store, &owned_id).await;
        let _ = flush_index(&store).await;
    });

    inner.timers.insert(session_id.to_owned(), handle);
}

/// Persists one session: serialize under the store lock, then write off the runtime.
async fn flush_session(store: &Arc<Mutex<Inner>>, session_id: &str) -> Result<(), AppError> {
    let prepared = {
        let mut inner = store.lock().await;
        prepare_session_write(&mut inner, store, session_id)?
    };
    let Some(prepared) = prepared else {
        return Ok(());
    };
    let session_id_owned = prepared.session_id.clone();
    let revision = prepared.revision;

    let result = prepared.execute().await;
    let mut reschedule = false;
    {
        let mut inner = store.lock().await;
        match &result {
            Ok(()) => {
                let current = inner
                    .transcript_revisions
                    .get(&session_id_owned)
                    .copied()
                    .unwrap_or(0);
                if current == revision {
                    inner.dirty.remove(&session_id_owned);
                    evict_clean_sessions(&mut inner);
                } else {
                    // A newer mutation landed while this write was in flight.
                    reschedule = true;
                }
            }
            Err(_) => {
                // Keep the session dirty so a later flush retries it.
                inner.dirty.insert(session_id_owned.clone());
            }
        }
    }
    result?;
    if reschedule {
        let mut inner = store.lock().await;
        arm_save_timer(&mut inner, store, &session_id_owned);
    }
    // The transcript is durable before the index that references it.
    flush_index(store).await
}

async fn flush_index(store: &Arc<Mutex<Inner>>) -> Result<(), AppError> {
    let prepared = {
        let inner = store.lock().await;
        if inner.index_unreadable || !inner.index_dirty {
            return Ok(());
        }
        let generation = inner.index_generation;
        let bytes = HistoryStore::index_document(&inner.index).map_err(history_save_error)?;
        (
            inner.history.clone(),
            bytes,
            generation,
            Arc::clone(&inner.index_write_lock),
        )
    };

    let (history, bytes, generation, write_lock) = prepared;
    let _guard = write_lock.lock().await;
    {
        let inner = store.lock().await;
        if !inner.index_dirty || inner.index_generation != generation {
            // A newer mutation has its own flush; do not write this stale snapshot.
            return Ok(());
        }
    }

    let result = tokio::task::spawn_blocking(move || {
        write_document(&history.index_path(), &bytes).map_err(history_save_error)
    })
    .await
    .map_err(|error| AppError::internal(format!("The history writer failed. ({error})")))?;

    let mut inner = store.lock().await;
    match result {
        Ok(()) => {
            if inner.index_generation == generation {
                inner.index_dirty = false;
            }
            Ok(())
        }
        Err(error) => {
            inner.index_dirty = true;
            Err(error)
        }
    }
}

fn history_save_error(error: String) -> AppError {
    AppError::internal(format!("Chat history could not be saved: {error}"))
}

fn decode_attachment(
    attachment: &AttachmentPayload,
) -> Result<(StoredAttachment, Vec<u8>), AppError> {
    let bytes = STANDARD
        .decode(&attachment.data)
        .map_err(|_| AppError::configuration("Attachment data is not valid base64."))?;
    if bytes.len() as u64 != attachment.size {
        return Err(AppError::configuration(
            "Attachment size does not match its data.",
        ));
    }
    Ok((
        StoredAttachment {
            id: attachment.id.clone(),
            kind: attachment.kind,
            name: attachment.name.clone(),
            mime: attachment.mime.clone(),
            size: attachment.size,
        },
        bytes,
    ))
}

fn notify(listener: Option<ChangeListener>) {
    if let Some(listener) = listener {
        listener();
    }
}

/// Trims a user supplied title and enforces the shared storage limit.
pub fn normalize_title(title: &str) -> Result<String, AppError> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(AppError::configuration(
            "The session title cannot be empty.",
        ));
    }
    if trimmed.chars().count() > TITLE_LIMIT {
        return Err(AppError::configuration(format!(
            "The session title must be at most {TITLE_LIMIT} characters."
        )));
    }
    Ok(trimmed.to_owned())
}

pub fn derive_title(text: &str) -> String {
    let mut normalized = String::new();
    let mut truncated = false;
    let mut characters = 0usize;

    for word in text.split_whitespace() {
        if !normalized.is_empty() {
            characters += 1;
            if characters > TITLE_LIMIT {
                truncated = true;
                break;
            }
            normalized.push(' ');
        }

        for character in word.chars() {
            characters += 1;
            if characters > TITLE_LIMIT {
                truncated = true;
                break;
            }
            normalized.push(character);
        }
        if truncated {
            break;
        }
    }

    if normalized.is_empty() {
        return FALLBACK_TITLE.to_owned();
    }
    if !truncated {
        return normalized;
    }

    let mut shortened: String = normalized.chars().take(TITLE_LIMIT - 1).collect();
    shortened.push('…');
    shortened
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AttachmentKind, AttachmentPayload, SessionSummary, StoredAttachment};
    use crate::storage::history::HistoryStore;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
    use std::sync::Arc;

    struct Harness {
        directory: PathBuf,
        store: SessionStore,
    }

    fn harness(debounce_ms: u64) -> Harness {
        let directory = tempfile::tempdir().expect("temp dir").keep();
        let history = HistoryStore::new(directory.join("history"));
        let sequence = Arc::new(AtomicU64::new(0));
        let tick = Arc::new(AtomicI64::new(0));
        let store = SessionStore::new(
            history,
            SessionStoreOptions {
                debounce: Duration::from_millis(debounce_ms),
                id_factory: Some(Arc::new(move || {
                    format!("id-{}", sequence.fetch_add(1, Ordering::Relaxed) + 1)
                })),
                now: Some(Arc::new(move || {
                    let seconds = tick.fetch_add(1, Ordering::Relaxed) + 1;
                    DateTime::from_timestamp(1767225600 + seconds, 0).expect("timestamp")
                })),
            },
        );
        Harness { directory, store }
    }

    async fn reopen(directory: &Path) -> SessionStore {
        let store = SessionStore::new(
            HistoryStore::new(directory.join("history")),
            SessionStoreOptions {
                debounce: Duration::from_millis(5),
                ..Default::default()
            },
        );
        store.initialize().await.expect("initialize");
        store
    }

    fn attachment_payload(name: &str, size: u64, data: &str) -> AttachmentPayload {
        AttachmentPayload {
            id: "attachment-1".to_owned(),
            kind: AttachmentKind::File,
            name: name.to_owned(),
            mime: "application/pdf".to_owned(),
            size,
            data: data.to_owned(),
        }
    }

    #[tokio::test]
    async fn creates_one_default_empty_session_on_first_launch() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");

        let sessions = harness.store.list().await;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, FALLBACK_TITLE);
        assert_eq!(
            harness.store.get_active_session_id().await.as_deref(),
            Some(sessions[0].id.as_str())
        );
        assert!(harness
            .store
            .get_active_snapshot()
            .await
            .expect("snapshot")
            .messages
            .is_empty());
    }

    #[tokio::test]
    async fn restores_the_active_session_and_messages_after_restart() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let active = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&active, "hello there", &[])
            .await
            .expect("append");

        let reopened = reopen(&harness.directory).await;

        assert_eq!(
            reopened.get_active_session_id().await.as_deref(),
            Some(active.as_str())
        );
        let snapshot = reopened.get_active_snapshot().await.expect("snapshot");
        assert_eq!(snapshot.messages.len(), 1);
        assert_eq!(snapshot.messages[0].content, "hello there");
    }

    #[tokio::test]
    async fn prompt_history_observes_prompts_from_multiple_sessions() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let first = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&first, "first prompt", &[])
            .await
            .expect("append first");
        let second = harness.store.create().await.expect("create");
        harness
            .store
            .append_user_message(&second.id, "second prompt", &[])
            .await
            .expect("append second");

        let history = harness.store.prompt_history().await;

        assert_eq!(history, vec!["second prompt", "first prompt"]);
    }

    #[tokio::test]
    async fn flush_persists_attachment_metadata_in_the_sidecar() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        let message = harness
            .store
            .append_user_message(&session_id, "with a photo", &[])
            .await
            .expect("append");
        let attachment = StoredAttachment {
            id: "attachment-1".to_owned(),
            kind: AttachmentKind::Image,
            name: "photo.png".to_owned(),
            mime: "image/png".to_owned(),
            size: 4,
        };
        {
            let mut inner = harness.store.inner.lock().await;
            inner
                .messages
                .get_mut(&session_id)
                .expect("messages")
                .iter_mut()
                .find(|entry| entry.id == message.id)
                .expect("message")
                .attachments = Some(vec![attachment.clone()]);
        }

        harness.store.flush(&session_id).await.expect("flush");

        let history = HistoryStore::new(harness.directory.join("history"));
        assert!(history.attachment_sidecar_path(&session_id).exists());
        let reopened = reopen(&harness.directory).await;
        let snapshot = reopened.get_active_snapshot().await.expect("snapshot");
        assert_eq!(snapshot.messages[0].attachments, Some(vec![attachment]));
    }

    #[tokio::test]
    async fn isolates_messages_between_sessions() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let first = harness.store.get_active_session_id().await.expect("active");
        let second = harness.store.create().await.expect("create");

        harness
            .store
            .append_user_message(&second.id, "session B", &[])
            .await
            .expect("append b");
        harness
            .store
            .append_user_message(&first, "session A", &[])
            .await
            .expect("append a");

        let first_snapshot = harness.store.get_snapshot(&first).await.expect("first");
        let second_snapshot = harness
            .store
            .get_snapshot(&second.id)
            .await
            .expect("second");
        assert_eq!(first_snapshot.messages[0].content, "session A");
        assert_eq!(second_snapshot.messages[0].content, "session B");
    }

    #[tokio::test]
    async fn derives_and_truncates_titles() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");

        harness
            .store
            .append_user_message(&session_id, "  hello   world  ", &[])
            .await
            .expect("append");
        assert_eq!(harness.store.list().await[0].title, "hello world");

        let long = harness.store.create().await.expect("create");
        harness
            .store
            .append_user_message(&long.id, &"x".repeat(120), &[])
            .await
            .expect("append long");
        let title = harness
            .store
            .list()
            .await
            .into_iter()
            .find(|session| session.id == long.id)
            .expect("session")
            .title;
        assert!(title.chars().count() <= TITLE_LIMIT);
        assert!(title.ends_with('…'));
    }

    #[tokio::test]
    async fn persists_an_attachment_only_message_and_derives_its_title() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        let attachment = attachment_payload("quarterly-report.pdf", 5, "aGVsbG8=");

        let message = harness
            .store
            .append_user_message(&session_id, " \n\t ", std::slice::from_ref(&attachment))
            .await
            .expect("append attachment");

        assert_eq!(message.content, " \n\t ");
        assert_eq!(message.attachments.as_ref().expect("metadata").len(), 1);
        assert_eq!(
            message.attachments.as_ref().expect("metadata")[0].name,
            "quarterly-report.pdf"
        );
        assert_eq!(harness.store.list().await[0].title, "quarterly-report.pdf");

        let history = HistoryStore::new(harness.directory.join("history"));
        assert_eq!(
            history
                .read_attachment(&session_id, "attachment-1")
                .expect("read attachment"),
            b"hello"
        );

        let reopened = reopen(&harness.directory).await;
        let snapshot = reopened.get_snapshot(&session_id).await.expect("snapshot");
        assert_eq!(snapshot.session.title, "quarterly-report.pdf");
        assert_eq!(snapshot.messages[0].attachments, message.attachments);
    }

    #[tokio::test]
    async fn reads_attachment_bytes_through_the_session_store() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        let attachment = attachment_payload("report.pdf", 5, "aGVsbG8=");

        harness
            .store
            .append_user_message(&session_id, "hello", std::slice::from_ref(&attachment))
            .await
            .expect("append attachment");

        let bytes = harness
            .store
            .read_attachment(&session_id, "attachment-1")
            .await
            .expect("read attachment");
        assert_eq!(bytes, b"hello");
    }

    #[tokio::test]
    async fn returns_not_found_for_unknown_attachment_reads() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");

        for (session, attachment) in [
            ("missing", "attachment-1"),
            (session_id.as_str(), "missing"),
        ] {
            let error = harness
                .store
                .read_attachment(session, attachment)
                .await
                .expect_err("missing attachment");
            assert_eq!(error.code, ErrorCode::NotFound);
        }
    }

    #[tokio::test]
    async fn rejects_traversal_in_attachment_reads() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");

        let error = harness
            .store
            .read_attachment(&session_id, "../escape")
            .await
            .expect_err("invalid attachment id");
        assert_eq!(error.code, ErrorCode::Configuration);
    }

    #[tokio::test]
    async fn keeps_a_custom_title_for_an_attachment_only_first_message() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .rename(&session_id, "Manual title")
            .await
            .expect("rename");
        let attachment = attachment_payload("quarterly-report.pdf", 5, "aGVsbG8=");

        harness
            .store
            .append_user_message(&session_id, "", std::slice::from_ref(&attachment))
            .await
            .expect("append attachment");

        assert_eq!(harness.store.list().await[0].title, "Manual title");
    }

    #[tokio::test]
    async fn falls_back_to_the_default_title_for_an_unusable_attachment_name() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        let attachment = attachment_payload("", 5, "aGVsbG8=");

        harness
            .store
            .append_user_message(&session_id, "", std::slice::from_ref(&attachment))
            .await
            .expect("append attachment");

        assert_eq!(harness.store.list().await[0].title, FALLBACK_TITLE);
    }

    #[tokio::test]
    async fn does_not_append_a_message_when_an_attachment_write_fails() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        fs::write(harness.directory.join("history/attachments"), b"blocked")
            .expect("block attachment directory");
        let attachment = attachment_payload("quarterly-report.pdf", 5, "aGVsbG8=");

        let result = harness
            .store
            .append_user_message(&session_id, "", std::slice::from_ref(&attachment))
            .await;

        assert!(result.is_err(), "the attachment write must fail");
        let snapshot = harness
            .store
            .get_snapshot(&session_id)
            .await
            .expect("snapshot");
        assert!(snapshot.messages.is_empty());
        assert_eq!(snapshot.session.title, FALLBACK_TITLE);
    }

    #[tokio::test]
    async fn does_not_append_a_message_when_the_decoded_size_mismatches() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        let attachment = attachment_payload("quarterly-report.pdf", 4, "aGVsbG8=");

        let result = harness
            .store
            .append_user_message(&session_id, "", std::slice::from_ref(&attachment))
            .await;

        assert!(result.is_err(), "the declared size must match the bytes");
        let snapshot = harness
            .store
            .get_snapshot(&session_id)
            .await
            .expect("snapshot");
        assert!(snapshot.messages.is_empty());
        let history = HistoryStore::new(harness.directory.join("history"));
        assert_eq!(
            history
                .read_attachment(&session_id, "attachment-1")
                .expect_err("missing attachment")
                .kind(),
            std::io::ErrorKind::NotFound
        );
    }

    #[tokio::test]
    async fn does_not_append_a_message_when_attachment_base64_is_invalid() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        let attachment = attachment_payload("quarterly-report.pdf", 5, "not base64!");

        let result = harness
            .store
            .append_user_message(&session_id, "", std::slice::from_ref(&attachment))
            .await;

        assert!(result.is_err(), "invalid base64 must be rejected");
        let snapshot = harness
            .store
            .get_snapshot(&session_id)
            .await
            .expect("snapshot");
        assert!(snapshot.messages.is_empty());
    }

    #[tokio::test]
    async fn orders_sessions_by_most_recent_activity() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let first = harness.store.get_active_session_id().await.expect("active");
        harness.store.create().await.expect("create");
        harness
            .store
            .append_user_message(&first, "activity", &[])
            .await
            .expect("append");

        assert_eq!(harness.store.list().await[0].id, first);
    }

    #[tokio::test]
    async fn marks_a_streaming_message_interrupted_on_load() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        let history = HistoryStore::new(harness.directory.join("history"));
        history
            .save_session(
                &session_id,
                &[StoredMessage {
                    id: "assistant-1".to_owned(),
                    role: MessageRole::Assistant,
                    content: "partial".to_owned(),
                    created_at: "2026-01-01T00:00:00.000Z".to_owned(),
                    status: MessageStatus::Streaming,
                    tool_calls: None,
                    error: None,
                    metadata: None,
                    attachments: None,
                    files: None,
                }],
            )
            .expect("seed");

        let reopened = reopen(&harness.directory).await;
        let snapshot = reopened.get_active_snapshot().await.expect("snapshot");

        assert_eq!(snapshot.messages[0].status, MessageStatus::Interrupted);
        assert_eq!(snapshot.messages[0].content, "partial");

        let raw: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(history.session_path(&session_id)).expect("read"),
        )
        .expect("json");
        assert_eq!(raw["messages"][0]["status"], "interrupted");
    }

    #[tokio::test]
    async fn retains_failed_messages_with_their_status_and_error() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "fail me", &[])
            .await
            .expect("append");
        let assistant = harness
            .store
            .begin_assistant_message(&session_id)
            .await
            .expect("assistant");
        harness
            .store
            .append_delta(&session_id, &assistant.id, "partial")
            .await;
        harness
            .store
            .fail_request(
                &session_id,
                Some(&assistant.id),
                ErrorCode::Server,
                "the server failed",
            )
            .await
            .expect("fail");

        let reopened = reopen(&harness.directory).await;
        let snapshot = reopened.get_active_snapshot().await.expect("snapshot");

        let user = snapshot
            .messages
            .iter()
            .find(|message| message.role == MessageRole::User)
            .expect("user");
        let assistant = snapshot
            .messages
            .iter()
            .find(|message| message.role == MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(user.status, MessageStatus::Failed);
        assert_eq!(
            user.error.as_ref().map(|error| error.message.as_str()),
            Some("the server failed")
        );
        assert_eq!(assistant.status, MessageStatus::Failed);
        assert_eq!(assistant.content, "partial");
    }

    #[tokio::test]
    async fn persists_and_restores_assistant_metadata() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "hi", &[])
            .await
            .expect("append");
        let assistant = harness
            .store
            .begin_assistant_message(&session_id)
            .await
            .expect("assistant");
        harness
            .store
            .append_delta(&session_id, &assistant.id, "Hello")
            .await;

        let metadata: ResponseMetadata = serde_json::from_value(serde_json::json!({
            "schema": 1,
            "generated_at": "2026-11-21T12:00:00.000Z",
            "latency_ms": 812,
            "model": "gpt-5.1"
        }))
        .expect("metadata");
        harness
            .store
            .complete_assistant(&session_id, &assistant.id, Some(metadata.clone()))
            .await
            .expect("complete");

        let reopened = reopen(&harness.directory).await;
        let snapshot = reopened.get_active_snapshot().await.expect("snapshot");
        let restored = snapshot
            .messages
            .iter()
            .find(|message| message.role == MessageRole::Assistant)
            .expect("assistant");

        assert_eq!(restored.status, MessageStatus::Complete);
        assert_eq!(restored.content, "Hello");
        assert_eq!(restored.metadata, Some(metadata));
    }

    #[tokio::test]
    async fn records_the_content_offset_of_unbound_ui_calls() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "ask", &[])
            .await
            .expect("append");
        let assistant = harness
            .store
            .begin_assistant_message(&session_id)
            .await
            .expect("assistant");
        harness
            .store
            .append_delta(&session_id, &assistant.id, "Привет\n")
            .await;

        let offset = harness
            .store
            .append_tool_call(
                &session_id,
                &assistant.id,
                ToolCall {
                    id: Some("call-ui".to_owned()),
                    name: "prompt_user".to_owned(),
                    arguments: serde_json::json!({ "question": "Continue?" }),
                    truncated: false,
                    line_index: -1,
                    mode: Some(crate::protocol::UiToolMode::PromptUser),
                    ..Default::default()
                },
            )
            .await;

        assert_eq!(offset, Some("Привет\n".encode_utf16().count()));
        let snapshot = harness.store.get_active_snapshot().await.expect("snapshot");
        let call = snapshot
            .messages
            .iter()
            .find(|message| message.role == MessageRole::Assistant)
            .and_then(|message| message.tool_calls.as_ref()?.first())
            .expect("tool call");
        assert_eq!(call.content_offset, Some("Привет\n".encode_utf16().count()));
    }

    #[tokio::test]
    async fn appends_and_restores_tool_calls_in_order() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "use a tool", &[])
            .await
            .expect("append");
        let assistant = harness
            .store
            .begin_assistant_message(&session_id)
            .await
            .expect("assistant");
        harness
            .store
            .append_delta(&session_id, &assistant.id, "line one\nline two")
            .await;
        harness
            .store
            .append_tool_call(
                &session_id,
                &assistant.id,
                ToolCall {
                    id: Some("call-1".to_owned()),
                    name: "search".to_owned(),
                    arguments: serde_json::json!({ "query": "docs" }),
                    truncated: false,
                    line_index: 0,
                    ..Default::default()
                },
            )
            .await;
        harness
            .store
            .append_tool_call(
                &session_id,
                &assistant.id,
                ToolCall {
                    id: None,
                    name: "read".to_owned(),
                    arguments: serde_json::json!({ "path": "README.md" }),
                    truncated: true,
                    line_index: 1,
                    ..Default::default()
                },
            )
            .await;
        harness
            .store
            .complete_assistant(&session_id, &assistant.id, None)
            .await
            .expect("complete");

        let reopened = reopen(&harness.directory).await;
        let snapshot = reopened.get_active_snapshot().await.expect("snapshot");
        let restored = snapshot
            .messages
            .iter()
            .find(|message| message.id == assistant.id)
            .expect("assistant");
        let calls = restored.tool_calls.as_ref().expect("tool calls");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id.as_deref(), Some("call-1"));
        assert_eq!(calls[0].name, "search");
        assert_eq!(calls[0].arguments["query"], "docs");
        assert_eq!(calls[0].line_index, 0);
        assert_eq!(calls[1].id, None);
        assert_eq!(calls[1].name, "read");
        assert!(calls[1].truncated);
        assert_eq!(calls[1].line_index, 1);
    }

    #[tokio::test]
    async fn retains_tool_calls_on_interrupted_messages() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "stop me", &[])
            .await
            .expect("append");
        let assistant = harness
            .store
            .begin_assistant_message(&session_id)
            .await
            .expect("assistant");
        harness
            .store
            .append_delta(&session_id, &assistant.id, "partial answer")
            .await;
        harness
            .store
            .append_tool_call(
                &session_id,
                &assistant.id,
                ToolCall {
                    id: Some("call-1".to_owned()),
                    name: "search".to_owned(),
                    arguments: serde_json::json!({ "query": "docs" }),
                    truncated: false,
                    line_index: 0,
                    ..Default::default()
                },
            )
            .await;
        harness
            .store
            .interrupt_assistant(&session_id, Some(&assistant.id))
            .await
            .expect("interrupt");

        let reopened = reopen(&harness.directory).await;
        let snapshot = reopened.get_active_snapshot().await.expect("snapshot");
        let restored = snapshot
            .messages
            .iter()
            .find(|message| message.id == assistant.id)
            .expect("assistant");
        assert_eq!(restored.status, MessageStatus::Interrupted);
        assert_eq!(restored.content, "partial answer");
        let calls = restored.tool_calls.as_ref().expect("tool calls");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "search");
        assert_eq!(calls[0].line_index, 0);
    }

    #[tokio::test]
    async fn retains_tool_calls_on_failed_messages() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "fail me", &[])
            .await
            .expect("append");
        let assistant = harness
            .store
            .begin_assistant_message(&session_id)
            .await
            .expect("assistant");
        harness
            .store
            .append_delta(&session_id, &assistant.id, "partial answer")
            .await;
        harness
            .store
            .append_tool_call(
                &session_id,
                &assistant.id,
                ToolCall {
                    id: None,
                    name: "search".to_owned(),
                    arguments: serde_json::json!({ "query": "docs" }),
                    truncated: false,
                    line_index: 0,
                    ..Default::default()
                },
            )
            .await;
        harness
            .store
            .fail_request(
                &session_id,
                Some(&assistant.id),
                ErrorCode::Server,
                "the server failed",
            )
            .await
            .expect("fail");

        let reopened = reopen(&harness.directory).await;
        let snapshot = reopened.get_active_snapshot().await.expect("snapshot");
        let restored = snapshot
            .messages
            .iter()
            .find(|message| message.id == assistant.id)
            .expect("assistant");
        assert_eq!(restored.status, MessageStatus::Failed);
        assert_eq!(restored.content, "partial answer");
        let calls = restored.tool_calls.as_ref().expect("tool calls");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "search");
        assert_eq!(calls[0].line_index, 0);
    }

    #[tokio::test]
    async fn interrupts_only_the_assistant_message_when_an_id_is_present() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "stop me", &[])
            .await
            .expect("append");
        let assistant = harness
            .store
            .begin_assistant_message(&session_id)
            .await
            .expect("assistant");
        harness
            .store
            .append_delta(&session_id, &assistant.id, "partial answer")
            .await;

        harness
            .store
            .interrupt_assistant(&session_id, Some(&assistant.id))
            .await
            .expect("interrupt");

        let snapshot = harness
            .store
            .get_snapshot(&session_id)
            .await
            .expect("snapshot");
        let user = snapshot
            .messages
            .iter()
            .find(|message| message.role == MessageRole::User)
            .expect("user");
        let assistant = snapshot
            .messages
            .iter()
            .find(|message| message.role == MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(user.status, MessageStatus::Complete);
        assert_eq!(assistant.status, MessageStatus::Interrupted);
        assert_eq!(assistant.content, "partial answer");
    }

    #[tokio::test]
    async fn flushes_without_adding_a_message_when_no_assistant_id_is_given() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "stop me", &[])
            .await
            .expect("append");

        harness
            .store
            .interrupt_assistant(&session_id, None)
            .await
            .expect("interrupt");

        let snapshot = harness
            .store
            .get_snapshot(&session_id)
            .await
            .expect("snapshot");
        assert_eq!(snapshot.messages.len(), 1);
        assert_eq!(snapshot.messages[0].status, MessageStatus::Complete);
    }

    #[tokio::test]
    async fn flushes_streamed_deltas_to_disk() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        let assistant = harness
            .store
            .begin_assistant_message(&session_id)
            .await
            .expect("assistant");
        harness
            .store
            .append_delta(&session_id, &assistant.id, "streamed content")
            .await;

        harness.store.flush(&session_id).await.expect("flush");

        let history = HistoryStore::new(harness.directory.join("history"));
        let loaded = history.load_session(&session_id);
        assert_eq!(loaded.messages[0].content, "streamed content");
    }

    #[tokio::test]
    async fn rejects_an_unknown_session() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");

        let error = harness
            .store
            .append_user_message("missing", "hello", &[])
            .await
            .expect_err("missing session");
        assert_eq!(error.code, ErrorCode::NotFound);
    }

    #[test]
    fn normalizes_user_titles_and_enforces_the_limit() {
        assert_eq!(
            normalize_title("  Rename me  ").expect("trimmed title"),
            "Rename me"
        );
        assert_eq!(
            normalize_title(&"x".repeat(TITLE_LIMIT))
                .expect("exactly at the limit")
                .chars()
                .count(),
            TITLE_LIMIT
        );

        for invalid in ["", "   ", "x".repeat(TITLE_LIMIT + 1).as_str()] {
            let error = normalize_title(invalid).expect_err("invalid title");
            assert_eq!(error.code, ErrorCode::Configuration);
        }
    }

    #[tokio::test]
    async fn renames_without_reordering_or_touching_timestamps() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let first = harness.store.get_active_session_id().await.expect("active");
        let second = harness.store.create().await.expect("create");
        let before = harness.store.list().await;
        let first_before = before
            .iter()
            .find(|session| session.id == first)
            .expect("first")
            .clone();

        let renamed = harness
            .store
            .rename(&first, "  Manual title  ")
            .await
            .expect("rename");

        assert_eq!(renamed.title, "Manual title");
        assert!(renamed.custom_title);
        assert_eq!(renamed.updated_at, first_before.updated_at);
        let after = harness.store.list().await;
        assert_eq!(
            after
                .iter()
                .map(|session| session.id.as_str())
                .collect::<Vec<_>>(),
            before
                .iter()
                .map(|session| session.id.as_str())
                .collect::<Vec<_>>()
        );
        assert_eq!(after[0].id, second.id);

        let reopened = reopen(&harness.directory).await;
        let restored = reopened
            .list()
            .await
            .into_iter()
            .find(|session| session.id == first)
            .expect("renamed session");
        assert_eq!(restored.title, "Manual title");
        assert!(restored.custom_title);

        let error = reopened
            .rename("missing", "Nope")
            .await
            .expect_err("unknown session");
        assert_eq!(error.code, ErrorCode::NotFound);
    }

    #[tokio::test]
    async fn keeps_a_custom_title_when_the_first_message_arrives() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .rename(&session_id, "Manual title")
            .await
            .expect("rename");
        harness
            .store
            .append_user_message(&session_id, "this must not become the title", &[])
            .await
            .expect("append");

        assert_eq!(harness.store.list().await[0].title, "Manual title");

        let reopened = reopen(&harness.directory).await;
        let snapshot = reopened.get_snapshot(&session_id).await.expect("snapshot");
        assert_eq!(snapshot.session.title, "Manual title");
        assert!(snapshot.session.custom_title);
    }

    #[tokio::test]
    async fn restores_the_previous_title_when_the_index_write_fails() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .rename(&session_id, "Custom title")
            .await
            .expect("rename");

        let history_dir = harness.directory.join("history");
        let aside = harness.directory.join("history-aside");
        fs::rename(&history_dir, &aside).expect("move history");
        fs::write(&history_dir, b"not a directory").expect("block the directory");

        harness
            .store
            .rename(&session_id, "Attempted title")
            .await
            .expect_err("index write fails");

        let listed = harness.store.list().await;
        assert_eq!(listed[0].title, "Custom title");
        assert!(listed[0].custom_title);
        assert!(harness.store.inner.lock().await.index_dirty);

        fs::remove_file(&history_dir).expect("remove blocker");
        fs::rename(&aside, &history_dir).expect("restore history");
        harness.store.flush(&session_id).await.expect("retry flush");

        let reopened = reopen(&harness.directory).await;
        assert_eq!(reopened.list().await[0].title, "Custom title");
    }

    #[tokio::test]
    async fn a_tombstoned_session_skips_a_prepared_write() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "keep me", &[])
            .await
            .expect("append");

        let store = Arc::clone(&harness.store.inner);
        let mut inner = store.lock().await;
        inner.deleting.insert(session_id.clone());
        inner.dirty.insert(session_id.clone());
        let prepared = prepare_session_write(&mut inner, &store, &session_id)
            .expect("prepare")
            .is_none();
        assert!(prepared, "a tombstoned session produces no write");
        assert!(!inner.dirty.contains(&session_id));
    }

    #[tokio::test]
    async fn a_queued_write_does_not_recreate_a_deleted_transcript() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "delete me", &[])
            .await
            .expect("append");

        let store = Arc::clone(&harness.store.inner);
        let prepared = {
            let mut inner = store.lock().await;
            prepare_session_write(&mut inner, &store, &session_id)
                .expect("prepare")
                .expect("write")
        };

        harness
            .store
            .delete(&session_id)
            .await
            .expect("delete session");
        prepared.execute().await.expect("stale write is skipped");

        let history = HistoryStore::new(harness.directory.join("history"));
        assert!(!history.session_path(&session_id).exists());
    }

    #[tokio::test]
    async fn deletes_an_inactive_session_and_returns_the_sorted_remainder() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let first = harness.store.get_active_session_id().await.expect("active");
        let second = harness.store.create().await.expect("create");
        let third = harness.store.create().await.expect("create");

        let result = harness
            .store
            .delete(&second.id)
            .await
            .expect("delete inactive");

        assert_eq!(
            result
                .sessions
                .iter()
                .map(|session| session.id.clone())
                .collect::<Vec<_>>(),
            vec![third.id.clone(), first.clone()]
        );
        assert_eq!(
            result.active_session.session.id, third.id,
            "an inactive deletion leaves the active session alone"
        );
        assert!(!harness.store.has_session(&second.id).await);
        assert!(!HistoryStore::new(harness.directory.join("history"))
            .session_path(&second.id)
            .exists());

        let reopened = reopen(&harness.directory).await;
        assert_eq!(reopened.list().await.len(), 2);
        assert!(!reopened.has_session(&second.id).await);
    }

    #[tokio::test]
    async fn deleting_a_session_removes_its_attachment_sidecar_and_bytes() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        let history = HistoryStore::new(harness.directory.join("history"));
        history
            .write_attachment(&session_id, "attachment-1", b"png!")
            .expect("write attachment");
        fs::write(
            history.attachment_sidecar_path(&session_id),
            r#"{"version":1,"messages":{}}"#,
        )
        .expect("write sidecar");

        harness
            .store
            .delete(&session_id)
            .await
            .expect("delete session");

        assert!(!history.session_path(&session_id).exists());
        assert!(!history.attachment_sidecar_path(&session_id).exists());
        assert!(!harness
            .directory
            .join("history/attachments")
            .join(&session_id)
            .exists());
    }

    #[tokio::test]
    async fn deleting_the_active_session_selects_the_most_recently_updated_one() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let first = harness.store.get_active_session_id().await.expect("active");
        harness.store.create().await.expect("second");
        let third = harness.store.create().await.expect("third");
        harness
            .store
            .append_user_message(&first, "most recent activity", &[])
            .await
            .expect("append");
        {
            // Force the newly active transcript to be loaded from disk.
            let mut inner = harness.store.inner.lock().await;
            inner.messages.remove(&first);
            inner.usage.retain(|id| id != &first);
        }

        let result = harness
            .store
            .delete(&third.id)
            .await
            .expect("delete active");

        assert_eq!(result.active_session.session.id, first);
        assert_eq!(result.active_session.messages.len(), 1);
        assert_eq!(
            result.active_session.messages[0].content,
            "most recent activity"
        );
        assert_eq!(result.sessions[0].id, first);
    }

    #[tokio::test]
    async fn deleting_the_only_session_creates_an_empty_active_fallback() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "gone", &[])
            .await
            .expect("append");

        let result = harness
            .store
            .delete(&session_id)
            .await
            .expect("delete only");

        assert_eq!(result.sessions.len(), 1);
        assert_ne!(result.sessions[0].id, session_id);
        assert_eq!(result.sessions[0].title, FALLBACK_TITLE);
        assert_eq!(result.active_session.session.id, result.sessions[0].id);
        assert!(result.active_session.messages.is_empty());
        assert!(!HistoryStore::new(harness.directory.join("history"))
            .session_path(&session_id)
            .exists());

        let reopened = reopen(&harness.directory).await;
        assert_eq!(reopened.list().await.len(), 1);
        assert!(reopened.get_warnings().await.is_empty());
        assert!(reopened
            .get_active_snapshot()
            .await
            .expect("snapshot")
            .messages
            .is_empty());
    }

    #[tokio::test]
    async fn restores_the_index_when_a_delete_write_fails() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let first = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&first, "keep this transcript", &[])
            .await
            .expect("append");
        harness.store.create().await.expect("second");

        let history_dir = harness.directory.join("history");
        let aside = harness.directory.join("history-aside");
        fs::rename(&history_dir, &aside).expect("move history");
        fs::write(&history_dir, b"not a directory").expect("block the directory");

        harness
            .store
            .delete(&first)
            .await
            .expect_err("index write fails");

        assert!(harness.store.has_session(&first).await);
        assert_eq!(harness.store.list().await.len(), 2);
        let snapshot = harness
            .store
            .get_snapshot(&first)
            .await
            .expect("restored snapshot");
        assert_eq!(snapshot.messages[0].content, "keep this transcript");

        fs::remove_file(&history_dir).expect("remove blocker");
        fs::rename(&aside, &history_dir).expect("restore history");

        let reopened = reopen(&harness.directory).await;
        assert!(reopened.has_session(&first).await);
        assert_eq!(
            reopened
                .get_snapshot(&first)
                .await
                .expect("persisted snapshot")
                .messages[0]
                .content,
            "keep this transcript"
        );

        harness.store.delete(&first).await.expect("retry delete");
        assert!(!harness.store.has_session(&first).await);
        assert!(!HistoryStore::new(&history_dir)
            .session_path(&first)
            .exists());
    }

    #[test]
    fn normalizes_and_truncates_titles() {
        assert_eq!(derive_title("  hello   world  "), "hello world");
        assert_eq!(derive_title("   "), FALLBACK_TITLE);
        let title = derive_title(&"x".repeat(120));
        assert_eq!(title.chars().count(), TITLE_LIMIT);
        assert!(title.ends_with('…'));
    }

    #[tokio::test]
    async fn exit_flush_persists_a_streaming_message_that_reopens_as_interrupted() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "quit mid-stream", &[])
            .await
            .expect("append");
        let assistant = harness
            .store
            .begin_assistant_message(&session_id)
            .await
            .expect("assistant");
        harness
            .store
            .append_delta(&session_id, &assistant.id, "partial before quit")
            .await;

        harness.store.flush_all().await.expect("flush all");

        let history = HistoryStore::new(harness.directory.join("history"));
        let persisted = history.load_session(&session_id);
        assert_eq!(persisted.messages[1].status, MessageStatus::Streaming);
        assert_eq!(persisted.messages[1].content, "partial before quit");

        let reopened = reopen(&harness.directory).await;
        let snapshot = reopened.get_snapshot(&session_id).await.expect("snapshot");
        assert_eq!(snapshot.messages[1].status, MessageStatus::Interrupted);
        assert_eq!(snapshot.messages[1].content, "partial before quit");
    }
    #[tokio::test]
    async fn bounds_the_message_cache_and_reloads_evicted_sessions_from_disk() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");

        let mut ids = Vec::new();
        for index in 0..(MAX_CACHED_SESSIONS + 3) {
            let session = harness.store.create().await.expect("create");
            harness
                .store
                .append_user_message(&session.id, &format!("message {index}"), &[])
                .await
                .expect("append");
            harness.store.flush(&session.id).await.expect("flush");
            ids.push(session.id);
        }

        let cached = harness.store.inner.lock().await.messages.len();
        assert!(
            cached <= MAX_CACHED_SESSIONS + 1,
            "cache must stay bounded, saw {cached}"
        );

        for (index, id) in ids.iter().enumerate() {
            let snapshot = harness.store.get_snapshot(id).await.expect("snapshot");
            assert_eq!(snapshot.messages.len(), 1);
            assert_eq!(snapshot.messages[0].content, format!("message {index}"));
        }
    }

    #[tokio::test]
    async fn keeps_at_most_twenty_warnings() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        {
            let mut inner = harness.store.inner.lock().await;
            for index in 0..(MAX_WARNINGS + 7) {
                push_warning(&mut inner, format!("warning {index}"));
            }
        }

        let warnings = harness.store.get_warnings().await;
        assert_eq!(warnings.len(), MAX_WARNINGS);
        assert_eq!(warnings[0], format!("warning {}", 7));
        assert_eq!(
            warnings[MAX_WARNINGS - 1],
            format!("warning {}", MAX_WARNINGS + 6)
        );
    }

    #[tokio::test]
    async fn one_debounce_task_per_session_writes_once_per_window() {
        let harness = harness(40);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "hi", &[])
            .await
            .expect("append");
        harness.store.flush(&session_id).await.expect("flush");

        {
            let inner = harness.store.inner.lock().await;
            assert_eq!(inner.timers.len(), 0);
        }

        let assistant = harness
            .store
            .begin_assistant_message(&session_id)
            .await
            .expect("assistant");
        for _ in 0..25 {
            harness
                .store
                .append_delta(&session_id, &assistant.id, "x")
                .await;
        }
        {
            let inner = harness.store.inner.lock().await;
            assert_eq!(
                inner.timers.len(),
                1,
                "rapid deltas share a single debounce task"
            );
        }

        harness.store.flush(&session_id).await.expect("flush");
        {
            let inner = harness.store.inner.lock().await;
            assert_eq!(inner.timers.len(), 0);
        }

        let stored = HistoryStore::new(harness.directory.join("history")).load_session(&session_id);
        let stored_assistant = stored
            .messages
            .iter()
            .find(|message| message.role == MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(stored_assistant.content, "x".repeat(25));
    }

    #[tokio::test]
    async fn writes_compact_json_that_round_trips() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "compact please", &[])
            .await
            .expect("append");
        harness.store.flush(&session_id).await.expect("flush");

        let path = HistoryStore::new(harness.directory.join("history")).session_path(&session_id);
        let raw = fs::read_to_string(&path).expect("read");
        assert!(
            !raw.contains("\n  "),
            "compact JSON must not be pretty printed"
        );
        assert_eq!(raw.lines().count(), 1, "the document is one compact line");

        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("json");
        assert_eq!(parsed["messages"][0]["content"], "compact please");

        let loaded = HistoryStore::new(harness.directory.join("history")).load_session(&session_id);
        assert_eq!(loaded.messages[0].content, "compact please");
    }

    #[tokio::test]
    async fn compact_output_is_smaller_than_pretty_output() {
        let message = StoredMessage {
            id: "message-1".to_owned(),
            role: MessageRole::Assistant,
            content: "hello".to_owned(),
            created_at: "2026-01-01T00:00:00.000Z".to_owned(),
            status: MessageStatus::Complete,
            tool_calls: None,
            error: None,
            metadata: None,
            attachments: None,
            files: None,
        };
        let compact = HistoryStore::session_document("session-1", std::slice::from_ref(&message))
            .expect("compact");
        let pretty = serde_json::to_string_pretty(&serde_json::json!({
            "version": 1,
            "sessionId": "session-1",
            "messages": [message],
        }))
        .expect("pretty");

        assert!(compact.len() < pretty.len());
    }

    #[tokio::test]
    async fn a_dirty_session_survives_a_failed_write_and_is_retried() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");

        // Replace the history directory with a regular file so writes fail.
        let history_dir = harness.directory.join("history");
        let aside = harness.directory.join("history-aside");
        fs::rename(&history_dir, &aside).expect("move history");
        fs::write(&history_dir, b"not a directory").expect("block the directory");

        let result = harness
            .store
            .append_user_message(&session_id, "keep me", &[])
            .await;
        assert!(result.is_err(), "the write must report the failure");

        let dirty = harness.store.inner.lock().await.dirty.contains(&session_id);
        assert!(dirty, "a failed write keeps the session dirty for a retry");

        // Restore the directory and retry.
        fs::remove_file(&history_dir).expect("remove blocker");
        fs::rename(&aside, &history_dir).expect("restore history");

        harness.store.flush(&session_id).await.expect("retry flush");
        let persisted = HistoryStore::new(&history_dir).load_session(&session_id);
        assert_eq!(persisted.messages[0].content, "keep me");
    }

    #[tokio::test]
    async fn flush_all_continues_through_a_failing_session() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let first = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&first, "first", &[])
            .await
            .expect("append");

        let blocked_session = harness.store.create().await.expect("create");
        {
            let mut inner = harness.store.inner.lock().await;
            inner
                .messages
                .insert(blocked_session.id.clone(), Vec::new());
            inner.dirty.insert(blocked_session.id.clone());
        }

        // Block only one session path by making its target a directory.
        let store = HistoryStore::new(harness.directory.join("history"));
        let blocked_path = store.session_path(&blocked_session.id);
        let _ = fs::remove_file(&blocked_path);
        fs::create_dir_all(&blocked_path).expect("block");

        let error = harness
            .store
            .flush_all()
            .await
            .expect_err("one write fails");
        assert!(error.message.contains("could not be saved"));

        let persisted = store.load_session(&first);
        assert_eq!(
            persisted.messages[0].content, "first",
            "other sessions are still written"
        );
    }

    #[tokio::test]
    async fn a_large_prompt_derives_a_title_quickly_and_correctly() {
        let large = "word ".repeat(40_000);
        let title = derive_title(&large);

        assert_eq!(title.chars().count(), TITLE_LIMIT);
        assert!(title.ends_with('…'));
        assert!(title.starts_with("word word"));
    }

    #[tokio::test]
    async fn appends_messages_while_a_snapshot_is_being_serialized() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&session_id, "start", &[])
            .await
            .expect("append");

        let assistant = harness
            .store
            .begin_assistant_message(&session_id)
            .await
            .expect("assistant");

        // Concurrent appends and snapshots must not interleave a torn document.
        let store = harness.store.clone();
        let id = assistant.id.clone();
        let session = session_id.clone();
        let writer = tokio::spawn(async move {
            for _ in 0..50 {
                store.append_delta(&session, &id, "x").await;
            }
        });
        for _ in 0..20 {
            let snapshot = harness
                .store
                .get_snapshot(&session_id)
                .await
                .expect("snapshot");
            assert_eq!(snapshot.messages.len(), 2);
        }
        writer.await.expect("writer");

        harness.store.flush(&session_id).await.expect("flush");
        let persisted =
            HistoryStore::new(harness.directory.join("history")).load_session(&session_id);
        let persisted_assistant = persisted
            .messages
            .iter()
            .find(|message| message.role == MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(persisted_assistant.content, "x".repeat(50));
    }

    #[tokio::test]
    async fn a_transcript_flush_does_not_revert_a_rename() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let first = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&first, "keep this transcript", &[])
            .await
            .expect("append");
        let second = harness.store.create().await.expect("second").id;

        let prepared = {
            let store = Arc::clone(&harness.store.inner);
            let mut inner = store.lock().await;
            inner.dirty.insert(first.clone());
            prepare_session_write(&mut inner, &store, &first)
                .expect("prepare")
                .expect("write")
        };

        harness
            .store
            .rename(&second, "Renamed")
            .await
            .expect("rename");
        prepared.execute().await.expect("flush transcript");

        let index = HistoryStore::new(harness.directory.join("history")).load_index();
        let renamed = index
            .index
            .sessions
            .iter()
            .find(|session| session.id == second)
            .expect("renamed session");
        assert_eq!(renamed.title, "Renamed");
    }

    #[tokio::test]
    async fn a_transcript_flush_does_not_resurrect_a_deleted_session() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let first = harness.store.get_active_session_id().await.expect("active");
        harness
            .store
            .append_user_message(&first, "keep this transcript", &[])
            .await
            .expect("append");
        let second = harness.store.create().await.expect("second").id;

        let prepared = {
            let store = Arc::clone(&harness.store.inner);
            let mut inner = store.lock().await;
            inner.dirty.insert(first.clone());
            prepare_session_write(&mut inner, &store, &first)
                .expect("prepare")
                .expect("write")
        };

        harness.store.delete(&second).await.expect("delete");
        prepared.execute().await.expect("flush transcript");

        let index = HistoryStore::new(harness.directory.join("history")).load_index();
        assert!(index
            .index
            .sessions
            .iter()
            .all(|session| session.id != second));
    }

    #[tokio::test]
    async fn bounds_concurrent_attachment_reads_to_two() {
        let harness = harness(5);
        let first = harness
            .store
            .attachment_reads
            .acquire()
            .await
            .expect("first permit");
        let second = harness
            .store
            .attachment_reads
            .acquire()
            .await
            .expect("second permit");
        assert!(harness.store.attachment_reads.try_acquire().is_err());

        drop(first);
        assert!(harness.store.attachment_reads.try_acquire().is_ok());
        drop(second);
    }

    #[tokio::test]
    async fn keeps_attachment_ids_distinct_across_messages() {
        let harness = harness(5);
        harness.store.initialize().await.expect("initialize");
        let session_id = harness.store.get_active_session_id().await.expect("active");

        let first = AttachmentPayload {
            id: "image-1".to_owned(),
            kind: AttachmentKind::Image,
            name: "first.png".to_owned(),
            mime: "image/png".to_owned(),
            size: 4,
            data: "AQIDBA==".to_owned(),
        };
        let second = AttachmentPayload {
            id: "image-2".to_owned(),
            kind: AttachmentKind::Image,
            name: "second.png".to_owned(),
            mime: "image/png".to_owned(),
            size: 4,
            data: "BQYHCA==".to_owned(),
        };

        harness
            .store
            .append_user_message(&session_id, "first", &[first])
            .await
            .expect("first");
        harness
            .store
            .append_user_message(&session_id, "second", &[second])
            .await
            .expect("second");

        let first_bytes = harness
            .store
            .read_attachment(&session_id, "image-1")
            .await
            .expect("first bytes");
        let second_bytes = harness
            .store
            .read_attachment(&session_id, "image-2")
            .await
            .expect("second bytes");
        assert_eq!(first_bytes, vec![1, 2, 3, 4]);
        assert_eq!(second_bytes, vec![5, 6, 7, 8]);

        let reopened = reopen(&harness.directory).await;
        let snapshot = reopened.get_snapshot(&session_id).await.expect("snapshot");
        let ids: Vec<String> = snapshot
            .messages
            .iter()
            .flat_map(|message| message.attachments.clone().unwrap_or_default())
            .map(|attachment| attachment.id)
            .collect();
        assert_eq!(ids, vec!["image-1", "image-2"]);
    }

    #[tokio::test]
    async fn an_unreadable_index_blocks_history_writes_and_is_preserved() {
        let harness = harness(5);
        let history_dir = harness.directory.join("history");
        fs::create_dir_all(&history_dir).expect("history dir");
        fs::create_dir(history_dir.join("index.json")).expect("unreadable index");

        harness.store.initialize().await.expect("initialize");

        assert!(harness.store.list().await.is_empty());
        assert!(harness
            .store
            .get_warnings()
            .await
            .iter()
            .any(|warning| warning.contains("could not be loaded")));
        assert_eq!(
            harness.store.create().await.expect_err("read-only").code,
            ErrorCode::Configuration
        );
        assert!(history_dir.join("index.json").is_dir());
        assert!(!history_dir.join("index.json.corrupt-0").exists());
    }

    #[tokio::test]
    async fn an_unreadable_transcript_is_preserved_until_it_becomes_readable() {
        let harness = harness(5);
        let history_dir = harness.directory.join("history");
        let summary = SessionSummary {
            id: "session-1".to_owned(),
            title: "Chat".to_owned(),
            created_at: "2026-01-01T00:00:00.000Z".to_owned(),
            updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
            custom_title: false,
        };
        HistoryStore::new(&history_dir)
            .save_index(&HistoryIndex {
                active_session_id: Some(summary.id.clone()),
                sessions: vec![summary],
            })
            .expect("index");
        fs::create_dir(history_dir.join("session-1.json")).expect("unreadable transcript");

        harness.store.initialize().await.expect("initialize");

        assert_eq!(harness.store.get_warnings().await.len(), 1);
        let snapshot = harness
            .store
            .get_snapshot("session-1")
            .await
            .expect("snapshot");
        assert!(snapshot.messages.is_empty());
        assert_eq!(
            harness.store.get_warnings().await.len(),
            1,
            "the warning is produced once per file"
        );
        assert_eq!(
            harness
                .store
                .append_user_message("session-1", "lost", &[])
                .await
                .expect_err("read-only")
                .code,
            ErrorCode::Configuration
        );
        assert!(history_dir.join("session-1.json").is_dir());

        fs::remove_dir(history_dir.join("session-1.json")).expect("unblock");
        fs::write(
            history_dir.join("session-1.json"),
            r#"{"version":1,"sessionId":"session-1","messages":[]}"#,
        )
        .expect("seed transcript");

        harness
            .store
            .get_snapshot("session-1")
            .await
            .expect("recovered snapshot");
        harness
            .store
            .append_user_message("session-1", "kept", &[])
            .await
            .expect("append after recovery");
        let persisted = HistoryStore::new(&history_dir).load_session("session-1");
        assert!(persisted
            .messages
            .iter()
            .any(|message| message.content == "kept"));
    }

    #[tokio::test]
    async fn an_unreadable_sidecar_blocks_saving_that_session_only() {
        let harness = harness(5);
        let history_dir = harness.directory.join("history");
        HistoryStore::new(&history_dir)
            .save_index(&HistoryIndex {
                active_session_id: Some("session-1".to_owned()),
                sessions: vec![SessionSummary {
                    id: "session-1".to_owned(),
                    title: "Chat".to_owned(),
                    created_at: "2026-01-01T00:00:00.000Z".to_owned(),
                    updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
                    custom_title: false,
                }],
            })
            .expect("index");
        fs::write(
            history_dir.join("session-1.json"),
            r#"{"version":1,"sessionId":"session-1","messages":[]}"#,
        )
        .expect("transcript");
        fs::create_dir(history_dir.join("session-1.attachments.json")).expect("unreadable sidecar");

        harness.store.initialize().await.expect("initialize");

        let snapshot = harness
            .store
            .get_snapshot("session-1")
            .await
            .expect("snapshot");
        assert!(snapshot.messages.is_empty());
        assert_eq!(
            harness
                .store
                .append_user_message("session-1", "blocked", &[])
                .await
                .expect_err("read-only")
                .code,
            ErrorCode::Configuration
        );
        assert!(history_dir.join("session-1.attachments.json").is_dir());
    }
}
