use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::downloads::{DownloadManager, FileOffer};
use crate::errors::{AppError, ErrorCode};
use crate::events::EventSink;
use crate::iroh::client::{IrohClient, PromptStreamRequest};
use crate::protocol::{
    serialize_prompt, serialize_ui_response, AttachmentPayload, PromptEvent,
    PromptSubmissionResult, ServerFeatures, StoredFileRef, ToolCall, UiResponseFrame,
    UiResponseType, MAX_PROMPT_LINE_BYTES,
};
use crate::sessions::{IdFactory, SessionStore};

pub type PromptTransportRef = Arc<dyn PromptTransport>;

pub trait PromptTransport: Send + Sync {
    fn attachment_supported<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<bool, AppError>> + Send + 'a>>;
    fn negotiate_features<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<ServerFeatures, AppError>> + Send + 'a>>;
    /// A capability probe that stops when the triggering request is cancelled.
    fn negotiate_features_with_cancel<'a>(
        &'a self,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<ServerFeatures, AppError>> + Send + 'a>> {
        let _ = cancel;
        self.negotiate_features()
    }
    fn stream_prompt<'a>(
        &'a self,
        request: PromptStreamRequest,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

impl PromptTransport for IrohClient {
    fn attachment_supported<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<bool, AppError>> + Send + 'a>> {
        Box::pin(IrohClient::attachment_supported(self))
    }

    fn negotiate_features<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<ServerFeatures, AppError>> + Send + 'a>> {
        Box::pin(IrohClient::negotiate_features(self))
    }

    fn negotiate_features_with_cancel<'a>(
        &'a self,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<ServerFeatures, AppError>> + Send + 'a>> {
        Box::pin(IrohClient::negotiate_features_with_cancel(self, cancel))
    }

    fn stream_prompt<'a>(
        &'a self,
        request: PromptStreamRequest,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(IrohClient::stream_prompt(self, request))
    }
}

#[derive(Debug, Clone)]
pub struct PromptSubmission {
    pub session_id: String,
    pub text: String,
    pub attachments: Vec<AttachmentPayload>,
}

#[derive(Default)]
struct RequestState {
    assistant_message_id: Option<String>,
    cancelled: bool,
    terminal_sent: bool,
    pending_ui: HashMap<String, PendingUiCall>,
}

#[derive(Clone, PartialEq)]
struct PendingUiCall {
    tool_call_id: String,
    response_type: UiResponseType,
}

struct TrackedRequest {
    request_id: String,
    session_id: String,
    state: std::sync::Mutex<RequestState>,
    cancellation: CancellationToken,
    deltas: Arc<DeltaAccumulator>,
    control: tokio::sync::mpsc::UnboundedSender<UiResponseFrame>,
}

impl TrackedRequest {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, RequestState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn publish_assistant(&self, message_id: String) -> bool {
        let mut state = self.lock_state();
        state.assistant_message_id = Some(message_id);
        state.cancelled
    }

    fn assistant_id(&self) -> Option<String> {
        self.lock_state().assistant_message_id.clone()
    }

    fn is_cancelled(&self) -> bool {
        self.lock_state().cancelled
    }

    fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    /// Marks the request cancelled. Returns `false` when a terminal outcome was already
    /// claimed, so cancellation never overrides a completed or failed request.
    fn cancel(&self) -> bool {
        let mut state = self.lock_state();
        if state.terminal_sent {
            return false;
        }
        state.cancelled = true;
        state.terminal_sent = true;
        true
    }

    fn claim_terminal(&self) -> bool {
        let mut state = self.lock_state();
        if state.cancelled || state.terminal_sent {
            return false;
        }
        state.terminal_sent = true;
        state.pending_ui.clear();
        true
    }

    fn add_pending_ui(&self, request_id: String, call: PendingUiCall) {
        self.lock_state().pending_ui.insert(request_id, call);
    }

    fn remove_pending_ui(&self, request_id: &str) {
        self.lock_state().pending_ui.remove(request_id);
    }

    fn take_pending_ui(
        &self,
        request_id: &str,
        tool_call_id: &str,
        response_type: UiResponseType,
    ) -> Option<PendingUiCall> {
        let mut state = self.lock_state();
        let matches = state.pending_ui.get(request_id).is_some_and(|call| {
            call.tool_call_id == tool_call_id && call.response_type == response_type
        });
        if matches {
            state.pending_ui.remove(request_id)
        } else {
            None
        }
    }
}

pub struct PromptCoordinator {
    client: PromptTransportRef,
    sessions: SessionStore,
    events: Arc<dyn EventSink>,
    id_factory: IdFactory,
    active: Arc<Mutex<HashMap<String, Arc<TrackedRequest>>>>,
    run_tasks: Arc<Mutex<HashMap<String, tokio::task::JoinHandle<()>>>>,
    downloads: Option<Arc<DownloadManager>>,
}

impl PromptCoordinator {
    pub fn new(
        client: PromptTransportRef,
        sessions: SessionStore,
        events: Arc<dyn EventSink>,
        id_factory: Option<IdFactory>,
    ) -> Self {
        Self {
            client,
            sessions,
            events,
            id_factory: id_factory.unwrap_or_else(|| Arc::new(|| Uuid::new_v4().to_string())),
            active: Arc::new(Mutex::new(HashMap::new())),
            run_tasks: Arc::new(Mutex::new(HashMap::new())),
            downloads: None,
        }
    }

    /// Enables `file_ref` handling (auto-download) for the serving client.
    pub fn with_downloads(mut self, downloads: Arc<DownloadManager>) -> Self {
        self.downloads = Some(downloads);
        self
    }

    /// True while any session has an in-flight prompt.
    pub async fn is_busy(&self) -> bool {
        !self.active.lock().await.is_empty()
    }

    pub async fn is_session_busy(&self, session_id: &str) -> bool {
        self.active.lock().await.contains_key(session_id)
    }

    pub async fn send_prompt(
        &self,
        input: PromptSubmission,
    ) -> Result<PromptSubmissionResult, AppError> {
        if input.session_id.is_empty() {
            return Err(AppError::configuration(
                "A session must be selected before sending a prompt.",
            ));
        }
        if input.text.trim().is_empty() && input.attachments.is_empty() {
            return Err(AppError::configuration("The prompt is empty."));
        }
        let prompt_line = serialize_prompt(&input.session_id, &input.text, &input.attachments);
        if prompt_line.len() > MAX_PROMPT_LINE_BYTES {
            return Err(AppError::configuration(format!(
                "The prompt exceeds the server's {MAX_PROMPT_LINE_BYTES}-byte line limit. Shorten the message or its attachment metadata and try again."
            )));
        }

        let (control, control_rx) = tokio::sync::mpsc::unbounded_channel();
        let request = {
            let mut active = self.active.lock().await;
            if active.contains_key(&input.session_id) {
                return Err(AppError::new(
                    ErrorCode::Busy,
                    "A response is already in progress for this session.",
                ));
            }

            let request = Arc::new(TrackedRequest {
                request_id: (self.id_factory)(),
                session_id: input.session_id.clone(),
                state: std::sync::Mutex::new(RequestState::default()),
                cancellation: CancellationToken::new(),
                deltas: Arc::new(DeltaAccumulator::default()),
                control,
            });
            active.insert(input.session_id.clone(), Arc::clone(&request));
            request
        };

        // A hello on the current connection opts this node in to `blobs-out` on the
        // server; without it a later `serve_files` call is rejected as incapable.
        let features = match self
            .client
            .negotiate_features_with_cancel(request.cancellation().clone())
            .await
        {
            Ok(features) => Some(features),
            Err(error) => {
                if !input.attachments.is_empty() {
                    release_request(&self.active, &request).await;
                    return Err(error);
                }
                None
            }
        };
        if !input.attachments.is_empty() && !features.is_some_and(|features| features.attachments) {
            release_request(&self.active, &request).await;
            return Err(AppError::new(
                ErrorCode::Server,
                "Update the Hermes Iroh-channel server to a version that supports attachments.",
            ));
        }
        if request.cancellation().is_cancelled() {
            release_request(&self.active, &request).await;
            return Err(AppError::new(
                ErrorCode::ConnectionClosed,
                "The prompt was cancelled before it was sent.",
            ));
        }

        if let Err(error) = self
            .sessions
            .append_user_message(&request.session_id, &input.text, &input.attachments)
            .await
        {
            release_request(&self.active, &request).await;
            return Err(error);
        }
        if request.cancellation().is_cancelled() {
            release_request(&self.active, &request).await;
            return Err(AppError::new(
                ErrorCode::ConnectionClosed,
                "The prompt was cancelled before it was sent.",
            ));
        }

        let result = PromptSubmissionResult {
            request_id: request.request_id.clone(),
        };

        let client = Arc::clone(&self.client);
        let sessions = self.sessions.clone();
        let events = Arc::clone(&self.events);
        let active = Arc::clone(&self.active);
        let run_tasks = Arc::clone(&self.run_tasks);
        let downloads = self.downloads.clone();
        let task_id = request.request_id.clone();

        let task = tokio::spawn(async move {
            run_prompt(
                client,
                sessions,
                events,
                active,
                request,
                input.text,
                input.attachments,
                control_rx,
                downloads,
            )
            .await;
            run_tasks.lock().await.remove(&task_id);
        });
        let mut tasks = self.run_tasks.lock().await;
        tasks.retain(|_, handle| !handle.is_finished());
        tasks.insert(result.request_id.clone(), task);

        Ok(result)
    }

