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
    serialize_prompt, serialize_prompt_with_tickets, serialize_ui_response, AttachmentPayload,
    AttachmentTickets, PromptEvent, PromptSubmissionResult, ServerFeatures, StoredFileRef,
    ToolCall, UiResponseFrame, UiResponseType, MAX_PROMPT_LINE_BYTES,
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
    fn prepare_blob_uploads<'a>(
        &'a self,
        request_id: &'a str,
        attachments: &'a [AttachmentPayload],
        blobs_node_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<AttachmentTickets, AppError>> + Send + 'a>> {
        let _ = (request_id, attachments, blobs_node_id);
        Box::pin(async { Ok(AttachmentTickets::new()) })
    }
    fn cleanup_blob_uploads<'a>(
        &'a self,
        request_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        let _ = request_id;
        Box::pin(async {})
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

    fn prepare_blob_uploads<'a>(
        &'a self,
        request_id: &'a str,
        attachments: &'a [AttachmentPayload],
        blobs_node_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<AttachmentTickets, AppError>> + Send + 'a>> {
        Box::pin(IrohClient::prepare_blob_uploads(
            self,
            request_id,
            attachments,
            blobs_node_id,
        ))
    }

    fn cleanup_blob_uploads<'a>(
        &'a self,
        request_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(IrohClient::cleanup_blob_uploads(self, request_id))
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
        if !input.attachments.is_empty()
            && !features
                .as_ref()
                .is_some_and(|features| features.attachments)
        {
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

        let mut blob_tickets = AttachmentTickets::new();
        let blobs_node_id = features.as_ref().and_then(|features| {
            features
                .blobs_in
                .then(|| features.blobs_node_id.clone())
                .flatten()
        });
        if let (false, Some(blobs_node_id)) = (input.attachments.is_empty(), blobs_node_id) {
            match self
                .client
                .prepare_blob_uploads(&request.request_id, &input.attachments, &blobs_node_id)
                .await
            {
                Ok(tickets) if !tickets.is_empty() => {
                    let enriched = serialize_prompt_with_tickets(
                        &request.session_id,
                        &input.text,
                        &input.attachments,
                        &tickets,
                    );
                    if enriched.len() > MAX_PROMPT_LINE_BYTES {
                        self.client.cleanup_blob_uploads(&request.request_id).await;
                        release_request(&self.active, &request).await;
                        return Err(AppError::configuration(format!(
                            "The prompt exceeds the server's {MAX_PROMPT_LINE_BYTES}-byte line limit. Shorten the message or its attachment metadata and try again."
                        )));
                    }
                    blob_tickets = tickets;
                }
                Ok(_) => {}
                Err(_) => {
                    self.client.cleanup_blob_uploads(&request.request_id).await;
                }
            }
        }
        if request.cancellation().is_cancelled() {
            self.client.cleanup_blob_uploads(&request.request_id).await;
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
            self.client.cleanup_blob_uploads(&request.request_id).await;
            release_request(&self.active, &request).await;
            return Err(error);
        }
        if request.cancellation().is_cancelled() {
            self.client.cleanup_blob_uploads(&request.request_id).await;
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
            run_prompt(PromptRun {
                client,
                sessions,
                events,
                active,
                request,
                text: input.text,
                attachments: input.attachments,
                blob_tickets,
                control: control_rx,
                downloads,
            })
            .await;
            run_tasks.lock().await.remove(&task_id);
        });
        let mut tasks = self.run_tasks.lock().await;
        tasks.retain(|_, handle| !handle.is_finished());
        tasks.insert(result.request_id.clone(), task);

        Ok(result)
    }

    /// Runs `/model <model> --provider <slug>` (with `--reasoning <mode>` when
    /// a mode is chosen) through the normal prompt stream without touching the
    /// transcript or prompt events, and returns the gateway's reply text only
    /// when the turn completes successfully.
    pub async fn select_model(
        &self,
        session_id: &str,
        model: &str,
        provider: &str,
        mode: Option<&str>,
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
        let mode_suffix = mode
            .map(|mode| format!(" --reasoning {mode}"))
            .unwrap_or_default();
        let request = PromptStreamRequest {
            request_id: (self.id_factory)(),
            session_id: session_id.to_owned(),
            text: format!("/model {model} --provider {provider}{mode_suffix}"),
            attachments: Vec::new(),
            blob_tickets: AttachmentTickets::new(),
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
        self.client.cleanup_blob_uploads(&request.request_id).await;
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

/// Everything one prompt run needs; grouped so the coordinator call stays readable.
struct PromptRun {
    client: PromptTransportRef,
    sessions: SessionStore,
    events: Arc<dyn EventSink>,
    active: Arc<Mutex<HashMap<String, Arc<TrackedRequest>>>>,
    request: Arc<TrackedRequest>,
    text: String,
    attachments: Vec<AttachmentPayload>,
    blob_tickets: AttachmentTickets,
    control: tokio::sync::mpsc::UnboundedReceiver<UiResponseFrame>,
    downloads: Option<Arc<DownloadManager>>,
}

async fn run_prompt(run: PromptRun) {
    let PromptRun {
        client,
        sessions,
        events,
        active,
        request,
        text,
        attachments,
        blob_tickets,
        control,
        downloads,
    } = run;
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
                blob_tickets,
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
                preview,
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
                    preview: preview.clone(),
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
                    preview,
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
mod tests;
