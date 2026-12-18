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
async fn persists_file_ref_previews_and_drops_invalid_stored_previews() {
    let harness = harness(5);
    harness.store.initialize().await.expect("initialize");
    let session_id = harness.store.get_active_session_id().await.expect("active");
    harness
        .store
        .append_user_message(&session_id, "send photo", &[])
        .await
        .expect("user");
    let assistant = harness
        .store
        .begin_assistant_message(&session_id)
        .await
        .expect("assistant");
    let valid_preview = "/9j/AA==".to_owned();
    harness
        .store
        .append_file_ref(
            &session_id,
            &assistant.id,
            crate::protocol::StoredFileRef {
                id: "file-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                name: "photo.png".to_owned(),
                mime: "image/png".to_owned(),
                size: 4096,
                preview: Some(valid_preview.clone()),
            },
        )
        .await;
    harness.store.flush(&session_id).await.expect("flush");

    let reopened = reopen(&harness.directory).await;
    let snapshot = reopened.get_snapshot(&session_id).await.expect("snapshot");
    let files = snapshot
        .messages
        .iter()
        .find(|message| message.id == assistant.id)
        .expect("assistant")
        .files
        .clone()
        .expect("files");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].preview.as_deref(), Some(valid_preview.as_str()));

    let path = HistoryStore::new(harness.directory.join("history")).session_path(&session_id);
    let mut raw: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
    let assistant_raw = raw["messages"]
        .as_array_mut()
        .expect("messages")
        .iter_mut()
        .find(|message| message["id"] == assistant.id)
        .expect("assistant raw");
    let stored_files = assistant_raw["files"].as_array_mut().expect("files");
    stored_files[0]["preview"] = serde_json::json!("not base64!");
    stored_files.push(serde_json::json!({
        "id": "file-2",
        "toolCallId": "call-2",
        "name": "legacy.jpg",
        "mime": "image/jpeg",
        "size": 2048,
    }));
    stored_files.push(serde_json::json!({
        "id": "file-3",
        "toolCallId": "call-3",
        "name": "typed.png",
        "mime": "image/png",
        "size": 1024,
        "preview": 7,
    }));
    stored_files.push(serde_json::json!({
        "id": "file-4",
        "toolCallId": "call-4",
        "name": "valid.jpg",
        "mime": "image/jpeg",
        "size": 1024,
        "preview": "/9j/AA==",
    }));
    fs::write(&path, raw.to_string()).expect("write");

    let reloaded = reopen(&harness.directory).await;
    let snapshot = reloaded.get_snapshot(&session_id).await.expect("reloaded");
    let files = snapshot
        .messages
        .iter()
        .find(|message| message.id == assistant.id)
        .expect("assistant")
        .files
        .clone()
        .expect("files");
    assert_eq!(
        files
            .iter()
            .map(|file| file.id.as_str())
            .collect::<Vec<_>>(),
        vec!["file-1", "file-2", "file-3", "file-4"]
    );
    assert!(files[0].preview.is_none());
    assert!(files[1].preview.is_none());
    assert!(files[2].preview.is_none());
    assert_eq!(files[3].preview.as_deref(), Some("/9j/AA=="));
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

    let raw: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(history.session_path(&session_id)).expect("read"))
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

/// A corrupt transcript that cannot be moved aside must stay untouched and the
/// session must refuse to save over it.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_preservation_keeps_the_corrupt_transcript_and_refuses_to_save() {
    use std::os::unix::fs::PermissionsExt;

    let harness = harness(5);
    harness.store.initialize().await.expect("initialize");
    let session_id = harness.store.get_active_session_id().await.expect("active");
    harness
        .store
        .append_user_message(&session_id, "before", &[])
        .await
        .expect("append");
    harness.store.flush(&session_id).await.expect("flush");

    let history_dir = harness.directory.join("history");
    let path = history_dir.join(format!("{session_id}.json"));
    let corrupt = b"{\"version\":1,\"messages\":[".to_vec();
    std::fs::write(&path, &corrupt).expect("corrupt transcript");
    std::fs::set_permissions(&history_dir, std::fs::Permissions::from_mode(0o500))
        .expect("read-only directory");

    let store = SessionStore::new(
        HistoryStore::new(history_dir.clone()),
        SessionStoreOptions {
            debounce: Duration::from_millis(5),
            ..Default::default()
        },
    );
    store.initialize().await.expect("initialize");
    let _ = store.get_snapshot(&session_id).await.expect("snapshot");

    let append = store.append_user_message(&session_id, "after", &[]).await;
    let flush = store.flush(&session_id).await;
    assert!(
        append.is_err() || flush.is_err(),
        "saving over an unpreserved transcript must fail"
    );
    let warning = store.get_warnings().await.join(" ");
    assert!(warning.contains("preserved"), "warning was: {warning}");
    assert_eq!(
        std::fs::read(&path).expect("transcript"),
        corrupt,
        "the original bytes must survive a failed preservation"
    );

    std::fs::set_permissions(&history_dir, std::fs::Permissions::from_mode(0o700))
        .expect("restore permissions");
}

/// Measurement harness: a streamed turn appends deltas and schedules a save per
/// delta; the printed spawn count is what 4.4 must make constant.
#[tokio::test]
async fn measures_save_timer_spawns_for_a_streamed_turn() {
    let harness = harness(20);
    harness.store.initialize().await.expect("initialize");
    let session_id = harness.store.get_active_session_id().await.expect("active");
    harness
        .store
        .append_user_message(&session_id, "hi", &[])
        .await
        .expect("append");
    harness.store.flush(&session_id).await.expect("flush");

    let before = harness.store.save_timer_spawns().await;
    let assistant = harness
        .store
        .begin_assistant_message(&session_id)
        .await
        .expect("assistant");
    for index in 0..200 {
        harness
            .store
            .append_delta(&session_id, &assistant.id, &format!("token {index} "))
            .await;
    }
    let spawns = harness.store.save_timer_spawns().await - before;
    println!("arm_save_timer spawns for a 200-delta turn in one session: {spawns}");
    assert_eq!(spawns, 1, "one debounce task serves the whole turn");

    harness.store.flush(&session_id).await.expect("flush");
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
    let persisted = HistoryStore::new(harness.directory.join("history")).load_session(&session_id);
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