    /// Runs `/model <model> --provider <slug>` through the normal prompt stream
    /// without touching the transcript or prompt events, and returns the
    /// gateway's reply text only when the turn completes successfully.
    pub async fn select_model(
        &self,
        session_id: &str,
        model: &str,
        provider: &str,
    ) -> Result<String, AppError> {
        if session_id.is_empty() {
            return Err(AppError::configuration(
                "A session must be selected before switching models.",
            ));
        }
        if self.is_session_busy(session_id).await {
            return Err(AppError::new(
                ErrorCode::Busy,
                "A response is already in progress for this session.",
            ));
        }

        #[derive(Default)]
        struct ControlReply {
            text: String,
            error: Option<AppError>,
            done: bool,
        }

        let reply = Arc::new(std::sync::Mutex::new(ControlReply::default()));
        let emit_reply = Arc::clone(&reply);
        let request = PromptStreamRequest {
            request_id: (self.id_factory)(),
            session_id: session_id.to_owned(),
            text: format!("/model {model} --provider {provider}"),
            attachments: Vec::new(),
            emit: Arc::new(move |event| {
                let mut reply = emit_reply
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                match event {
                    PromptEvent::Delta { content, .. } => reply.text.push_str(&content),
                    PromptEvent::Done { .. } => reply.done = true,
                    PromptEvent::Error { code, message, .. } => {
                        reply.error = Some(AppError::new(code, message));
                    }
                    _ => {}
                }
            }),
            cancel: CancellationToken::new(),
            control: tokio::sync::mpsc::unbounded_channel().1,
        };
        self.client.stream_prompt(request).await;

        let reply = reply
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(error) = reply.error.clone() {
            return Err(error);
        }
        if !reply.done {
            return Err(AppError::internal(
                "The model switch ended without a terminal response from the server.",
            ));
        }
        Ok(reply.text.clone())
    }

    /// Cancels the request for `session_id`, or every request when no target is given.
    /// Each cancelled session slot is released before its run task finishes winding down.
    pub async fn cancel_prompt(&self, session_id: Option<&str>) -> bool {
        let requests: Vec<Arc<TrackedRequest>> = {
            let mut active = self.active.lock().await;
            match session_id {
                Some(id) => active.remove(id).into_iter().collect(),
                None => active.drain().map(|(_, request)| request).collect(),
            }
        };

        let mut cancelled = false;
        for request in requests {
            cancelled |= self.cancel_request(request, true).await;
        }
        cancelled
    }

    /// Writes one correlated UI response to the stream that owns the pending call.
    /// Returns `false` for a stale, duplicate, or cross-session response.
    pub async fn respond_to_prompt(
        &self,
        request_id: &str,
        tool_call_id: &str,
        response_type: UiResponseType,
        payload: serde_json::Value,
    ) -> Result<bool, AppError> {
        if request_id.is_empty() || tool_call_id.is_empty() {
            return Err(AppError::configuration(
                "The UI response is missing its request or tool call id.",
            ));
        }
        if !payload.is_object() {
            return Err(AppError::configuration(
                "The UI response payload must be a JSON object.",
            ));
        }
        let frame = UiResponseFrame {
            kind: UiResponseFrame::KIND,
            request_id: request_id.to_owned(),
            tool_call_id: tool_call_id.to_owned(),
            response_type,
            payload,
        };
        // Validate the protocol bound before touching request state.
        let _ = serialize_ui_response(&frame)?;

        let request = {
            let active = self.active.lock().await;
            active.values().find_map(|request| {
                request
                    .take_pending_ui(request_id, tool_call_id, response_type)
                    .map(|_| Arc::clone(request))
            })
        };
        let Some(request) = request else {
            return Ok(false);
        };
        let payload = frame.payload.clone();
        if request.is_cancelled() || request.control.send(frame).is_err() {
            return Ok(false);
        }
        if let Some(message_id) = request.assistant_id() {
            self.sessions
                .set_tool_result(&request.session_id, &message_id, tool_call_id, payload)
                .await;
        }
        Ok(true)
    }

    async fn cancel_request(&self, request: Arc<TrackedRequest>, cancel_downloads: bool) -> bool {
        let won = request.cancel();
        if !won {
            return false;
        }
        request.lock_state().pending_ui.clear();
        request.cancellation().cancel();
        if cancel_downloads {
            if let Some(downloads) = self.downloads.as_ref() {
                downloads.cancel_by_request(&request.request_id);
            }
        }
        self.events.prompt_event(PromptEvent::Cancelled {
            request_id: request.request_id.clone(),
            session_id: request.session_id.clone(),
        });

        // Persist any text the run task has not drained yet so nothing already streamed is
        // lost, then mark the message interrupted. The run task exits on the token.
        let buffered = request.deltas.take();
        let mut assistant_message_id = request.assistant_id();
        if !buffered.is_empty() {
            if assistant_message_id.is_none() {
                if let Ok(message) = self
                    .sessions
                    .begin_assistant_message(&request.session_id)
                    .await
                {
                    let _ = request.publish_assistant(message.id.clone());
                    assistant_message_id = Some(message.id);
                }
            }
            if let Some(message_id) = assistant_message_id.as_deref() {
                self.sessions
                    .append_delta(&request.session_id, message_id, &buffered)
                    .await;
            }
        }

        let _ = self
            .sessions
            .interrupt_assistant(&request.session_id, assistant_message_id.as_deref())
            .await;

        won
    }

    pub async fn shutdown(&self) -> Result<(), AppError> {
        let requests: Vec<Arc<TrackedRequest>> = {
            let mut active = self.active.lock().await;
            active.drain().map(|(_, request)| request).collect()
        };
        for request in requests {
            // Downloads stay resumable across an app restart: only a user Stop cancels them.
            let _ = self.cancel_request(request, false).await;
        }
        // Let every run task persist its final state before the last flush.
        let tasks: Vec<_> = self
            .run_tasks
            .lock()
            .await
            .drain()
            .map(|(_, task)| task)
            .collect();
        for task in tasks {
            let _ = task.await;
        }
        self.sessions.flush_all().await
    }
}

pub const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Buffers streamed deltas so a slow consumer cannot make memory grow one frame at a time.
#[derive(Default)]
struct DeltaAccumulator {
    pending: std::sync::Mutex<String>,
    signal: tokio::sync::Notify,
    overflowed: std::sync::atomic::AtomicBool,
}

impl DeltaAccumulator {
    fn push(&self, content: &str) {
        use std::sync::atomic::Ordering;
        if content.is_empty() || self.overflowed.load(Ordering::SeqCst) {
            return;
        }
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if pending.len().saturating_add(content.len()) > MAX_RESPONSE_BYTES {
            self.overflowed.store(true, Ordering::SeqCst);
            drop(pending);
            self.signal.notify_one();
            return;
        }
        pending.push_str(content);
        drop(pending);
        self.signal.notify_one();
    }

