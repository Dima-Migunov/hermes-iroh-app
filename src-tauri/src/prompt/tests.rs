use super::*;
use crate::events::EventSink;
use crate::protocol::{
    serialize_attachment_frames_with_tickets, AppNotice, AttachmentKind, ConnectionStatus,
    MessageRole, PromptEvent, ResponseMetadata, ToolCall, UiResponseType, UiToolMetadata,
    UiToolMode,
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
    blobs_node_id: Option<String>,
    prepare: Option<Arc<dyn Fn(&str) -> Result<AttachmentTickets, AppError> + Send + Sync>>,
    cleanup: Option<Arc<dyn Fn(&str) + Send + Sync>>,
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
                blobs_in: self.blobs_node_id.is_some(),
                blobs_node_id: self.blobs_node_id.clone(),
                models: false,
                model_modes: false,
                session_delete: false,
                managed_files: false,
                commands: Vec::new(),
            })
        })
    }

    fn prepare_blob_uploads<'a>(
        &'a self,
        request_id: &'a str,
        _attachments: &'a [AttachmentPayload],
        _blobs_node_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<AttachmentTickets, AppError>> + Send + 'a>> {
        let result = match &self.prepare {
            Some(prepare) => prepare(request_id),
            None => Ok(AttachmentTickets::new()),
        };
        Box::pin(async move { result })
    }

    fn cleanup_blob_uploads<'a>(
        &'a self,
        request_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        if let Some(cleanup) = &self.cleanup {
            cleanup(request_id);
        }
        Box::pin(async {})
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

    async fn new_with_blobs(
        handler: TransportFn,
        blobs_node_id: Option<String>,
        prepare: Option<Arc<dyn Fn(&str) -> Result<AttachmentTickets, AppError> + Send + Sync>>,
        cleanup: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    ) -> Self {
        Self::new_with_options(handler, Ok(true), None, blobs_node_id, prepare, cleanup).await
    }

    async fn new_with(
        handler: TransportFn,
        support: Result<bool, AppError>,
        downloads: Option<Arc<DownloadManager>>,
    ) -> Self {
        Self::new_with_options(handler, support, downloads, None, None, None).await
    }

    async fn new_with_options(
        handler: TransportFn,
        support: Result<bool, AppError>,
        downloads: Option<Arc<DownloadManager>>,
        blobs_node_id: Option<String>,
        prepare: Option<Arc<dyn Fn(&str) -> Result<AttachmentTickets, AppError> + Send + Sync>>,
        cleanup: Option<Arc<dyn Fn(&str) + Send + Sync>>,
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
        let transport: PromptTransportRef = Arc::new(FakeTransport {
            handler,
            support,
            blobs_node_id,
            prepare,
            cleanup,
        });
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
        .select_model(&harness.session_id, "gpt-5.1", "openai", None)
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
async fn runs_a_model_switch_with_a_reasoning_mode() {
    let handler: TransportFn = Arc::new(|request| {
        assert_eq!(
            request.text,
            "/model gpt-5.1 --provider openai --reasoning thinking"
        );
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
        .select_model(&harness.session_id, "gpt-5.1", "openai", Some("thinking"))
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
        .select_model(&harness.session_id, "unknown", "openai", None)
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
async fn sends_blob_tickets_for_negotiated_server_without_persisting_them() {
    let node_id = iroh::SecretKey::generate().public().to_string();
    let prepared = Arc::new(StdMutex::new(Vec::new()));
    let prepared_calls = Arc::clone(&prepared);
    let prepare: Arc<dyn Fn(&str) -> Result<AttachmentTickets, AppError> + Send + Sync> =
        Arc::new(move |request_id| {
            prepared_calls
                .lock()
                .expect("prepared lock")
                .push(request_id.to_owned());
            let mut tickets = AttachmentTickets::new();
            tickets.insert(
                "attachment-1".to_owned(),
                "secret-blob-ticket-value".to_owned(),
            );
            Ok(tickets)
        });
    let received_tickets = Arc::new(StdMutex::new(None));
    let handler_tickets = Arc::clone(&received_tickets);
    let handler: TransportFn = Arc::new(move |request| {
        *handler_tickets.lock().expect("ticket lock") = Some(request.blob_tickets.clone());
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
    let harness = Harness::new_with_blobs(handler, Some(node_id), Some(prepare), None).await;
    let attachment = attachment_payload();

    harness
        .coordinator
        .send_prompt(PromptSubmission {
            session_id: harness.session_id.clone(),
            text: "blob prompt".to_owned(),
            attachments: vec![attachment.clone()],
        })
        .await
        .expect("prompt");
    harness.wait_until_idle().await;

    assert_eq!(
        prepared.lock().expect("prepared lock").as_slice(),
        &["request-1".to_owned()]
    );
    let tickets = received_tickets
        .lock()
        .expect("ticket lock")
        .clone()
        .expect("transport request");
    assert_eq!(
        tickets.get("attachment-1").map(String::as_str),
        Some("secret-blob-ticket-value")
    );

    let snapshot = harness
        .sessions
        .get_snapshot(&harness.session_id)
        .await
        .expect("snapshot");
    let stored_user = snapshot
        .messages
        .iter()
        .find(|message| message.role == MessageRole::User)
        .expect("user message");
    let persisted = serde_json::to_string(&snapshot).expect("snapshot json");
    assert!(!persisted.contains("secret-blob-ticket-value"));
    assert!(!persisted.contains("ticket"));
    assert_eq!(
        stored_user
            .attachments
            .as_ref()
            .expect("stored attachments"),
        &[crate::protocol::StoredAttachment {
            id: attachment.id.clone(),
            kind: attachment.kind,
            name: attachment.name.clone(),
            mime: attachment.mime.clone(),
            size: attachment.size,
        }]
    );
    let events = serde_json::to_string(&harness.sink.events()).expect("events json");
    assert!(!events.contains("secret-blob-ticket-value"));

    let _ = std::fs::remove_dir_all(&harness.directory);
}

#[tokio::test]
async fn falls_back_to_inline_when_blob_preparation_fails() {
    let node_id = iroh::SecretKey::generate().public().to_string();
    let prepare_calls = Arc::new(AtomicUsize::new(0));
    let prepare_counter = Arc::clone(&prepare_calls);
    let prepare: Arc<dyn Fn(&str) -> Result<AttachmentTickets, AppError> + Send + Sync> =
        Arc::new(move |_| {
            prepare_counter.fetch_add(1, Ordering::SeqCst);
            Err(AppError::internal("staging failed"))
        });
    let cleaned = Arc::new(StdMutex::new(Vec::new()));
    let cleaned_calls = Arc::clone(&cleaned);
    let cleanup: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |request_id| {
        cleaned_calls
            .lock()
            .expect("cleanup lock")
            .push(request_id.to_owned());
    });
    let received_tickets = Arc::new(StdMutex::new(None));
    let handler_tickets = Arc::clone(&received_tickets);
    let handler: TransportFn = Arc::new(move |request| {
        *handler_tickets.lock().expect("ticket lock") = Some(request.blob_tickets.clone());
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
    let harness =
        Harness::new_with_blobs(handler, Some(node_id), Some(prepare), Some(cleanup)).await;

    harness
        .coordinator
        .send_prompt(PromptSubmission {
            session_id: harness.session_id.clone(),
            text: "inline fallback".to_owned(),
            attachments: vec![attachment_payload()],
        })
        .await
        .expect("prompt");
    harness.wait_until_idle().await;

    assert_eq!(prepare_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        cleaned.lock().expect("cleanup lock").as_slice(),
        &["request-1".to_owned()]
    );
    assert!(received_tickets
        .lock()
        .expect("ticket lock")
        .as_ref()
        .expect("transport request")
        .is_empty());

    let _ = std::fs::remove_dir_all(&harness.directory);
}

#[tokio::test]
async fn skips_blob_preparation_when_server_does_not_advertise_blobs_in() {
    let prepare_calls = Arc::new(AtomicUsize::new(0));
    let prepare_counter = Arc::clone(&prepare_calls);
    let prepare: Arc<dyn Fn(&str) -> Result<AttachmentTickets, AppError> + Send + Sync> =
        Arc::new(move |_| {
            prepare_counter.fetch_add(1, Ordering::SeqCst);
            Ok(AttachmentTickets::new())
        });
    let received_tickets = Arc::new(StdMutex::new(None));
    let handler_tickets = Arc::clone(&received_tickets);
    let handler: TransportFn = Arc::new(move |request| {
        *handler_tickets.lock().expect("ticket lock") = Some(request.blob_tickets.clone());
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
    let harness = Harness::new_with_blobs(handler, None, Some(prepare), None).await;

    harness
        .coordinator
        .send_prompt(PromptSubmission {
            session_id: harness.session_id.clone(),
            text: "inline".to_owned(),
            attachments: vec![attachment_payload()],
        })
        .await
        .expect("prompt");
    harness.wait_until_idle().await;

    assert_eq!(prepare_calls.load(Ordering::SeqCst), 0);
    assert!(received_tickets
        .lock()
        .expect("ticket lock")
        .as_ref()
        .expect("transport request")
        .is_empty());

    let _ = std::fs::remove_dir_all(&harness.directory);
}

#[tokio::test]
async fn passes_mixed_blob_and_inline_attachment_metadata_to_the_transport() {
    let node_id = iroh::SecretKey::generate().public().to_string();
    let prepare: Arc<dyn Fn(&str) -> Result<AttachmentTickets, AppError> + Send + Sync> =
        Arc::new(|_| {
            let mut tickets = AttachmentTickets::new();
            tickets.insert("attachment-1".to_owned(), "ticket-one".to_owned());
            Ok(tickets)
        });
    let received = Arc::new(StdMutex::new(None));
    let handler_received = Arc::clone(&received);
    let handler: TransportFn = Arc::new(move |request| {
        *handler_received.lock().expect("request lock") = Some((
            request.blob_tickets.clone(),
            serialize_attachment_frames_with_tickets(&request.attachments, &request.blob_tickets),
        ));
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
    let harness = Harness::new_with_blobs(handler, Some(node_id), Some(prepare), None).await;
    let mut second = attachment_payload();
    second.id = "attachment-2".to_owned();

    harness
        .coordinator
        .send_prompt(PromptSubmission {
            session_id: harness.session_id.clone(),
            text: "mixed".to_owned(),
            attachments: vec![attachment_payload(), second],
        })
        .await
        .expect("prompt");
    harness.wait_until_idle().await;

    let (tickets, frames) = received
        .lock()
        .expect("request lock")
        .clone()
        .expect("transport request");
    assert_eq!(tickets.len(), 1);
    assert_eq!(
        tickets.get("attachment-1").map(String::as_str),
        Some("ticket-one")
    );
    assert!(frames.contains("\"id\":\"attachment-2\""));
    assert!(!frames.contains("\"id\":\"attachment-1\""));

    let _ = std::fs::remove_dir_all(&harness.directory);
}

#[tokio::test]
async fn rejects_prompt_when_ticket_metadata_exceeds_the_line_limit() {
    let node_id = iroh::SecretKey::generate().public().to_string();
    let prepare: Arc<dyn Fn(&str) -> Result<AttachmentTickets, AppError> + Send + Sync> =
        Arc::new(|_| {
            let mut tickets = AttachmentTickets::new();
            tickets.insert("attachment-1".to_owned(), "ticket-value".to_owned());
            Ok(tickets)
        });
    let cleaned = Arc::new(StdMutex::new(Vec::new()));
    let cleaned_calls = Arc::clone(&cleaned);
    let cleanup: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |request_id| {
        cleaned_calls
            .lock()
            .expect("cleanup lock")
            .push(request_id.to_owned());
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let handler_calls = Arc::clone(&calls);
    let handler: TransportFn = Arc::new(move |_request| {
        handler_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {})
    });
    let harness =
        Harness::new_with_blobs(handler, Some(node_id), Some(prepare), Some(cleanup)).await;
    let attachment = attachment_payload();
    let empty_without_attachment = serialize_prompt(&harness.session_id, "", &[]).len();
    let empty_with_attachment =
        serialize_prompt(&harness.session_id, "", std::slice::from_ref(&attachment)).len();
    assert!(empty_with_attachment > empty_without_attachment);
    let text = "a".repeat(MAX_PROMPT_LINE_BYTES - empty_with_attachment);

    let error = harness
        .coordinator
        .send_prompt(PromptSubmission {
            session_id: harness.session_id.clone(),
            text,
            attachments: vec![attachment],
        })
        .await
        .expect_err("ticket metadata pushes the line over the limit");
    assert_eq!(error.code, ErrorCode::Configuration);
    assert!(error.message.contains("65536"), "{}", error.message);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        cleaned.lock().expect("cleanup lock").as_slice(),
        &["request-1".to_owned()]
    );
    let snapshot = harness
        .sessions
        .get_snapshot(&harness.session_id)
        .await
        .expect("snapshot");
    assert!(snapshot.messages.is_empty());

    let _ = std::fs::remove_dir_all(&harness.directory);
}

#[tokio::test]
async fn cancellation_cleans_up_blob_uploads_for_the_request() {
    let node_id = iroh::SecretKey::generate().public().to_string();
    let prepare: Arc<dyn Fn(&str) -> Result<AttachmentTickets, AppError> + Send + Sync> =
        Arc::new(|_| {
            let mut tickets = AttachmentTickets::new();
            tickets.insert("attachment-1".to_owned(), "ticket-value".to_owned());
            Ok(tickets)
        });
    let cleaned = Arc::new(StdMutex::new(Vec::new()));
    let cleaned_calls = Arc::clone(&cleaned);
    let cleanup: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |request_id| {
        cleaned_calls
            .lock()
            .expect("cleanup lock")
            .push(request_id.to_owned());
    });
    let started = Arc::new(AtomicUsize::new(0));
    let handler_started = Arc::clone(&started);
    let handler: TransportFn = Arc::new(move |request| {
        handler_started.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            (request.emit)(PromptEvent::Start {
                request_id: request.request_id.clone(),
                session_id: request.session_id.clone(),
            });
            request.cancel.cancelled().await;
        })
    });
    let harness =
        Harness::new_with_blobs(handler, Some(node_id), Some(prepare), Some(cleanup)).await;

    harness
        .coordinator
        .send_prompt(PromptSubmission {
            session_id: harness.session_id.clone(),
            text: "cancel".to_owned(),
            attachments: vec![attachment_payload()],
        })
        .await
        .expect("prompt");
    for _ in 0..100 {
        if started.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(harness.coordinator.cancel_prompt(None).await);
    harness.wait_until_idle().await;

    assert_eq!(
        cleaned.lock().expect("cleanup lock").as_slice(),
        &["request-1".to_owned()]
    );

    let _ = std::fs::remove_dir_all(&harness.directory);
}

#[tokio::test]
async fn surfaces_attachment_transfer_failed_and_keeps_history_ticket_free() {
    let node_id = iroh::SecretKey::generate().public().to_string();
    let prepare: Arc<dyn Fn(&str) -> Result<AttachmentTickets, AppError> + Send + Sync> =
        Arc::new(|_| {
            let mut tickets = AttachmentTickets::new();
            tickets.insert(
                "attachment-1".to_owned(),
                "secret-blob-ticket-value".to_owned(),
            );
            Ok(tickets)
        });
    let handler: TransportFn = Arc::new(|request| {
        Box::pin(async move {
            assert_eq!(
                request.blob_tickets.get("attachment-1").map(String::as_str),
                Some("secret-blob-ticket-value")
            );
            (request.emit)(PromptEvent::Start {
                request_id: request.request_id.clone(),
                session_id: request.session_id.clone(),
            });
            (request.emit)(PromptEvent::Error {
                request_id: request.request_id,
                session_id: request.session_id,
                code: ErrorCode::Server,
                message: "attachment_transfer_failed".to_owned(),
            });
        })
    });
    let harness = Harness::new_with_blobs(handler, Some(node_id), Some(prepare), None).await;
    let attachment = attachment_payload();

    harness
        .coordinator
        .send_prompt(PromptSubmission {
            session_id: harness.session_id.clone(),
            text: "upload".to_owned(),
            attachments: vec![attachment],
        })
        .await
        .expect("prompt");
    harness.wait_until_idle().await;
    harness
        .sessions
        .flush(&harness.session_id)
        .await
        .expect("flush history");

    let events = harness.sink.events();
    let error_event = events
        .iter()
        .find(|event| matches!(event, PromptEvent::Error { .. }))
        .expect("error event");
    match error_event {
        PromptEvent::Error { code, message, .. } => {
            assert_eq!(*code, ErrorCode::Server);
            assert_eq!(message, "attachment_transfer_failed");
        }
        other => panic!("unexpected event: {other:?}"),
    }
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
    assert_eq!(user.status, crate::protocol::MessageStatus::Failed);
    assert_eq!(
        user.error.as_ref().expect("error").message,
        "attachment_transfer_failed"
    );
    let assistant = snapshot
        .messages
        .iter()
        .find(|message| message.role == MessageRole::Assistant)
        .expect("assistant message");
    assert_eq!(assistant.status, crate::protocol::MessageStatus::Failed);
    assert_eq!(
        assistant.error.as_ref().expect("error").message,
        "attachment_transfer_failed"
    );
    assert!(!harness.coordinator.is_busy().await);

    for entry in std::fs::read_dir(harness.directory.join("history"))
        .expect("history dir")
        .flatten()
    {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("history file");
        assert!(
            !text.contains("secret-blob-ticket-value"),
            "ticket leaked into {}",
            path.display()
        );
        assert!(!text.contains("\"ticket\""), "ticket field persisted");
    }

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
                preview: Some("/9j/AA==".to_owned()),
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
            preview: Some("/9j/AA==".to_owned()),
        }])
    );

    let events = harness.sink.events();
    let file_event = events
        .iter()
        .find(|event| matches!(event, PromptEvent::FileRef { .. }))
        .expect("file_ref event");
    let value = serde_json::to_value(file_event).expect("serialize");
    assert_eq!(value["preview"], "/9j/AA==");
    assert!(value.get("ticket").is_none());
    assert!(!value.to_string().contains("secret-ticket"));

    let state = downloads.state("file-1").expect("download offered");
    assert_eq!(state.status, crate::downloads::DownloadStatus::Offered);

    downloads.start("file-1").expect("start download");
    let state = downloads.state("file-1").expect("download started");
    assert!(matches!(
        state.status,
        crate::downloads::DownloadStatus::Downloading | crate::downloads::DownloadStatus::Queued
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
                preview: None,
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
            blobs_node_id: None,
            prepare: None,
            cleanup: None,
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
