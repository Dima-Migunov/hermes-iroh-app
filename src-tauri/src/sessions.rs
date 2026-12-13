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
    timers: HashMap<String, SaveTimer>,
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
    #[cfg(test)]
    save_timer_spawns: usize,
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
    if let Some(timer) = inner.timers.remove(session_id) {
        timer.handle.abort();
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
                #[cfg(test)]
                save_timer_spawns: 0,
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

    /// Test instrumentation: debounce tasks spawned for this store.
    #[cfg(test)]
    pub(crate) async fn save_timer_spawns(&self) -> usize {
        self.inner.lock().await.save_timer_spawns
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

            if let Some(timer) = inner.timers.remove(session_id) {
                timer.handle.abort();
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

/// One debounce task per session. Arming an already-armed session restarts its deadline
/// instead of spawning and aborting a task per delta.
struct SaveTimer {
    notify: Arc<tokio::sync::Notify>,
    handle: tokio::task::JoinHandle<()>,
}

fn arm_save_timer(inner: &mut Inner, store: &Arc<Mutex<Inner>>, session_id: &str) {
    inner.dirty.insert(session_id.to_owned());
    if let Some(timer) = inner.timers.get(session_id) {
        timer.notify.notify_one();
        return;
    }
    #[cfg(test)]
    {
        inner.save_timer_spawns += 1;
    }

    let store = Arc::clone(store);
    let owned_id = session_id.to_owned();
    let debounce = inner.debounce;
    let notify = Arc::new(tokio::sync::Notify::new());
    let task_notify = Arc::clone(&notify);

    let handle = tokio::spawn(async move {
        // Each notification restarts the window; the timer fires after a quiet debounce.
        while tokio::time::timeout(debounce, task_notify.notified())
            .await
            .is_ok()
        {}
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

    inner
        .timers
        .insert(session_id.to_owned(), SaveTimer { notify, handle });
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
mod tests;