    fn take(&self) -> String {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *pending)
    }

    fn is_overflowed(&self) -> bool {
        self.overflowed.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_prompt(
    client: PromptTransportRef,
    sessions: SessionStore,
    events: Arc<dyn EventSink>,
    active: Arc<Mutex<HashMap<String, Arc<TrackedRequest>>>>,
    request: Arc<TrackedRequest>,
    text: String,
    attachments: Vec<AttachmentPayload>,
    control: tokio::sync::mpsc::UnboundedReceiver<UiResponseFrame>,
    downloads: Option<Arc<DownloadManager>>,
) {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<PromptEvent>();
    let deltas = Arc::clone(&request.deltas);
    let mut streamed_bytes = 0usize;
    let mut overflowed = false;

    let transport_request = Arc::clone(&request);
    let transport_deltas = Arc::clone(&deltas);
    let transport = tokio::spawn(async move {
        let emit_deltas = transport_deltas;
        let request_id = transport_request.request_id.clone();
        let cancel = transport_request.cancellation().clone();
        client
            .stream_prompt(PromptStreamRequest {
                request_id: transport_request.request_id.clone(),
                session_id: transport_request.session_id.clone(),
                text,
                attachments,
                emit: Arc::new(move |event| match event {
                    PromptEvent::Delta { content, .. } => emit_deltas.push(&content),
                    other => {
                        // Close the delta boundary before every control frame so the
                        // consumer can never observe later text ahead of it.
                        let buffered = emit_deltas.take();
                        if !buffered.is_empty() {
                            let _ = sender.send(PromptEvent::Delta {
                                request_id: request_id.clone(),
                                content: buffered,
                            });
                        }
                        let _ = sender.send(other);
                    }
                }),
                cancel,
                control,
            })
            .await;
    });

    let mut assistant_message_id: Option<String> = None;
    let mut terminal_seen = false;

    /// Persists buffered text into the assistant message without forwarding an event.
    async fn drain_into_message(
        deltas: &DeltaAccumulator,
        sessions: &SessionStore,
        session_id: &str,
        assistant_message_id: Option<&str>,
    ) {
        let buffered = deltas.take();
        if buffered.is_empty() {
            return;
        }
        if let Some(message_id) = assistant_message_id {
            sessions
                .append_delta(session_id, message_id, &buffered)
                .await;
        }
    }

    // Emits accumulated text as one Delta event, in arrival order.
    async fn emit_buffered(
        buffered: String,
        session_id: &str,
        assistant_message_id: Option<&str>,
        sessions: &SessionStore,
        events: &Arc<dyn EventSink>,
        request_id: &str,
    ) {
        if let Some(message_id) = assistant_message_id {
            sessions
                .append_delta(session_id, message_id, &buffered)
                .await;
        }
        events.prompt_event(PromptEvent::Delta {
            request_id: request_id.to_owned(),
            content: buffered,
        });
    }

    loop {
        if deltas.is_overflowed() {
            overflowed = true;
            terminal_seen = true;
            request.cancellation().cancel();
            break;
        }
        // Control frames are consumed first: the emitter always drains the accumulator and
        // flushes a boundary Delta before sending a control frame, so nothing older can be
        // left in the accumulator when a control frame is available.
        let next = match receiver.try_recv() {
            Ok(event) => Some(event),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                let buffered = deltas.take();
                if !buffered.is_empty() {
                    streamed_bytes = streamed_bytes.saturating_add(buffered.len());
                    if streamed_bytes > MAX_RESPONSE_BYTES {
                        overflowed = true;
                        terminal_seen = true;
                        request.cancellation().cancel();
                        break;
                    }
                    emit_buffered(
                        buffered,
                        &request.session_id,
                        assistant_message_id.as_deref(),
                        &sessions,
                        &events,
                        &request.request_id,
                    )
                    .await;
                    continue;
                }
                if transport.is_finished() && receiver.is_closed() {
                    break;
                }
                tokio::select! {
                    event = receiver.recv() => event,
                    _ = deltas.signal.notified() => continue,
                }
            }
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => None,
        };

        let Some(event) = next else {
            break;
        };

        if request.is_cancelled() {
            // Leave buffered text for the post-loop drain.
            break;
        }

        match event {
            PromptEvent::Start { session_id, .. } => {
                if assistant_message_id.is_none() {
                    match sessions.begin_assistant_message(&session_id).await {
                        Ok(message) => {
                            assistant_message_id = Some(message.id.clone());
                            if request.publish_assistant(message.id) {
                                let _ = sessions
                                    .interrupt_assistant(
                                        &request.session_id,
                                        assistant_message_id.as_deref(),
                                    )
                                    .await;
                                terminal_seen = true;
                                break;
                            }
                        }
                        Err(error) => {
                            if !request.claim_terminal() {
                                terminal_seen = true;
                                break;
                            }
                            let message = error.message;
                            release_request(&active, &request).await;
                            events.prompt_event(PromptEvent::Error {
                                request_id: request.request_id.clone(),
                                session_id: request.session_id.clone(),
                                code: error.code,
                                message: message.clone(),
                            });
                            let _ = sessions
                                .fail_request(&request.session_id, None, error.code, &message)
                                .await;
                            terminal_seen = true;
                            break;
                        }
                    }
                }
                if !request.is_cancelled() {
                    events.prompt_event(PromptEvent::Start {
                        request_id: request.request_id.clone(),
                        session_id,
                    });
                }
            }
            PromptEvent::Done { metadata, .. } => {
                if !request.claim_terminal() {
                    terminal_seen = true;
                    break;
                }
                drain_into_message(
                    &deltas,
                    &sessions,
                    &request.session_id,
                    assistant_message_id.as_deref(),
                )
                .await;
                if let Some(message_id) = assistant_message_id.as_deref() {
                    let _ = sessions
                        .complete_assistant(
                            &request.session_id,
                            message_id,
                            metadata.clone().map(|value| *value),
                        )
                        .await;
                }
                events.prompt_event(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata,
                });
                release_request(&active, &request).await;
                terminal_seen = true;
                break;
            }
            PromptEvent::Error { code, message, .. } => {
                if !request.claim_terminal() {
                    terminal_seen = true;
                    break;
                }
                drain_into_message(
                    &deltas,
                    &sessions,
                    &request.session_id,
                    assistant_message_id.as_deref(),
                )
                .await;
                events.prompt_event(PromptEvent::Error {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    code,
                    message: message.clone(),
                });
                let _ = sessions
                    .fail_request(
                        &request.session_id,
                        assistant_message_id.as_deref(),
                        code,
                        &message,
                    )
                    .await;
                release_request(&active, &request).await;
                terminal_seen = true;
                break;
            }
            PromptEvent::Tool {
                id,
                name,
                arguments,
                truncated,
                line_index,
                ui,
                ui_request_id,
                ..
            } => {
                let Some(message_id) = assistant_message_id.as_deref() else {
                    continue;
                };
                let buffered = deltas.take();
                if !buffered.is_empty() {
                    emit_buffered(
                        buffered,
                        &request.session_id,
                        assistant_message_id.as_deref(),
                        &sessions,
                        &events,
                        &request.request_id,
                    )
                    .await;
                }
                let content_offset = sessions
                    .append_tool_call(
                        &request.session_id,
                        message_id,
                        ToolCall {
                            id: id.clone(),
                            name: name.clone(),
                            arguments: arguments.clone(),
                            truncated,
                            line_index,
                            mode: ui.as_ref().map(|metadata| metadata.mode),
                            title: ui.as_ref().and_then(|metadata| metadata.title.clone()),
                            display: ui.as_ref().and_then(|metadata| metadata.display),
                            ..Default::default()
                        },
                    )
                    .await;
                events.prompt_event(PromptEvent::Tool {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    id,
                    name,
                    arguments,
                    truncated,
                    line_index,
                    content_offset,
                    ui,
                    ui_request_id,
                });
            }
            PromptEvent::ToolWait {
                ui_request_id,
                tool_call_id,
                response_type,
                ..
            } => {
                request.add_pending_ui(
                    ui_request_id.clone(),
                    PendingUiCall {
                        tool_call_id: tool_call_id.clone(),
                        response_type,
                    },
                );
                events.prompt_event(PromptEvent::ToolWait {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    ui_request_id,
                    tool_call_id,
                    response_type,
                });
            }
            PromptEvent::ToolResult {
                ui_request_id,
                tool_call_id,
                result,
                ..
            } => {
                request.remove_pending_ui(&ui_request_id);
                if let (Some(message_id), Some(result)) =
                    (assistant_message_id.as_deref(), result.as_ref())
                {
                    sessions
                        .set_tool_result(
                            &request.session_id,
                            message_id,
                            &tool_call_id,
                            result.clone(),
                        )
                        .await;
                }
                events.prompt_event(PromptEvent::ToolResult {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    ui_request_id,
                    tool_call_id,
                    result,
                });
            }
            PromptEvent::Delta { content, .. } => {
                streamed_bytes = streamed_bytes.saturating_add(content.len());
                if streamed_bytes > MAX_RESPONSE_BYTES {
                    overflowed = true;
                    terminal_seen = true;
                    request.cancellation().cancel();
                    break;
                }
                emit_buffered(
                    content,
                    &request.session_id,
                    assistant_message_id.as_deref(),
                    &sessions,
                    &events,
                    &request.request_id,
                )
                .await;
            }
            PromptEvent::FileRef {
                id,
                tool_call_id,
                name,
                mime,
                size,
                ticket,
                ..
            } => {
                let Some(message_id) = assistant_message_id.as_deref() else {
                    continue;
                };
                let stored = StoredFileRef {
                    id: id.clone(),
                    tool_call_id: tool_call_id.clone(),
                    name: name.clone(),
                    mime: mime.clone(),
                    size,
                };
                sessions
                    .append_file_ref(&request.session_id, message_id, stored)
                    .await;
                if request.is_cancelled() {
                    continue;
                }
                if let Some(downloads) = downloads.as_ref() {
                    downloads.offer(FileOffer {
                        id: id.clone(),
                        tool_call_id: tool_call_id.clone(),
                        request_id: request.request_id.clone(),
                        name: name.clone(),
                        mime: mime.clone(),
                        size,
                        ticket,
                    });
                }
                // The ticket stays in the backend; the renderer event is ticket-free.
                events.prompt_event(PromptEvent::FileRef {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    id,
                    tool_call_id,
                    name,
                    mime,
                    size,
                    ticket: String::new(),
                });
            }
            PromptEvent::Cancelled { .. } => {}
        }
    }

    // Drain whatever the accumulator still holds. Text that pushes the response past the
    // cap turns into a protocol error; otherwise it is the final in-order text, and a
    // cancelled response keeps it with the interrupted message.
    if !overflowed {
        let buffered = deltas.take();
        if !buffered.is_empty() {
            streamed_bytes = streamed_bytes.saturating_add(buffered.len());
            if streamed_bytes > MAX_RESPONSE_BYTES {
                overflowed = true;
                request.cancellation().cancel();
            } else if request.is_cancelled() {
                if assistant_message_id.is_none() {
                    if let Ok(message) = sessions.begin_assistant_message(&request.session_id).await
                    {
                        assistant_message_id = Some(message.id);
                    }
                }
                if let Some(message_id) = assistant_message_id.as_deref() {
                    sessions
                        .append_delta(&request.session_id, message_id, &buffered)
                        .await;
                }
            } else if !terminal_seen {
                emit_buffered(
                    buffered,
                    &request.session_id,
                    assistant_message_id.as_deref(),
                    &sessions,
                    &events,
                    &request.request_id,
                )
                .await;
            } else if let Some(message_id) = assistant_message_id.as_deref() {
                // Text that arrived just before a terminal frame is persisted without a
                // trailing event; the terminal frame already closed the renderer.
                sessions
                    .append_delta(&request.session_id, message_id, &buffered)
                    .await;
            }
        }
    }

    if request.is_cancelled() && !overflowed {
        let assistant_message_id = assistant_message_id.clone();
        let _ = sessions
            .interrupt_assistant(&request.session_id, assistant_message_id.as_deref())
            .await;
    }

    if overflowed && request.claim_terminal() {
        let code = ErrorCode::Protocol;
        let message = format!("The response exceeded the {MAX_RESPONSE_BYTES}-byte limit.");
        release_request(&active, &request).await;
        events.prompt_event(PromptEvent::Error {
            request_id: request.request_id.clone(),
            session_id: request.session_id.clone(),
            code,
            message: message.clone(),
        });
        let _ = sessions
            .fail_request(
                &request.session_id,
                assistant_message_id.as_deref(),
                code,
                &message,
            )
            .await;
    }

    if !request.is_cancelled() && !terminal_seen && !overflowed && request.claim_terminal() {
        let code = ErrorCode::Internal;
        let message = "The prompt ended without a terminal response from the server.";
        release_request(&active, &request).await;
        events.prompt_event(PromptEvent::Error {
            request_id: request.request_id.clone(),
            session_id: request.session_id.clone(),
            code,
            message: message.to_owned(),
        });
        let _ = sessions
            .fail_request(
                &request.session_id,
                assistant_message_id.as_deref(),
                code,
                message,
            )
            .await;
    }

    let _ = transport.await;
    let _ = sessions.flush(&request.session_id).await;
}

async fn release_request(
    active: &Mutex<HashMap<String, Arc<TrackedRequest>>>,
    request: &Arc<TrackedRequest>,
) {
    let mut requests = active.lock().await;
    if requests
        .get(&request.session_id)
        .is_some_and(|current| Arc::ptr_eq(current, request))
    {
        requests.remove(&request.session_id);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::events::EventSink;
    use crate::protocol::{
        AppNotice, AttachmentKind, ConnectionStatus, MessageRole, PromptEvent, ResponseMetadata,
        ToolCall, UiResponseType, UiToolMetadata, UiToolMode,
    };
    use crate::sessions::{SessionStore, SessionStoreOptions};
    use crate::storage::history::HistoryStore;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;

    pub struct RecordingSink {
        pub prompt_events: StdMutex<Vec<PromptEvent>>,
        pub last_status: StdMutex<Option<ConnectionStatus>>,
        pub history_changes: StdMutex<usize>,
        pub notices: StdMutex<Vec<AppNotice>>,
    }

    impl RecordingSink {
        pub fn new() -> Arc<Self> {
            Arc::new(Self {
                prompt_events: StdMutex::new(Vec::new()),
                last_status: StdMutex::new(None),
                history_changes: StdMutex::new(0),
                notices: StdMutex::new(Vec::new()),
            })
        }

        pub fn events(&self) -> Vec<PromptEvent> {
            self.prompt_events.lock().expect("events lock").clone()
        }
    }

    impl EventSink for RecordingSink {
        fn prompt_event(&self, event: PromptEvent) {
            self.prompt_events.lock().expect("events lock").push(event);
        }

        fn connection_status(&self, status: ConnectionStatus) {
            *self.last_status.lock().expect("status lock") = Some(status);
        }

        fn history_changed(&self) {
            *self.history_changes.lock().expect("history lock") += 1;
        }

        fn notice(&self, notice: AppNotice) {
            self.notices.lock().expect("notices lock").push(notice);
        }

        fn updater_state(&self, _state: crate::updater::UpdaterState) {}

        fn download_state(&self, _state: crate::downloads::DownloadState) {}
    }

    type TransportFn =
        Arc<dyn Fn(PromptStreamRequest) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

    struct FakeTransport {
        handler: TransportFn,
        support: Result<bool, AppError>,
    }

    impl PromptTransport for FakeTransport {
        fn attachment_supported<'a>(
            &'a self,
        ) -> Pin<Box<dyn Future<Output = Result<bool, AppError>> + Send + 'a>> {
            let supported = self.support.clone();
            Box::pin(async move { supported })
        }

        fn negotiate_features<'a>(
            &'a self,
        ) -> Pin<Box<dyn Future<Output = Result<ServerFeatures, AppError>> + Send + 'a>> {
            let supported = self.support.clone();
            Box::pin(async move {
                let attachments = supported?;
                Ok(ServerFeatures {
                    attachments,
                    blobs_out: attachments,
                    models: false,
                    session_delete: false,
                    commands: Vec::new(),
                })
            })
        }

        fn stream_prompt<'a>(
            &'a self,
            request: PromptStreamRequest,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            (self.handler)(request)
        }
    }

    struct Harness {
        coordinator: PromptCoordinator,
        sessions: SessionStore,
        sink: Arc<RecordingSink>,
        session_id: String,
        directory: std::path::PathBuf,
    }

    impl Harness {
        async fn new(handler: TransportFn) -> Self {
            Self::new_with(handler, Ok(true), None).await
        }

        async fn new_with_support(handler: TransportFn, support: Result<bool, AppError>) -> Self {
            Self::new_with(handler, support, None).await
        }

        async fn new_with_downloads(handler: TransportFn, downloads: Arc<DownloadManager>) -> Self {
            Self::new_with(handler, Ok(true), Some(downloads)).await
        }

        async fn new_with(
            handler: TransportFn,
            support: Result<bool, AppError>,
            downloads: Option<Arc<DownloadManager>>,
        ) -> Self {
            let directory = tempfile::tempdir().expect("temp dir").keep();
            let sessions = SessionStore::new(
                HistoryStore::new(directory.join("history")),
                SessionStoreOptions {
                    debounce: Duration::from_millis(5),
                    ..Default::default()
                },
            );
            sessions.initialize().await.expect("initialize");
            let session_id = sessions
                .get_active_session_id()
                .await
                .expect("active session");

            let sink = RecordingSink::new();
            let transport: PromptTransportRef = Arc::new(FakeTransport { handler, support });
            let next_request = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let coordinator = PromptCoordinator::new(
                transport,
                sessions.clone(),
                sink.clone(),
                Some(Arc::new(move || {
                    let next = next_request.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    format!("request-{next}")
                })),
            );
            let coordinator = match downloads {
                Some(downloads) => coordinator.with_downloads(downloads),
                None => coordinator,
            };

            Self {
                coordinator,
                sessions,
                sink,
                session_id,
                directory,
            }
        }

        async fn wait_until_idle(&self) {
            for _ in 0..200 {
                if !self.coordinator.is_busy().await {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            panic!("the coordinator did not become idle");
        }
    }

    fn event_types(events: &[PromptEvent]) -> Vec<&'static str> {
        events
            .iter()
            .map(|event| match event {
                PromptEvent::Start { .. } => "start",
                PromptEvent::Delta { .. } => "delta",
                PromptEvent::Tool { .. } => "tool",
                PromptEvent::ToolWait { .. } => "tool_wait",
                PromptEvent::ToolResult { .. } => "tool_result",
                PromptEvent::Done { .. } => "done",
                PromptEvent::Cancelled { .. } => "cancelled",
                PromptEvent::FileRef { .. } => "file_ref",

                PromptEvent::Error { .. } => "error",
            })
            .collect()
    }

    fn attachment_payload() -> AttachmentPayload {
        AttachmentPayload {
            id: "attachment-1".to_owned(),
            kind: crate::protocol::AttachmentKind::File,
            name: "notes.pdf".to_owned(),
            mime: "application/pdf".to_owned(),
            size: 5,
            data: "aGVsbG8=".to_owned(),
        }
    }

    #[tokio::test]
    async fn rejects_a_concurrent_prompt_with_a_busy_error() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                request.cancel.cancelled().await;
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "first".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("first prompt");
        let error = harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "second".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect_err("busy");
        assert_eq!(error.code, ErrorCode::Busy);
        assert!(harness.coordinator.is_busy().await);

        harness.coordinator.cancel_prompt(None).await;
        harness.wait_until_idle().await;
        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn runs_a_model_switch_without_touching_the_transcript_or_events() {
        let handler: TransportFn = Arc::new(|request| {
            assert_eq!(request.text, "/model gpt-5.1 --provider openai");
            assert!(request.attachments.is_empty());
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "Model switched to gpt-5.1.".to_owned(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let harness = Harness::new(handler).await;

        let reply = harness
            .coordinator
            .select_model(&harness.session_id, "gpt-5.1", "openai")
            .await
            .expect("model switch");
        assert_eq!(reply, "Model switched to gpt-5.1.");
        assert!(harness.sink.events().is_empty());
        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        assert!(snapshot.messages.is_empty());
        assert!(!harness.coordinator.is_busy().await);

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn returns_a_model_switch_terminal_error_without_persisting() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Error {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    code: ErrorCode::Server,
                    message: "Unknown model.".to_owned(),
                });
            })
        });
        let harness = Harness::new(handler).await;

        let error = harness
            .coordinator
            .select_model(&harness.session_id, "unknown", "openai")
            .await
            .expect_err("rejected switch");
        assert_eq!(error.code, ErrorCode::Server);
        assert_eq!(error.message, "Unknown model.");
        assert!(harness.sink.events().is_empty());
        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        assert!(snapshot.messages.is_empty());

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn accepts_an_attachment_only_prompt_and_persists_its_bytes() {
        let calls = Arc::new(AtomicUsize::new(0));
        let handler_calls = Arc::clone(&calls);
        let handler: TransportFn = Arc::new(move |request| {
            handler_calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(request.attachments.len(), 1);
            assert_eq!(request.attachments[0].id, "attachment-1");
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let harness = Harness::new(handler).await;
        let attachment = attachment_payload();

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: " \n ".to_owned(),
                attachments: vec![attachment.clone()],
            })
            .await
            .expect("attachment-only prompt");
        harness.wait_until_idle().await;

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let user = snapshot
            .messages
            .iter()
            .find(|message| message.role == MessageRole::User)
            .expect("user message");
        assert_eq!(
            user.attachments.as_ref().expect("attachments")[0].id,
            attachment.id
        );
        assert_eq!(snapshot.session.title, "notes.pdf");
        let history = HistoryStore::new(harness.directory.join("history"));
        assert_eq!(
            history
                .read_attachment(&harness.session_id, &attachment.id)
                .expect("attachment bytes"),
            b"hello"
        );

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn rejects_attachment_prompts_before_history_when_the_server_is_unsupported() {
        let calls = Arc::new(AtomicUsize::new(0));
        let handler_calls = Arc::clone(&calls);
        let handler: TransportFn = Arc::new(move |_request| {
            handler_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {})
        });
        let harness = Harness::new_with_support(handler, Ok(false)).await;
        let attachment = attachment_payload();

        let error = harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: " \n ".to_owned(),
                attachments: vec![attachment.clone()],
            })
            .await
            .expect_err("unsupported server");
        let message = error.message.to_lowercase();
        assert!(message.contains("server"));
        assert!(message.contains("update"));
        assert!(message.contains("attachment"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        assert!(snapshot.messages.is_empty());
        let history = HistoryStore::new(harness.directory.join("history"));
        assert!(!history
            .attachment_path(&harness.session_id, &attachment.id)
            .expect("attachment path")
            .exists());
        assert!(!harness.coordinator.is_busy().await);
    }

    #[tokio::test]
    async fn propagates_probe_errors_without_appending_history() {
        let calls = Arc::new(AtomicUsize::new(0));
        let handler_calls = Arc::clone(&calls);
        let handler: TransportFn = Arc::new(move |_request| {
            handler_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {})
        });
        let harness = Harness::new_with_support(
            handler,
            Err(AppError::new(ErrorCode::Server, "rate limited")),
        )
        .await;
        let attachment = attachment_payload();

        let error = harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "with a file".to_owned(),
                attachments: vec![attachment.clone()],
            })
            .await
            .expect_err("probe error");
        assert_eq!(error.code, ErrorCode::Server);
        assert_eq!(error.message, "rate limited");
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        assert!(snapshot.messages.is_empty());
        let history = HistoryStore::new(harness.directory.join("history"));
        assert!(!history
            .attachment_path(&harness.session_id, &attachment.id)
            .expect("attachment path")
            .exists());
        assert!(!harness.coordinator.is_busy().await);
    }

    #[tokio::test]
    async fn skips_the_attachment_probe_for_text_prompts() {
        let calls = Arc::new(AtomicUsize::new(0));
        let handler_calls = Arc::clone(&calls);
        let handler: TransportFn = Arc::new(move |request| {
            handler_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id,
                    session_id: request.session_id,
                    metadata: None,
                });
            })
        });
        let harness = Harness::new_with_support(handler, Ok(false)).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "hello".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("text prompt");
        harness.wait_until_idle().await;

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        assert_eq!(snapshot.messages[0].content, "hello");
    }

    #[tokio::test]
    async fn releases_the_session_slot_when_attachment_storage_fails() {
        let calls = Arc::new(AtomicUsize::new(0));
        let handler_calls = Arc::clone(&calls);
        let handler: TransportFn = Arc::new(move |request| {
            handler_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let harness = Harness::new(handler).await;
        let attachment = attachment_payload();
        let attachments_path = harness.directory.join("history").join("attachments");
        std::fs::write(&attachments_path, b"not a directory").expect("block attachments");

        let error = harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "with attachment".to_owned(),
                attachments: vec![attachment.clone()],
            })
            .await
            .expect_err("storage failure");
        assert_eq!(error.code, ErrorCode::Internal);
        assert!(
            !harness
                .coordinator
                .is_session_busy(&harness.session_id)
                .await
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        assert!(snapshot.messages.is_empty());

        std::fs::remove_file(&attachments_path).expect("remove blocker");
        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "with attachment".to_owned(),
                attachments: vec![attachment],
            })
            .await
            .expect("retry");
        harness.wait_until_idle().await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn allows_different_sessions_concurrently_and_rejects_a_second_prompt_per_session() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                request.cancel.cancelled().await;
            })
        });
        let harness = Harness::new(handler).await;
        let first = harness.session_id.clone();

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: first.clone(),
                text: "first".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("first prompt");
        let second = harness.sessions.create().await.expect("second session").id;
        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: second.clone(),
                text: "second".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("second prompt");

        assert!(harness.coordinator.is_busy().await);
        assert!(harness.coordinator.is_session_busy(&first).await);
        assert!(harness.coordinator.is_session_busy(&second).await);

        let error = harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: first.clone(),
                text: "again".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect_err("same-session prompt must be rejected");
        assert_eq!(error.code, ErrorCode::Busy);

        assert!(harness.coordinator.cancel_prompt(Some(&first)).await);
        assert!(!harness.coordinator.is_session_busy(&first).await);
        assert!(harness.coordinator.is_session_busy(&second).await);
        assert!(harness.coordinator.is_busy().await);
        assert!(
            !harness
                .coordinator
                .cancel_prompt(Some("missing-session"))
                .await
        );

        assert!(harness.coordinator.cancel_prompt(None).await);
        assert!(!harness.coordinator.is_busy().await);
        harness.wait_until_idle().await;
        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn streams_two_sessions_concurrently_with_independent_terminals_and_transcripts() {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let handler: TransportFn = {
            let barrier = Arc::clone(&barrier);
            Arc::new(move |request| {
                let barrier = Arc::clone(&barrier);
                Box::pin(async move {
                    // Both sessions must be in flight before either terminal frame.
                    barrier.wait().await;
                    (request.emit)(PromptEvent::Start {
                        request_id: request.request_id.clone(),
                        session_id: request.session_id.clone(),
                    });
                    (request.emit)(PromptEvent::Delta {
                        request_id: request.request_id.clone(),
                        content: format!("{}-chunk", request.session_id),
                    });
                    (request.emit)(PromptEvent::Done {
                        request_id: request.request_id.clone(),
                        session_id: request.session_id.clone(),
                        metadata: None,
                    });
                })
            })
        };
        let harness = Harness::new(handler).await;
        let first = harness.session_id.clone();

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: first.clone(),
                text: "first".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("first prompt");
        let second = harness.sessions.create().await.expect("second session").id;
        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: second.clone(),
                text: "second".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("second prompt");
        harness.wait_until_idle().await;

        for session in [&first, &second] {
            let snapshot = harness
                .sessions
                .get_snapshot(session)
                .await
                .expect("snapshot");
            let assistant = snapshot
                .messages
                .iter()
                .find(|message| message.role == crate::protocol::MessageRole::Assistant)
                .expect("assistant message");
            assert_eq!(assistant.content, format!("{session}-chunk"));
            assert_eq!(
                assistant.status,
                crate::protocol::MessageStatus::Complete,
                "snapshot: {snapshot:?}"
            );
        }

        let events = harness.sink.events();
        let done_sessions: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                PromptEvent::Done { session_id, .. } => Some(session_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            done_sessions.len(),
            2,
            "sequence: {:?}",
            event_types(&events)
        );
        assert!(done_sessions.contains(&first.as_str()));
        assert!(done_sessions.contains(&second.as_str()));
        assert!(!event_types(&events).contains(&"cancelled"));

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn ignores_deltas_and_both_terminal_frames_after_cancellation() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "kept".to_owned(),
                });
                request.cancel.cancelled().await;
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "late".to_owned(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
                (request.emit)(PromptEvent::Error {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    code: ErrorCode::Protocol,
                    message: "late failure".to_owned(),
                });
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "stop me".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        for _ in 0..100 {
            if harness
                .sink
                .events()
                .iter()
                .any(|event| matches!(event, PromptEvent::Delta { .. }))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        harness.coordinator.cancel_prompt(None).await;
        harness.wait_until_idle().await;

        let events = harness.sink.events();
        assert_eq!(
            event_types(&events),
            vec!["start", "delta", "cancelled"],
            "late frames must be suppressed"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, PromptEvent::Cancelled { .. }))
                .count(),
            1
        );

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .find(|message| message.role == crate::protocol::MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(assistant.content, "kept");
        assert_eq!(
            assistant.status,
            crate::protocol::MessageStatus::Interrupted,
            "snapshot: {snapshot:?}"
        );

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn shutdown_cancels_joins_and_flushes_every_active_session() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: format!("{}-partial", request.session_id),
                });
                request.cancel.cancelled().await;
            })
        });
        let harness = Harness::new(handler).await;
        let first = harness.session_id.clone();

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: first.clone(),
                text: "first".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("first prompt");
        let second = harness.sessions.create().await.expect("second session").id;
        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: second.clone(),
                text: "second".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("second prompt");

        for _ in 0..100 {
            let started = harness
                .sink
                .events()
                .iter()
                .filter(|event| matches!(event, PromptEvent::Start { .. }))
                .count();
            if started == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        harness.coordinator.shutdown().await.expect("shutdown");
        assert!(!harness.coordinator.is_busy().await);

        for session in [&first, &second] {
            let snapshot = harness
                .sessions
                .get_snapshot(session)
                .await
                .expect("snapshot");
            let assistant = snapshot
                .messages
                .iter()
                .find(|message| message.role == crate::protocol::MessageRole::Assistant)
                .expect("assistant message");
            assert_eq!(assistant.content, format!("{session}-partial"));
            assert_eq!(
                assistant.status,
                crate::protocol::MessageStatus::Interrupted,
                "snapshot: {snapshot:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn assembles_deltas_completes_the_assistant_message_and_releases_the_lock() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "Hel".to_owned(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "lo".to_owned(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let harness = Harness::new(handler).await;

        let result = harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "hi".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        assert_eq!(result.request_id, "request-1");
        harness.wait_until_idle().await;

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        assert_eq!(
            snapshot
                .messages
                .iter()
                .map(|message| message.role)
                .collect::<Vec<_>>(),
            vec![
                crate::protocol::MessageRole::User,
                crate::protocol::MessageRole::Assistant
            ]
        );
        assert_eq!(snapshot.messages[1].content, "Hello");
        assert_eq!(
            snapshot.messages[1].status,
            crate::protocol::MessageStatus::Complete
        );
        let events = harness.sink.events();
        assert_eq!(
            event_types(&events)[0],
            "start",
            "sequence: {:?}",
            event_types(&events)
        );
        assert_eq!(
            event_types(&events).last(),
            Some(&"done"),
            "sequence: {:?}",
            event_types(&events)
        );
        let streamed: String = events
            .iter()
            .filter_map(|event| match event {
                PromptEvent::Delta { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(streamed, "Hello", "coalescing preserves ordered content");

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "again".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("second prompt");
        harness.wait_until_idle().await;
        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn stores_done_metadata_on_the_completed_assistant_message() {
        let metadata: ResponseMetadata = serde_json::from_value(serde_json::json!({
            "schema": 1,
            "generated_at": "2026-11-21T12:00:00.000Z",
            "latency_ms": 812,
            "model": "gpt-5.1"
        }))
        .expect("metadata");
        let emitted_metadata = metadata.clone();
        let handler: TransportFn = Arc::new(move |request| {
            let metadata = emitted_metadata.clone();
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "Hello".to_owned(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: Some(Box::new(metadata)),
                });
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "hi".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        harness.wait_until_idle().await;

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .find(|message| message.role == crate::protocol::MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(assistant.status, crate::protocol::MessageStatus::Complete);
        assert_eq!(assistant.metadata, Some(metadata.clone()));
        assert!(harness.sink.events().iter().any(|event| matches!(
            event,
            PromptEvent::Done {
                metadata: Some(value),
                ..
            } if value.as_ref() == &metadata
        )));

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn leaves_metadata_absent_when_the_request_fails() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "partial".to_owned(),
                });
                (request.emit)(PromptEvent::Error {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    code: ErrorCode::Server,
                    message: "server exploded".to_owned(),
                });
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "fail".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        harness.wait_until_idle().await;

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .find(|message| message.role == crate::protocol::MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(assistant.status, crate::protocol::MessageStatus::Failed);
        assert!(assistant.metadata.is_none());
        let user = snapshot
            .messages
            .iter()
            .find(|message| message.role == crate::protocol::MessageRole::User)
            .expect("user");
        assert_eq!(user.status, crate::protocol::MessageStatus::Failed);
        assert_eq!(assistant.content, "partial");

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn cancels_a_streaming_response_keeps_partial_content_and_accepts_a_new_prompt() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "partial".to_owned(),
                });
                request.cancel.cancelled().await;
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "stop me".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        for _ in 0..100 {
            if harness
                .sink
                .events()
                .iter()
                .any(|event| matches!(event, PromptEvent::Delta { .. }))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        assert!(harness.coordinator.cancel_prompt(None).await);
        assert!(!harness.coordinator.is_busy().await);

        let events = harness.sink.events();
        assert_eq!(event_types(&events), vec!["start", "delta", "cancelled"]);

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let user = snapshot
            .messages
            .iter()
            .find(|message| message.role == crate::protocol::MessageRole::User)
            .expect("user");
        let assistant = snapshot
            .messages
            .iter()
            .find(|message| message.role == crate::protocol::MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(user.status, crate::protocol::MessageStatus::Complete);
        assert_eq!(
            assistant.status,
            crate::protocol::MessageStatus::Interrupted
        );
        assert_eq!(assistant.content, "partial");

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "again".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("second prompt");
        harness.coordinator.cancel_prompt(None).await;
        harness.wait_until_idle().await;

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn cancellation_before_the_assistant_starts_is_a_noop_on_repeat() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                request.cancel.cancelled().await;
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "stop me".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");

        assert!(harness.coordinator.cancel_prompt(None).await);
        assert!(!harness.coordinator.cancel_prompt(None).await);

        assert_eq!(event_types(&harness.sink.events()), vec!["cancelled"]);
        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        assert_eq!(snapshot.messages.len(), 1);
        assert_eq!(
            snapshot.messages[0].role,
            crate::protocol::MessageRole::User
        );
        assert_eq!(
            snapshot.messages[0].status,
            crate::protocol::MessageStatus::Complete
        );

        harness.wait_until_idle().await;
        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn ignores_a_terminal_frame_that_arrives_after_cancellation() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "kept".to_owned(),
                });
                request.cancel.cancelled().await;
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "stop me".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        for _ in 0..100 {
            if harness
                .sink
                .events()
                .iter()
                .any(|event| matches!(event, PromptEvent::Delta { .. }))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        harness.coordinator.cancel_prompt(None).await;
        harness.wait_until_idle().await;

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .find(|message| message.role == crate::protocol::MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(
            assistant.status,
            crate::protocol::MessageStatus::Interrupted,
            "snapshot: {snapshot:?}"
        );
        assert_eq!(assistant.content, "kept", "snapshot: {snapshot:?}");

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn reports_an_error_when_the_transport_ends_without_a_terminal_frame() {
        let handler: TransportFn = Arc::new(|_request| Box::pin(async move {}));
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "boom".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        harness.wait_until_idle().await;

        let events = harness.sink.events();
        assert_eq!(event_types(&events), vec!["error"]);
        assert!(matches!(
            &events[0],
            PromptEvent::Error {
                code: ErrorCode::Internal,
                ..
            }
        ));

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        assert_eq!(
            snapshot.messages[0].status,
            crate::protocol::MessageStatus::Failed
        );

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn rejects_empty_prompts_and_unknown_sessions_before_opening_a_stream() {
        let handler: TransportFn = Arc::new(|_request| Box::pin(async move {}));
        let harness = Harness::new(handler).await;

        let empty = harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "   ".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect_err("empty prompt");
        assert_eq!(empty.code, ErrorCode::Configuration);

        let missing = harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: "missing".to_owned(),
                text: "hello".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect_err("missing session");
        assert_eq!(missing.code, ErrorCode::NotFound);

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn a_cancel_racing_the_first_frame_interrupts_the_new_message_once() {
        let started = Arc::new(tokio::sync::Notify::new());
        let published = Arc::new(tokio::sync::Notify::new());

        let handler_started = Arc::clone(&started);
        let handler_published = Arc::clone(&published);
        let handler: TransportFn = Arc::new(move |request| {
            let started = Arc::clone(&handler_started);
            let published = Arc::clone(&handler_published);
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                started.notify_one();
                published.notified().await;
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "late".to_owned(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
                request.cancel.cancelled().await;
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "race me".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");

        started.notified().await;
        assert!(harness.coordinator.cancel_prompt(None).await);
        published.notify_one();

        harness.wait_until_idle().await;

        let events = harness.sink.events();
        let cancelled = events
            .iter()
            .filter(|event| matches!(event, PromptEvent::Cancelled { .. }))
            .count();
        let done = events
            .iter()
            .filter(|event| matches!(event, PromptEvent::Done { .. }))
            .count();
        assert_eq!(cancelled, 1);
        assert_eq!(done, 0);

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .find(|entry| entry.role == crate::protocol::MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(
            assistant.status,
            crate::protocol::MessageStatus::Interrupted,
            "a message published under cancellation must not stay streaming"
        );

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    struct PendingFetcher;

    impl crate::downloads::BlobFetcher for PendingFetcher {
        fn fetch<'a>(
            &'a self,
            _offer: &'a FileOffer,
            _target: &'a std::path::Path,
            _attempt: u64,
            cancel: CancellationToken,
            _progress: crate::downloads::ProgressSink,
        ) -> Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + 'a>> {
            Box::pin(async move {
                cancel.cancelled().await;
                Err(AppError::new(ErrorCode::ConnectionClosed, "cancelled"))
            })
        }
    }

    #[tokio::test]
    async fn persists_a_file_ref_and_offers_a_download_without_leaking_the_ticket() {
        let handler: TransportFn = Arc::new(move |request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Tool {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    id: Some("call-1".to_owned()),
                    name: "serve_files".to_owned(),
                    arguments: serde_json::json!({ "paths": ["backup.tar"] }),
                    truncated: false,
                    line_index: 0,
                    content_offset: None,
                    ui: None,
                    ui_request_id: None,
                });
                (request.emit)(PromptEvent::FileRef {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    id: "file-1".to_owned(),
                    tool_call_id: "call-1".to_owned(),
                    name: "backup.tar".to_owned(),
                    mime: "application/x-tar".to_owned(),
                    size: 4096,
                    ticket: "secret-ticket".to_owned(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });

        let directory = tempfile::tempdir().expect("temp dir").keep();
        let downloads = Arc::new(DownloadManager::load(
            directory.join("downloads"),
            directory.join("downloads.json"),
            Arc::new(PendingFetcher),
            Arc::new(|_| {}),
            Arc::new(|_| Ok(u64::MAX)),
        ));
        let harness = Harness::new_with_downloads(handler, Arc::clone(&downloads)).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "send the backup".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        harness.wait_until_idle().await;

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .find(|entry| entry.role == crate::protocol::MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(
            assistant.files,
            Some(vec![StoredFileRef {
                id: "file-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                name: "backup.tar".to_owned(),
                mime: "application/x-tar".to_owned(),
                size: 4096,
            }])
        );

        let events = harness.sink.events();
        let file_event = events
            .iter()
            .find(|event| matches!(event, PromptEvent::FileRef { .. }))
            .expect("file_ref event");
        let value = serde_json::to_value(file_event).expect("serialize");
        assert!(value.get("ticket").is_none());
        assert!(!value.to_string().contains("secret-ticket"));

        let state = downloads.state("file-1").expect("download offered");
        assert_eq!(state.status, crate::downloads::DownloadStatus::Offered);

        downloads.start("file-1").expect("start download");
        let state = downloads.state("file-1").expect("download started");
        assert!(matches!(
            state.status,
            crate::downloads::DownloadStatus::Downloading
                | crate::downloads::DownloadStatus::Queued
        ));
        downloads.cancel("file-1").expect("cancel download");

        let _ = std::fs::remove_dir_all(&harness.directory);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn stopping_a_prompt_cancels_its_offered_download_and_marks_interrupted() {
        let handler: TransportFn = Arc::new(move |request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::FileRef {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    id: "file-1".to_owned(),
                    tool_call_id: "call-1".to_owned(),
                    name: "backup.tar".to_owned(),
                    mime: "application/x-tar".to_owned(),
                    size: 4096,
                    ticket: "secret-ticket".to_owned(),
                });
                request.cancel.cancelled().await;
            })
        });

        let directory = tempfile::tempdir().expect("temp dir").keep();
        let downloads = Arc::new(DownloadManager::load(
            directory.join("downloads"),
            directory.join("downloads.json"),
            Arc::new(PendingFetcher),
            Arc::new(|_| {}),
            Arc::new(|_| Ok(u64::MAX)),
        ));
        let harness = Harness::new_with_downloads(handler, Arc::clone(&downloads)).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "find a file".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        for _ in 0..200 {
            if downloads.state("file-1").is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            downloads.state("file-1").expect("offered").status,
            crate::downloads::DownloadStatus::Offered
        );

        assert!(
            harness
                .coordinator
                .cancel_prompt(Some(&harness.session_id))
                .await
        );
        harness.wait_until_idle().await;

        assert_eq!(
            downloads.state("file-1").expect("cancelled").status,
            crate::downloads::DownloadStatus::Cancelled
        );
        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .rev()
            .find(|entry| entry.role == crate::protocol::MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(
            assistant.status,
            crate::protocol::MessageStatus::Interrupted
        );

        let _ = std::fs::remove_dir_all(&harness.directory);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn cancelled_and_done_are_never_both_delivered_for_one_request() {
        let release = Arc::new(tokio::sync::Notify::new());
        let handler_release = Arc::clone(&release);
        let handler: TransportFn = Arc::new(move |request| {
            let release = Arc::clone(&handler_release);
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "partial".to_owned(),
                });
                release.notified().await;
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "cancel then done".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        for _ in 0..100 {
            if harness
                .sink
                .events()
                .iter()
                .any(|event| matches!(event, PromptEvent::Delta { .. }))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        assert!(harness.coordinator.cancel_prompt(None).await);
        assert!(!harness.coordinator.cancel_prompt(None).await);
        release.notify_one();
        harness.wait_until_idle().await;

        let events = harness.sink.events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, PromptEvent::Cancelled { .. }))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, PromptEvent::Done { .. }))
                .count(),
            0
        );

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .find(|entry| entry.role == crate::protocol::MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(
            assistant.status,
            crate::protocol::MessageStatus::Interrupted
        );

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn shutdown_interrupts_an_in_flight_prompt_and_writes_nothing_after_the_flush() {
        let started = Arc::new(tokio::sync::Notify::new());
        let handler_started = Arc::clone(&started);
        let handler: TransportFn = Arc::new(move |request| {
            let started = Arc::clone(&handler_started);
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "partial before quit".to_owned(),
                });
                started.notify_one();
                request.cancel.cancelled().await;
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "quit mid-stream".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        started.notified().await;

        harness.coordinator.shutdown().await.expect("shutdown");
        harness.wait_until_idle().await;

        let path = crate::storage::history::HistoryStore::new(harness.directory.join("history"))
            .session_path(&harness.session_id);
        let before = std::fs::read(&path).expect("read after flush");

        tokio::time::sleep(Duration::from_millis(80)).await;
        let after = std::fs::read(&path).expect("read later");
        assert_eq!(before, after, "no write may happen after the final flush");

        let persisted: serde_json::Value = serde_json::from_slice(&after).expect("json");
        let messages = persisted["messages"].as_array().expect("messages");
        let assistant = messages
            .iter()
            .find(|entry| entry["role"] == "assistant")
            .expect("assistant");
        assert_eq!(assistant["status"], "interrupted");
        assert_eq!(assistant["content"], "partial before quit");

        let _ = std::fs::remove_dir_all(&harness.directory);
    }
    #[tokio::test]
    async fn coalesces_many_deltas_into_ordered_content() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                for index in 0..500 {
                    (request.emit)(PromptEvent::Delta {
                        request_id: request.request_id.clone(),
                        content: format!("{index},"),
                    });
                }
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "stream".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        harness.wait_until_idle().await;

        let expected: String = (0..500).map(|index| format!("{index},")).collect();
        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .find(|entry| entry.role == crate::protocol::MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(assistant.content, expected);

        let forwarded: String = harness
            .sink
            .events()
            .iter()
            .filter_map(|event| match event {
                PromptEvent::Delta { content, .. } => Some(content.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(forwarded, expected, "forwarded deltas keep arrival order");
        assert!(
            harness
                .sink
                .events()
                .iter()
                .filter(|event| matches!(event, PromptEvent::Delta { .. }))
                .count()
                < 500,
            "deltas are coalesced instead of forwarded one per frame"
        );

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn rejects_a_prompt_line_over_the_server_limit_before_persisting() {
        let calls = Arc::new(AtomicUsize::new(0));
        let handler_calls = Arc::clone(&calls);
        let handler: TransportFn = Arc::new(move |_request| {
            handler_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {})
        });
        let harness = Harness::new(handler).await;

        let too_long = "a".repeat(70_000);
        let error = harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: too_long,
                attachments: Vec::new(),
            })
            .await
            .expect_err("the prompt line is too long");

        assert_eq!(error.code, ErrorCode::Configuration);
        assert!(error.message.contains("65536"), "{}", error.message);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let snapshot = harness
            .sessions
            .get_active_snapshot()
            .await
            .expect("snapshot");
        assert!(snapshot.messages.is_empty());
    }

    #[tokio::test]
    async fn measures_the_prompt_limit_in_encoded_bytes_not_characters() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let harness = Harness::new(handler).await;

        let multibyte = "é".repeat(40_000);
        assert!(multibyte.chars().count() < MAX_PROMPT_LINE_BYTES);
        assert!(multibyte.len() > MAX_PROMPT_LINE_BYTES);
        let error = harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: multibyte,
                attachments: Vec::new(),
            })
            .await
            .expect_err("multibyte text exceeds the byte limit");
        assert_eq!(error.code, ErrorCode::Configuration);
    }

    #[tokio::test]
    async fn accepts_a_prompt_line_at_the_exact_limit() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let harness = Harness::new(handler).await;

        let overhead = serialize_prompt(&harness.session_id, "", &[]).len();
        let text = "a".repeat(MAX_PROMPT_LINE_BYTES - overhead);
        assert_eq!(
            serialize_prompt(&harness.session_id, &text, &[]).len(),
            MAX_PROMPT_LINE_BYTES
        );
        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text,
                attachments: Vec::new(),
            })
            .await
            .expect("the exact boundary is accepted");
        harness.wait_until_idle().await;
    }

    #[tokio::test]
    async fn counts_attachment_metadata_against_the_prompt_limit() {
        let handler: TransportFn = Arc::new(|_request| Box::pin(async move {}));
        let harness = Harness::new(handler).await;
        let attachment = AttachmentPayload {
            id: "a".repeat(64),
            kind: AttachmentKind::File,
            name: "n".repeat(255),
            mime: "application/pdf".to_owned(),
            size: 1,
            data: "AA==".to_owned(),
        };
        let overhead = serialize_prompt(&harness.session_id, "", &[]).len();
        let text = "a".repeat(MAX_PROMPT_LINE_BYTES - overhead);

        let error = harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text,
                attachments: vec![attachment],
            })
            .await
            .expect_err("metadata pushes the line over the limit");
        assert_eq!(error.code, ErrorCode::Configuration);
    }

    #[tokio::test]
    async fn a_response_over_the_byte_cap_becomes_a_protocol_error() {
        let chunk = "x".repeat(1024 * 1024);
        let handler_chunk = chunk.clone();
        let handler: TransportFn = Arc::new(move |request| {
            let chunk = handler_chunk.clone();
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                for _ in 0..(MAX_RESPONSE_BYTES / chunk.len() + 2) {
                    if request.cancel.is_cancelled() {
                        return;
                    }
                    (request.emit)(PromptEvent::Delta {
                        request_id: request.request_id.clone(),
                        content: chunk.clone(),
                    });
                }
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "overflow".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        harness.wait_until_idle().await;

        let events = harness.sink.events();
        let kinds: Vec<&str> = events
            .iter()
            .map(|event| match event {
                PromptEvent::Start { .. } => "start",
                PromptEvent::Delta { .. } => "delta",
                PromptEvent::Tool { .. } => "tool",
                PromptEvent::ToolWait { .. } => "tool_wait",
                PromptEvent::ToolResult { .. } => "tool_result",
                PromptEvent::Done { .. } => "done",
                PromptEvent::Cancelled { .. } => "cancelled",
                PromptEvent::FileRef { .. } => "file_ref",

                PromptEvent::Error { .. } => "error",
            })
            .collect();
        let error = events
            .iter()
            .find(|event| matches!(event, PromptEvent::Error { .. }))
            .unwrap_or_else(|| panic!("expected a protocol error, saw {kinds:?}"));
        match error {
            PromptEvent::Error { code, message, .. } => {
                assert_eq!(*code, ErrorCode::Protocol);
                assert!(
                    message.contains("byte limit"),
                    "unexpected overflow message: {message}"
                );
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, PromptEvent::Done { .. })),
            "an overflowed response must not complete"
        );

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        // The user message records the failure; any assistant message that exists must
        // also be failed, and the request must not complete.
        let user = snapshot
            .messages
            .iter()
            .find(|entry| entry.role == crate::protocol::MessageRole::User)
            .expect("user");
        assert_eq!(user.status, crate::protocol::MessageStatus::Failed);
        assert_eq!(
            user.error.as_ref().map(|error| error.code.as_str()),
            Some("protocol")
        );
        for assistant in snapshot
            .messages
            .iter()
            .filter(|entry| entry.role == crate::protocol::MessageRole::Assistant)
        {
            assert_eq!(assistant.status, crate::protocol::MessageStatus::Failed);
        }

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn overflow_cancels_a_transport_that_keeps_streaming() {
        let cancelled = Arc::new(AtomicUsize::new(0));
        let handler_cancelled = Arc::clone(&cancelled);
        let handler: TransportFn = Arc::new(move |request| {
            let cancelled = Arc::clone(&handler_cancelled);
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                let chunk = "x".repeat(1024 * 1024);
                loop {
                    if request.cancel.is_cancelled() {
                        cancelled.fetch_add(1, Ordering::SeqCst);
                        return;
                    }
                    (request.emit)(PromptEvent::Delta {
                        request_id: request.request_id.clone(),
                        content: chunk.clone(),
                    });
                    tokio::task::yield_now().await;
                }
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "overflow".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        tokio::time::timeout(Duration::from_secs(5), harness.wait_until_idle())
            .await
            .expect("the overflow must stop the transport");
        for _ in 0..200 {
            if cancelled.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(cancelled.load(Ordering::SeqCst), 1);

        let errors = harness
            .sink
            .events()
            .into_iter()
            .filter(|event| matches!(event, PromptEvent::Error { .. }))
            .count();
        assert_eq!(errors, 1);
        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn cancellation_mid_stream_keeps_the_text_already_buffered() {
        let release = Arc::new(tokio::sync::Notify::new());
        let handler_release = Arc::clone(&release);
        let handler: TransportFn = Arc::new(move |request| {
            let release = Arc::clone(&handler_release);
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                for _ in 0..40 {
                    (request.emit)(PromptEvent::Delta {
                        request_id: request.request_id.clone(),
                        content: "ab".to_owned(),
                    });
                }
                release.notified().await;
                request.cancel.cancelled().await;
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "cancel me".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(harness.coordinator.cancel_prompt(None).await);
        release.notify_one();
        harness.wait_until_idle().await;

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .find(|entry| entry.role == crate::protocol::MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(
            assistant.status,
            crate::protocol::MessageStatus::Interrupted
        );
        assert!(
            !assistant.content.is_empty() && assistant.content.len() % 2 == 0,
            "buffered text is preserved: {:?}",
            assistant.content
        );

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    struct ToolProbeSink {
        sessions: SessionStore,
        session_id: String,
        prompt_events: StdMutex<Vec<PromptEvent>>,
        tool_snapshot: tokio::sync::mpsc::UnboundedSender<Vec<ToolCall>>,
    }

    impl EventSink for ToolProbeSink {
        fn prompt_event(&self, event: PromptEvent) {
            self.prompt_events
                .lock()
                .expect("events lock")
                .push(event.clone());
            if matches!(event, PromptEvent::Tool { .. }) {
                let sessions = self.sessions.clone();
                let session_id = self.session_id.clone();
                let sender = self.tool_snapshot.clone();
                tokio::spawn(async move {
                    let snapshot = sessions.get_snapshot(&session_id).await.expect("snapshot");
                    let calls = snapshot
                        .messages
                        .iter()
                        .find(|message| message.role == MessageRole::Assistant)
                        .and_then(|message| message.tool_calls.clone())
                        .unwrap_or_default();
                    let _ = sender.send(calls);
                });
            }
        }

        fn connection_status(&self, _status: ConnectionStatus) {}

        fn history_changed(&self) {}

        fn notice(&self, _notice: AppNotice) {}

        fn updater_state(&self, _state: crate::updater::UpdaterState) {}

        fn download_state(&self, _state: crate::downloads::DownloadState) {}
    }

    #[tokio::test]
    async fn persists_a_tool_call_before_emitting_the_tool_event() {
        let directory = tempfile::tempdir().expect("temp dir").keep();
        let sessions = SessionStore::new(
            HistoryStore::new(directory.join("history")),
            SessionStoreOptions {
                debounce: Duration::from_millis(5),
                ..Default::default()
            },
        );
        sessions.initialize().await.expect("initialize");
        let session_id = sessions
            .get_active_session_id()
            .await
            .expect("active session");

        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let sink = Arc::new(ToolProbeSink {
            sessions: sessions.clone(),
            session_id: session_id.clone(),
            prompt_events: StdMutex::new(Vec::new()),
            tool_snapshot: sender,
        });
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "line\n".to_owned(),
                });
                (request.emit)(PromptEvent::Tool {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    id: Some("call-1".to_owned()),
                    name: "search".to_owned(),
                    arguments: serde_json::json!({ "query": "docs" }),
                    truncated: false,
                    line_index: 0,
                    content_offset: None,
                    ui: None,
                    ui_request_id: None,
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let coordinator = PromptCoordinator::new(
            Arc::new(FakeTransport {
                handler,
                support: Ok(true),
            }),
            sessions.clone(),
            sink.clone(),
            Some(Arc::new(|| "request-1".to_owned())),
        );

        coordinator
            .send_prompt(PromptSubmission {
                session_id: session_id.clone(),
                text: "use a tool".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        for _ in 0..200 {
            if !coordinator.is_busy().await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let calls = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .expect("the tool probe must observe the emitted event")
            .expect("probe channel");
        assert_eq!(
            calls.len(),
            1,
            "the tool call must already be stored when the event is emitted"
        );
        assert_eq!(calls[0].name, "search");
        assert_eq!(calls[0].line_index, 0);

        let events = sink.prompt_events.lock().expect("events lock").clone();
        assert_eq!(event_types(&events), vec!["start", "delta", "tool", "done"]);

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn forwards_tool_events_between_buffered_deltas_in_order() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "before\n".to_owned(),
                });
                (request.emit)(PromptEvent::Tool {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    id: Some("call-1".to_owned()),
                    name: "search".to_owned(),
                    arguments: serde_json::json!({ "query": "docs" }),
                    truncated: true,
                    line_index: 1,
                    content_offset: None,
                    ui: None,
                    ui_request_id: None,
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "after\n".to_owned(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "use a tool".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        harness.wait_until_idle().await;

        let events = harness.sink.events();
        assert_eq!(
            event_types(&events),
            vec!["start", "delta", "tool", "delta", "done"]
        );
        let tool = events
            .iter()
            .find(|event| matches!(event, PromptEvent::Tool { .. }))
            .expect("tool event");
        match tool {
            PromptEvent::Tool {
                id,
                name,
                arguments,
                truncated,
                line_index,
                ..
            } => {
                assert_eq!(id.as_deref(), Some("call-1"));
                assert_eq!(name, "search");
                assert_eq!(arguments["query"], "docs");
                assert!(*truncated);
                assert_eq!(*line_index, 1);
            }
            other => panic!("unexpected event: {other:?}"),
        }

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .find(|entry| entry.role == MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(assistant.content, "before\nafter\n");
        let calls = assistant.tool_calls.as_ref().expect("tool calls");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "search");
        assert_eq!(calls[0].line_index, 1);

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn stores_one_tool_call_and_keeps_terminal_metadata() {
        let metadata: ResponseMetadata = serde_json::from_value(serde_json::json!({
            "schema": 1,
            "generated_at": "2026-11-21T12:00:00.000Z",
            "latency_ms": 812,
            "model": "gpt-5.1"
        }))
        .expect("metadata");
        let emitted_metadata = metadata.clone();
        let handler: TransportFn = Arc::new(move |request| {
            let metadata = emitted_metadata.clone();
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Tool {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    id: Some("call-1".to_owned()),
                    name: "search".to_owned(),
                    arguments: serde_json::json!({ "query": "docs" }),
                    truncated: false,
                    line_index: 0,
                    content_offset: None,
                    ui: None,
                    ui_request_id: None,
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "searching the docs\n".to_owned(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: Some(Box::new(metadata)),
                });
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "use a tool".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        harness.wait_until_idle().await;

        assert_eq!(
            event_types(&harness.sink.events()),
            vec!["start", "tool", "delta", "done"]
        );

        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .find(|entry| entry.role == MessageRole::Assistant)
            .expect("assistant");
        assert_eq!(assistant.status, crate::protocol::MessageStatus::Complete);
        assert_eq!(assistant.content, "searching the docs\n");
        assert_eq!(assistant.metadata, Some(metadata));
        let calls = assistant.tool_calls.as_ref().expect("tool calls");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id.as_deref(), Some("call-1"));
        assert_eq!(calls[0].name, "search");
        assert_eq!(calls[0].line_index, 0);

        let _ = std::fs::remove_dir_all(&harness.directory);
    }

    #[tokio::test]
    async fn ignores_a_tool_event_before_the_assistant_message_exists() {
        let handler: TransportFn = Arc::new(|request| {
            Box::pin(async move {
                (request.emit)(PromptEvent::Tool {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    id: None,
                    name: "search".to_owned(),
                    arguments: serde_json::json!({ "query": "docs" }),
                    truncated: false,
                    line_index: 0,
                    content_offset: None,
                    ui: None,
                    ui_request_id: None,
                });
                (request.emit)(PromptEvent::Start {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Delta {
                    request_id: request.request_id.clone(),
                    content: "ok\n".to_owned(),
                });
                (request.emit)(PromptEvent::Done {
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let harness = Harness::new(handler).await;

        harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "use a tool".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt");
        harness.wait_until_idle().await;

        assert_eq!(
            event_types(&harness.sink.events()),
            vec!["start", "delta", "done"]
        );
        let snapshot = harness
            .sessions
            .get_snapshot(&harness.session_id)
            .await
            .expect("snapshot");
        let assistant = snapshot
            .messages
            .iter()
            .find(|entry| entry.role == MessageRole::Assistant)
            .expect("assistant");
        assert!(assistant.tool_calls.is_none());

        let _ = std::fs::remove_dir_all(&harness.directory);
    }
    #[tokio::test]
    async fn writes_one_correlated_ui_response_and_ignores_duplicates() {
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let seen_by_transport = Arc::clone(&seen);
        let handler: TransportFn = Arc::new(move |request| {
            let seen = Arc::clone(&seen_by_transport);
            Box::pin(async move {
                (request.emit)(PromptEvent::Start {
                    request_id: "request-1".to_owned(),
                    session_id: request.session_id.clone(),
                });
                (request.emit)(PromptEvent::Tool {
                    request_id: "request-1".to_owned(),
                    session_id: request.session_id.clone(),
                    id: Some("call-1".to_owned()),
                    name: "prompt_user".to_owned(),
                    arguments: serde_json::json!({ "question": "Continue?" }),
                    truncated: false,
                    line_index: -1,
                    content_offset: None,
                    ui: Some(UiToolMetadata {
                        mode: UiToolMode::PromptUser,
                        title: None,
                        display: None,
                    }),
                    ui_request_id: Some("ui-1".to_owned()),
                });
                (request.emit)(PromptEvent::ToolWait {
                    request_id: "request-1".to_owned(),
                    session_id: request.session_id.clone(),
                    ui_request_id: "ui-1".to_owned(),
                    tool_call_id: "call-1".to_owned(),
                    response_type: UiResponseType::Answer,
                });
                let mut control = request.control;
                let frame = control.recv().await.expect("control frame");
                seen.lock().expect("seen lock").push(frame);
                (request.emit)(PromptEvent::ToolResult {
                    request_id: "request-1".to_owned(),
                    session_id: request.session_id.clone(),
                    ui_request_id: "ui-1".to_owned(),
                    tool_call_id: "call-1".to_owned(),
                    result: None,
                });
                (request.emit)(PromptEvent::Done {
                    request_id: "request-1".to_owned(),
                    session_id: request.session_id.clone(),
                    metadata: None,
                });
            })
        });
        let harness = Harness::new(handler).await;
        let request = harness
            .coordinator
            .send_prompt(PromptSubmission {
                session_id: harness.session_id.clone(),
                text: "Ask me".to_owned(),
                attachments: Vec::new(),
            })
            .await
            .expect("prompt accepted");
        assert_eq!(request.request_id, "request-1");

        for _ in 0..200 {
            if harness
                .sink
                .events()
                .iter()
                .any(|event| matches!(event, PromptEvent::ToolWait { .. }))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        assert!(harness
            .coordinator
            .respond_to_prompt(
                "ui-1",
                "call-1",
                UiResponseType::Answer,
                serde_json::json!({ "value": "yes" }),
            )
            .await
            .expect("response accepted"));
        assert!(!harness
            .coordinator
            .respond_to_prompt(
                "ui-1",
                "call-1",
                UiResponseType::Answer,
                serde_json::json!({ "value": "again" }),
            )
            .await
            .expect("duplicate ignored"));
        assert!(!harness
            .coordinator
            .respond_to_prompt(
                "other",
                "call-1",
                UiResponseType::Answer,
                serde_json::json!({ "value": "stale" }),
            )
            .await
            .expect("stale ignored"));

        harness.wait_until_idle().await;
        let frames = seen.lock().expect("seen lock");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].request_id, "ui-1");
        assert_eq!(frames[0].tool_call_id, "call-1");
        assert_eq!(frames[0].response_type, UiResponseType::Answer);
        assert_eq!(frames[0].payload, serde_json::json!({ "value": "yes" }));
        assert_eq!(
            event_types(&harness.sink.events()),
            vec!["start", "tool", "tool_wait", "tool_result", "done"]
        );
    }
}
