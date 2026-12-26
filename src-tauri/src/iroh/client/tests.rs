use super::support::{read_prompt_line, read_prompt_line_with_remainder};
use super::*;
use crate::errors::ErrorCode;
use crate::protocol::{
    serialize_attachment_frames, serialize_prompt, ConnectionState, PromptEvent, UiResponseFrame,
    UiResponseType,
};
use base64::Engine as _;
use iroh::endpoint::{presets, RecvStream, SendStream};
use iroh_tickets::endpoint::EndpointTicket;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex as StdMutex;

async fn read_prompt_lines(recv: &mut RecvStream, count: usize) -> Vec<u8> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    while buffer.iter().filter(|byte| **byte == b'\n').count() < count {
        match recv.read(&mut chunk).await {
            Ok(Some(size)) => buffer.extend_from_slice(&chunk[..size]),
            Ok(None) | Err(_) => break,
        }
    }
    buffer
}

async fn read_prompt_bytes(recv: &mut RecvStream) -> Vec<u8> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];

    loop {
        match recv.read(&mut chunk).await {
            Ok(Some(size)) => buffer.extend_from_slice(&chunk[..size]),
            Ok(None) => break,
            Err(_) => break,
        }
    }

    buffer
}

async fn write_line(send: &mut SendStream, value: serde_json::Value) {
    let line = format!("{value}\n");
    send.write_all(line.as_bytes()).await.expect("write line");
}

async fn start_mock_server<F, Fut>(handler: F) -> (Endpoint, String)
where
    F: FnOnce(Connection, SendStream, RecvStream) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .alpns(vec![ALPN_PROTOCOL.to_vec()])
        .bind_addr("127.0.0.1:0")
        .expect("bind address")
        .bind()
        .await
        .expect("bind endpoint");
    let ticket = EndpointTicket::new(endpoint.addr()).to_string();

    let accepting = endpoint.clone();
    tokio::spawn(async move {
        let Some(incoming) = accepting.accept().await else {
            return;
        };
        let Ok(connection) = incoming.await else {
            return;
        };
        let Ok((send, recv)) = connection.accept_bi().await else {
            return;
        };
        handler(connection.clone(), send, recv).await;
        let _ = connection.closed().await;
    });

    (endpoint, ticket)
}

async fn start_mock_server_with_rounds<F, Fut>(rounds: usize, mut handler: F) -> (Endpoint, String)
where
    F: FnMut(usize, Connection, SendStream, RecvStream) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .alpns(vec![ALPN_PROTOCOL.to_vec()])
        .bind_addr("127.0.0.1:0")
        .expect("bind address")
        .bind()
        .await
        .expect("bind endpoint");
    let ticket = EndpointTicket::new(endpoint.addr()).to_string();
    let accepting = endpoint.clone();
    tokio::spawn(async move {
        for round in 0..rounds {
            let Some(incoming) = accepting.accept().await else {
                return;
            };
            let Ok(connection) = incoming.await else {
                return;
            };
            let Ok((send, recv)) = connection.accept_bi().await else {
                return;
            };
            handler(round, connection.clone(), send, recv).await;
            let _ = connection.closed().await;
        }
    });
    (endpoint, ticket)
}

async fn start_stalled_upload_server() -> (
    Endpoint,
    String,
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<Vec<u8>>,
) {
    let (prompt_tx, prompt_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let (received_tx, received_rx) = tokio::sync::oneshot::channel();
    let (server, ticket) = start_mock_server(move |_connection, mut send, mut recv| async move {
        let (line, remainder) = read_prompt_line_with_remainder(&mut recv).await;
        let _ = prompt_tx.send(());
        let _ = release_rx.await;
        let rest = read_prompt_bytes(&mut recv).await;
        let mut received = line.into_bytes();
        received.extend(remainder);
        received.extend(rest);
        let _ = received_tx.send(received);
        let _ = send.finish();
    })
    .await;
    (server, ticket, prompt_rx, release_tx, received_rx)
}

fn create_client(
    ticket: String,
    statuses: Option<Arc<StdMutex<Vec<ConnectionStatus>>>>,
) -> IrohClient {
    let config = ClientConfig {
        server_ticket: Some(ticket),
        server_node_id: None,
        relay_url: None,
    };
    let on_status = statuses.map(|statuses| {
        let callback: StatusCallback = Arc::new(move |status: ConnectionStatus| {
            statuses.lock().expect("status lock").push(status);
        });
        callback
    });

    IrohClient::new(
        SecretKey::generate(),
        Arc::new(move || config.clone()),
        on_status,
        Some(Duration::from_secs(15)),
    )
}

fn create_client_with_idle(ticket: String, idle: Duration) -> IrohClient {
    let config = ClientConfig {
        server_ticket: Some(ticket),
        server_node_id: None,
        relay_url: None,
    };
    let mut client = IrohClient::new(
        SecretKey::generate(),
        Arc::new(move || config.clone()),
        None,
        Some(Duration::from_secs(15)),
    );
    client.idle_timeout = idle;
    client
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

async fn collect_prompt(
    client: &IrohClient,
    request_id: &str,
    session_id: &str,
    text: &str,
    cancel: CancellationToken,
) -> Vec<PromptEvent> {
    collect_prompt_with_attachments(client, request_id, session_id, text, Vec::new(), cancel).await
}

async fn collect_prompt_with_attachments(
    client: &IrohClient,
    request_id: &str,
    session_id: &str,
    text: &str,
    attachments: Vec<AttachmentPayload>,
    cancel: CancellationToken,
) -> Vec<PromptEvent> {
    let events = Arc::new(StdMutex::new(Vec::new()));
    let emitted = Arc::clone(&events);
    client
        .stream_prompt(PromptStreamRequest {
            request_id: request_id.to_owned(),
            session_id: session_id.to_owned(),
            text: text.to_owned(),
            attachments,
            blob_tickets: AttachmentTickets::new(),
            emit: Arc::new(move |event| {
                emitted.lock().expect("event lock").push(event);
            }),
            cancel,
            control: tokio::sync::mpsc::unbounded_channel().1,
        })
        .await;
    let collected = events.lock().expect("event lock").clone();
    collected
}

fn large_attachment_payload() -> AttachmentPayload {
    let bytes = vec![0u8; 10 * 1024 * 1024];
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    AttachmentPayload {
        id: "large-attachment".to_owned(),
        kind: crate::protocol::AttachmentKind::File,
        name: "large.bin".to_owned(),
        mime: "application/octet-stream".to_owned(),
        size: bytes.len() as u64,
        data,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probes_attachment_support_once_per_configured_target() {
    let probes = Arc::new(AtomicUsize::new(0));
    let server_probes = Arc::clone(&probes);
    let (server, ticket) =
        start_mock_server(move |_connection, mut send, mut recv| async move {
            assert_eq!(
                read_prompt_line(&mut recv).await,
                "{\"type\":\"hello\",\"protocol\":4,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\",\"blobs-in\",\"managed-files\"]}\n"
            );
            server_probes.fetch_add(1, Ordering::SeqCst);
            write_line(
                &mut send,
                serde_json::json!({
                    "type": "hello",
                    "protocol": 4,
                    "features": ["attachments"]
                }),
            )
            .await;
            let _ = send.finish();
        })
        .await;

    let client = create_client(ticket, None);
    assert!(client.attachment_supported().await.expect("probe"));
    assert!(client.attachment_supported().await.expect("cached probe"));
    assert_eq!(probes.load(Ordering::SeqCst), 1);

    client.close().await;
    server.close().await;
}

#[test]
fn a_control_frame_flood_ends_with_one_protocol_error() {
    let mut events = Vec::new();
    {
        let mut machine =
            PromptStateMachine::new("request-1", "session-1", |event| events.push(event));
        let mut lines = vec![r#"{"type":"start","session_id":"session-1"}"#.to_owned()];
        for _ in 0..=crate::protocol::MAX_NON_DELTA_FRAMES {
            lines.push(r#"{"type":"tool","name":"x","arguments":{}}"#.to_owned());
        }
        assert!(forward_lines(&mut machine, lines).is_err());
    }
    let errors = events
        .iter()
        .filter(|event| matches!(event, PromptEvent::Error { .. }))
        .count();
    assert_eq!(errors, 1);
}

#[test]
fn parses_and_bounds_the_command_catalog() {
    let catalog = serde_json::json!([
        {
            "name": "model",
            "description": "Switch the active model",
            "category": "core",
            "argument_mode": "options",
            "args_hint": "<model>",
            "aliases": ["m", "", 5, "mdl"],
            "subcommands": ["list"]
        },
        { "name": "", "description": "empty" },
        { "name": "bad-mode", "argument_mode": "grid" },
        { "name": "too-long", "description": "x".repeat(301) },
        { "name": 42 },
        "not an object"
    ]);

    assert_eq!(
        parse_command_catalog(Some(&catalog)),
        vec![SlashCommand {
            name: "model".to_owned(),
            description: "Switch the active model".to_owned(),
            category: "core".to_owned(),
            argument_mode: Some(SlashCommandArgumentMode::Options),
            args_hint: "<model>".to_owned(),
            aliases: vec!["m".to_owned(), "mdl".to_owned()],
            subcommands: vec!["list".to_owned()],
        }]
    );

    assert!(parse_command_catalog(None).is_empty());
    assert!(parse_command_catalog(Some(&serde_json::json!({ "commands": [] }))).is_empty());
    assert!(parse_command_catalog(Some(&serde_json::json!(null))).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fetches_and_caches_the_command_catalog_once_per_configured_target() {
    let probes = Arc::new(AtomicUsize::new(0));
    let server_probes = Arc::clone(&probes);
    let (server, ticket) =
        start_mock_server(move |_connection, mut send, mut recv| async move {
            assert_eq!(
                read_prompt_line(&mut recv).await,
                "{\"type\":\"hello\",\"protocol\":4,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\",\"blobs-in\",\"managed-files\"],\"commands\":true}\n"
            );
            server_probes.fetch_add(1, Ordering::SeqCst);
            write_line(
                &mut send,
                serde_json::json!({
                    "type": "hello",
                    "protocol": 4,
                    "features": ["attachments"],
                    "commands": [{
                        "name": "model",
                        "description": "Switch the active model",
                        "category": "core",
                        "argument_mode": "options",
                        "args_hint": "<model>",
                        "aliases": ["m"]
                    }]
                }),
            )
            .await;
            let _ = send.finish();
        })
        .await;

    let client = create_client(ticket, None);
    let commands = client.server_commands().await.expect("catalog");
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].name, "model");
    assert_eq!(commands[0].aliases, vec!["m".to_owned()]);
    assert_eq!(
        client.server_commands().await.expect("cached catalog"),
        commands
    );
    assert_eq!(probes.load(Ordering::SeqCst), 1);

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clears_the_command_catalog_cache_on_restart() {
    let (server, ticket) =
        start_mock_server_with_rounds(2, |round, _connection, mut send, mut recv| async move {
            let _ = read_prompt_line(&mut recv).await;
            write_line(
                &mut send,
                serde_json::json!({
                    "type": "hello",
                    "protocol": 4,
                    "features": ["attachments"],
                    "commands": [{
                        "name": format!("command-{round}"),
                        "description": "",
                        "category": "",
                        "argument_mode": null
                    }]
                }),
            )
            .await;
            let _ = send.finish();
        })
        .await;

    let client = create_client(ticket, None);
    assert_eq!(
        client.server_commands().await.expect("before restart")[0].name,
        "command-0"
    );
    client.close().await;
    client.restart().await;
    assert_eq!(
        client.server_commands().await.expect("after restart")[0].name,
        "command-1"
    );

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fetches_the_model_catalog_for_a_session() {
    let (server, ticket) = start_mock_server(|connection, mut send, mut recv| async move {
        assert_eq!(
            read_prompt_line(&mut recv).await,
            "{\"type\":\"hello\",\"protocol\":4,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\",\"blobs-in\",\"managed-files\"]}\n"
        );
        write_line(
            &mut send,
            serde_json::json!({
                "type": "hello",
                "protocol": 4,
                "features": ["attachments", "models"]
            }),
        )
        .await;
        let _ = send.finish();

        let Ok((mut catalog_send, mut catalog_recv)) = connection.accept_bi().await else {
            return;
        };
        assert_eq!(
            read_prompt_line(&mut catalog_recv).await,
            "{\"type\":\"models\",\"session_id\":\"session-1\"}\n"
        );
        write_line(
            &mut catalog_send,
            serde_json::json!({
                "type": "models",
                "providers": [{
                    "slug": "openai",
                    "name": "OpenAI",
                    "models": ["gpt-5.1", "gpt-5.1-mini"],
                    "total_models": 2,
                    "is_current": true
                }],
                "current_model": "gpt-5.1",
                "current_provider": "openai"
            }),
        )
        .await;
        let _ = catalog_send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let catalog = client.server_models("session-1").await.expect("catalog");
    assert_eq!(catalog.providers.len(), 1);
    assert_eq!(catalog.providers[0].slug, "openai");
    assert_eq!(catalog.providers[0].models, vec!["gpt-5.1", "gpt-5.1-mini"]);
    assert_eq!(catalog.current_model, "gpt-5.1");
    assert_eq!(catalog.current_provider, "openai");

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaves_the_model_catalog_unavailable_on_an_old_server() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({
                "type": "hello",
                "protocol": 4,
                "features": ["attachments"]
            }),
        )
        .await;
        let _ = send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let error = client
        .server_models("session-1")
        .await
        .expect_err("old server");
    assert_eq!(error.code, ErrorCode::NotFound);

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_a_malformed_model_catalog_line() {
    let (server, ticket) = start_mock_server(|connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({
                "type": "hello",
                "protocol": 4,
                "features": ["models"]
            }),
        )
        .await;
        let _ = send.finish();

        let Ok((mut catalog_send, mut catalog_recv)) = connection.accept_bi().await else {
            return;
        };
        let _ = read_prompt_line(&mut catalog_recv).await;
        catalog_send.write_all(b"not-json\n").await.expect("write");
        let _ = catalog_send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let error = client
        .server_models("session-1")
        .await
        .expect_err("malformed catalog");
    assert_eq!(error.code, ErrorCode::Protocol);

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_an_old_alpn_server_with_a_paired_release_error() {
    let server = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .alpns(vec![b"iroh-channel/2".to_vec()])
        .bind_addr("127.0.0.1:0")
        .expect("bind address")
        .bind()
        .await
        .expect("old server endpoint");
    let ticket = EndpointTicket::new(server.addr()).to_string();
    let accepting = server.clone();
    tokio::spawn(async move {
        while let Some(incoming) = accepting.accept().await {
            if let Ok(connection) = incoming.await {
                connection.close(1u32.into(), b"old alpn");
            }
        }
    });

    let client = create_client(ticket, None);
    let status = client.connect().await;
    assert_eq!(status.state, ConnectionState::Error);
    let message = status.message.unwrap_or_default();
    assert!(message.contains("iroh-channel/3"), "message: {message}");
    assert!(
        message.contains("paired release"),
        "the error must name the paired-release upgrade: {message}"
    );

    let events = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(
            &events[0],
            PromptEvent::Error { code: ErrorCode::Protocol, message, .. }
                if message.contains("paired release")
        ),
        "events: {events:?}"
    );

    client.close().await;
    server.close().await;
}

#[test]
fn parses_blobs_in_and_requires_a_valid_node_id() {
    let node_id = SecretKey::generate().public().to_string();
    let advertised = parse_server_features_response(&format!(
        r#"{{"type":"hello","protocol":4,"features":["attachments","blobs-in"],"blobs_node_id":"{node_id}"}}"#
    ))
    .expect("hello");
    assert!(advertised.blobs_in);
    assert_eq!(advertised.blobs_node_id.as_deref(), Some(node_id.as_str()));

    let without_feature = parse_server_features_response(&format!(
        r#"{{"type":"hello","protocol":4,"features":["attachments"],"blobs_node_id":"{node_id}"}}"#
    ))
    .expect("hello");
    assert!(!without_feature.blobs_in);
    assert_eq!(without_feature.blobs_node_id, None);

    for malformed in [
        "abcd".to_owned(),
        "z".repeat(64),
        format!("{}0", "a".repeat(64)),
    ] {
        let invalid = parse_server_features_response(&format!(
            r#"{{"type":"hello","protocol":4,"features":["attachments","blobs-in"],"blobs_node_id":"{malformed}"}}"#
        ))
        .expect("hello");
        assert!(!invalid.blobs_in, "malformed node id must disable blobs-in");
        assert_eq!(invalid.blobs_node_id, None);
    }

    let missing = parse_server_features_response(
        r#"{"type":"hello","protocol":4,"features":["attachments","blobs-in"]}"#,
    )
    .expect("hello");
    assert!(!missing.blobs_in);
    assert_eq!(missing.blobs_node_id, None);
}

#[test]
fn parses_the_session_delete_feature() {
    let advertised = parse_server_features_response(
        r#"{"type":"hello","protocol":4,"features":["session-delete"]}"#,
    )
    .expect("hello");
    assert!(advertised.session_delete);

    let absent = parse_server_features_response(
        r#"{"type":"hello","protocol":4,"features":["attachments"]}"#,
    )
    .expect("hello");
    assert!(!absent.session_delete);

    let old = parse_server_features_response(r#"{"type":"error","message":"invalid_prompt"}"#)
        .expect("old server");
    assert!(!old.session_delete);
}

#[test]
fn parses_the_managed_files_feature() {
    let advertised = parse_server_features_response(
        r#"{"type":"hello","protocol":4,"features":["managed-files"]}"#,
    )
    .expect("hello");
    assert!(advertised.managed_files);

    let absent = parse_server_features_response(
        r#"{"type":"hello","protocol":4,"features":["attachments"]}"#,
    )
    .expect("hello");
    assert!(!absent.managed_files);

    let old = parse_server_features_response(r#"{"type":"error","message":"invalid_prompt"}"#)
        .expect("old server");
    assert!(!old.managed_files);
}

#[test]
fn parses_the_model_modes_feature() {
    let advertised = parse_server_features_response(
        r#"{"type":"hello","protocol":4,"features":["models","model_modes"]}"#,
    )
    .expect("hello");
    assert!(advertised.model_modes);

    let absent =
        parse_server_features_response(r#"{"type":"hello","protocol":4,"features":["models"]}"#)
            .expect("hello");
    assert!(!absent.model_modes);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strips_mode_fields_unless_the_hello_advertises_model_modes() {
    for (features, expect_modes) in [
        (serde_json::json!(["attachments", "models"]), false),
        (
            serde_json::json!(["attachments", "models", "model_modes"]),
            true,
        ),
    ] {
        let hello_features = features.clone();
        let (server, ticket) =
            start_mock_server(move |connection, mut send, mut recv| async move {
                let _ = read_prompt_line(&mut recv).await;
                write_line(
                    &mut send,
                    serde_json::json!({
                        "type": "hello",
                        "protocol": 4,
                        "features": hello_features
                    }),
                )
                .await;
                let _ = send.finish();

                let Ok((mut catalog_send, mut catalog_recv)) = connection.accept_bi().await else {
                    return;
                };
                let _ = read_prompt_line(&mut catalog_recv).await;
                write_line(
                    &mut catalog_send,
                    serde_json::json!({
                        "type": "models",
                        "providers": [{
                            "slug": "openai",
                            "name": "OpenAI",
                            "models": ["gpt-5.1"],
                            "modes": {"gpt-5.1": ["instant", "thinking"]},
                            "total_models": 1,
                            "is_current": true
                        }],
                        "current_model": "gpt-5.1",
                        "current_provider": "openai",
                        "current_mode": "thinking"
                    }),
                )
                .await;
                let _ = catalog_send.finish();
            })
            .await;

        let client = create_client(ticket, None);
        let catalog = client.server_models("session-1").await.expect("catalog");
        if expect_modes {
            assert_eq!(
                catalog.providers[0].modes.as_ref().expect("modes")["gpt-5.1"],
                vec!["instant", "thinking"]
            );
            assert_eq!(catalog.current_mode.as_deref(), Some("thinking"));
        } else {
            assert_eq!(catalog.providers[0].modes, None);
            assert_eq!(catalog.current_mode, None);
        }
        client.close().await;
        server.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deletes_the_agent_session_after_a_fresh_hello() {
    let (server, ticket) = start_mock_server(|connection, mut send, mut recv| async move {
        assert_eq!(
            read_prompt_line(&mut recv).await,
            "{\"type\":\"hello\",\"protocol\":4,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\",\"blobs-in\",\"managed-files\"]}\n"
        );
        write_line(
            &mut send,
            serde_json::json!({
                "type": "hello",
                "protocol": 4,
                "features": ["attachments", "session-delete"]
            }),
        )
        .await;
        let _ = send.finish();

        let Ok((mut delete_send, mut delete_recv)) = connection.accept_bi().await else {
            return;
        };
        assert_eq!(
            read_prompt_line(&mut delete_recv).await,
            "{\"type\":\"delete_session\",\"session_id\":\"session-1\"}\n"
        );
        write_line(
            &mut delete_send,
            serde_json::json!({
                "type": "delete_session",
                "session_id": "session-1",
                "deleted": true
            }),
        )
        .await;
        let _ = delete_send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    assert_eq!(
        client
            .delete_agent_session("session-1")
            .await
            .expect("delete"),
        AgentSessionDeletion::Deleted
    );

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn treats_a_missing_agent_session_as_success() {
    let (server, ticket) = start_mock_server(|connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({
                "type": "hello",
                "protocol": 4,
                "features": ["session-delete"]
            }),
        )
        .await;
        let _ = send.finish();

        let Ok((mut delete_send, mut delete_recv)) = connection.accept_bi().await else {
            return;
        };
        let _ = read_prompt_line(&mut delete_recv).await;
        write_line(
            &mut delete_send,
            serde_json::json!({
                "type": "delete_session",
                "session_id": "session-1",
                "deleted": false
            }),
        )
        .await;
        let _ = delete_send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    assert_eq!(
        client
            .delete_agent_session("session-1")
            .await
            .expect("delete"),
        AgentSessionDeletion::NotFound
    );

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_an_unsupported_agent_deletion_without_a_request() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({
                "type": "hello",
                "protocol": 4,
                "features": ["attachments"]
            }),
        )
        .await;
        let _ = send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    assert_eq!(
        client
            .delete_agent_session("session-1")
            .await
            .expect("probe"),
        AgentSessionDeletion::Unsupported
    );

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_an_old_server_as_unsupported_for_agent_deletion() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "error", "message": "invalid_prompt" }),
        )
        .await;
        let _ = send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    assert_eq!(
        client
            .delete_agent_session("session-1")
            .await
            .expect("probe"),
        AgentSessionDeletion::Unsupported
    );

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_an_unreachable_agent_deletion() {
    let unreachable =
        EndpointTicket::new(iroh::EndpointAddr::new(SecretKey::generate().public())).to_string();
    let config = ClientConfig {
        server_ticket: Some(unreachable),
        server_node_id: None,
        relay_url: None,
    };
    let client = IrohClient::new(
        SecretKey::generate(),
        Arc::new(move || config.clone()),
        None,
        Some(Duration::from_millis(200)),
    );

    assert_eq!(
        client
            .delete_agent_session("session-1")
            .await
            .expect("probe"),
        AgentSessionDeletion::Unreachable
    );

    client.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn surfaces_a_busy_agent_session_as_an_error() {
    let (server, ticket) = start_mock_server(|connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({
                "type": "hello",
                "protocol": 4,
                "features": ["session-delete"]
            }),
        )
        .await;
        let _ = send.finish();

        let Ok((mut delete_send, mut delete_recv)) = connection.accept_bi().await else {
            return;
        };
        let _ = read_prompt_line(&mut delete_recv).await;
        write_line(
            &mut delete_send,
            serde_json::json!({ "type": "error", "message": "session_busy" }),
        )
        .await;
        let _ = delete_send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let error = client
        .delete_agent_session("session-1")
        .await
        .expect_err("busy");
    assert_eq!(error.code, ErrorCode::Busy);
    assert!(error.message.contains("Hermes Agent"));

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_a_reachable_hello_refusal_as_an_error() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "error", "message": "unauthorized" }),
        )
        .await;
        let _ = send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let error = client
        .delete_agent_session("session-1")
        .await
        .expect_err("refused hello");
    assert_eq!(error.code, ErrorCode::Server);
    assert!(error.message.contains("unauthorized"));

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn times_out_a_written_agent_deletion_request() {
    let (server, ticket) = start_mock_server(|connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({
                "type": "hello",
                "protocol": 4,
                "features": ["session-delete"]
            }),
        )
        .await;
        let _ = send.finish();

        let Ok((_delete_send, mut delete_recv)) = connection.accept_bi().await else {
            return;
        };
        let _ = read_prompt_line(&mut delete_recv).await;
        std::future::pending::<()>().await;
    })
    .await;

    let mut client = create_client(ticket, None);
    client.agent_delete_timeout = Duration::from_millis(500);
    let error = client
        .delete_agent_session("session-1")
        .await
        .expect_err("no response");
    assert_eq!(error.code, ErrorCode::Timeout);

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_an_invalid_session_id_before_connecting() {
    let client = create_client("invalid-ticket".to_owned(), None);
    let error = client
        .delete_agent_session("not a session")
        .await
        .expect_err("invalid id");
    assert_eq!(error.code, ErrorCode::Configuration);

    client.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_a_connection_failure_for_the_model_catalog() {
    let unreachable =
        EndpointTicket::new(iroh::EndpointAddr::new(SecretKey::generate().public())).to_string();
    let config = ClientConfig {
        server_ticket: Some(unreachable),
        server_node_id: None,
        relay_url: None,
    };
    let client = IrohClient::new(
        SecretKey::generate(),
        Arc::new(move || config.clone()),
        None,
        Some(Duration::from_millis(200)),
    );

    let error = client
        .server_models("session-1")
        .await
        .expect_err("unreachable server");
    assert!(matches!(
        error.code,
        ErrorCode::Network | ErrorCode::Timeout | ErrorCode::ConnectionRefused
    ));

    client.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serializes_concurrent_control_streams() {
    let (server, ticket) = start_mock_server(move |connection, send, recv| async move {
        let mut hellos = 0;
        let mut current = Some((send, recv));
        for _ in 0..3 {
            let (mut send, mut recv) = match current.take() {
                Some(streams) => streams,
                None => connection.accept_bi().await.expect("control stream"),
            };
            let line = read_prompt_line(&mut recv).await;
            if line.contains("\"hello\"") {
                hellos += 1;
                assert_eq!(hellos, 1, "a second hello opened on the same connection");
                write_line(
                    &mut send,
                    serde_json::json!({
                        "type": "hello",
                        "protocol": 4,
                        "features": ["models"]
                    }),
                )
                .await;
            } else {
                write_line(
                    &mut send,
                    serde_json::json!({
                        "type": "models",
                        "providers": [],
                        "current_model": "",
                        "current_provider": ""
                    }),
                )
                .await;
            }
            let _ = send.finish();
        }
    })
    .await;

    let client = create_client(ticket, None);
    let (first, second) = tokio::join!(
        client.server_models("session-1"),
        client.server_models("session-1")
    );
    assert!(first.is_ok(), "first catalog");
    assert!(second.is_ok(), "second catalog");

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn negotiates_blobs_out_and_repeats_the_hello_after_a_reconnect() {
    let probes = Arc::new(AtomicUsize::new(0));
    let server_probes = Arc::clone(&probes);
    let (server, ticket) = start_mock_server_with_rounds(2, move |_round, _conn, mut send, mut recv| {
        let probes = Arc::clone(&server_probes);
        async move {
            assert_eq!(
                read_prompt_line(&mut recv).await,
                "{\"type\":\"hello\",\"protocol\":4,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\",\"blobs-in\",\"managed-files\"]}\n"
            );
            probes.fetch_add(1, Ordering::SeqCst);
            write_line(
                &mut send,
                serde_json::json!({
                    "type": "hello",
                    "protocol": 4,
                    "features": ["attachments", "blobs-out"]
                }),
            )
            .await;
            let _ = send.finish();
        }
    })
    .await;

    let client = create_client(ticket, None);
    let features = client.negotiate_features().await.expect("first probe");
    assert!(features.attachments);
    assert!(features.blobs_out);
    client.disconnect().await;
    assert!(
        client
            .negotiate_features()
            .await
            .expect("second probe")
            .blobs_out
    );
    assert_eq!(probes.load(Ordering::SeqCst), 2);

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn treats_invalid_prompt_as_an_old_server_and_caches_it() {
    let probes = Arc::new(AtomicUsize::new(0));
    let server_probes = Arc::clone(&probes);
    let (server, ticket) =
        start_mock_server(move |_connection, mut send, mut recv| async move {
            assert_eq!(
                read_prompt_line(&mut recv).await,
                "{\"type\":\"hello\",\"protocol\":4,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\",\"blobs-in\",\"managed-files\"]}\n"
            );
            server_probes.fetch_add(1, Ordering::SeqCst);
            write_line(
                &mut send,
                serde_json::json!({
                    "type": "error",
                    "code": "invalid_prompt",
                    "message": "Attachments require a newer server."
                }),
            )
            .await;
            let _ = send.finish();
        })
        .await;

    let client = create_client(ticket, None);
    assert!(!client.attachment_supported().await.expect("old server"));
    assert!(!client
        .attachment_supported()
        .await
        .expect("cached old server"));
    assert_eq!(probes.load(Ordering::SeqCst), 1);

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preserves_other_server_errors_from_the_probe() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({
                "type": "error",
                "code": "unauthorized",
                "message": "This node is not allowed."
            }),
        )
        .await;
        let _ = send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let error = client
        .attachment_supported()
        .await
        .expect_err("server error");
    assert_eq!(error.code, ErrorCode::Server);
    assert_eq!(error.message, "This node is not allowed.");

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn times_out_when_the_server_does_not_answer_the_probe() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = send.finish();
    })
    .await;

    let mut client = create_client(ticket, None);
    client.connect_timeout = Duration::from_millis(100);
    client.probe_timeout = Duration::from_millis(100);
    let error = client
        .attachment_supported()
        .await
        .expect_err("probe timeout");
    assert_eq!(error.code, ErrorCode::Timeout);

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnects_and_reprobes_when_the_configured_target_changes() {
    let (first_server, first_ticket) =
        start_mock_server(|_connection, mut send, mut recv| async move {
            let _ = read_prompt_line(&mut recv).await;
            write_line(
                &mut send,
                serde_json::json!({
                    "type": "hello",
                    "protocol": 4,
                    "features": ["attachments"]
                }),
            )
            .await;
            let _ = send.finish();
        })
        .await;
    let (second_server, second_ticket) =
        start_mock_server(|_connection, mut send, mut recv| async move {
            let _ = read_prompt_line(&mut recv).await;
            write_line(
                &mut send,
                serde_json::json!({
                    "type": "error",
                    "code": "invalid_prompt",
                    "message": "Attachments require a newer server."
                }),
            )
            .await;
            let _ = send.finish();
        })
        .await;

    let config = Arc::new(StdMutex::new(ClientConfig {
        server_ticket: Some(first_ticket),
        server_node_id: None,
        relay_url: None,
    }));
    let provided = Arc::clone(&config);
    let client = IrohClient::new(
        SecretKey::generate(),
        Arc::new(move || provided.lock().expect("config lock").clone()),
        None,
        Some(Duration::from_secs(15)),
    );

    assert!(client.attachment_supported().await.expect("first target"));
    *config.lock().expect("config lock") = ClientConfig {
        server_ticket: Some(second_ticket),
        server_node_id: None,
        relay_url: None,
    };
    assert!(!client.attachment_supported().await.expect("second target"));

    client.close().await;
    first_server.close().await;
    second_server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retries_a_failed_probe_after_reconnecting() {
    let (server, ticket) =
        start_mock_server_with_rounds(2, |round, _connection, mut send, mut recv| async move {
            assert_eq!(
                read_prompt_line(&mut recv).await,
                "{\"type\":\"hello\",\"protocol\":4,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\",\"blobs-in\",\"managed-files\"]}\n"
            );
            if round == 0 {
                write_line(
                    &mut send,
                    serde_json::json!({
                        "type": "error",
                        "code": "rate_limited",
                        "message": "Try again later."
                    }),
                )
                .await;
            } else {
                write_line(
                    &mut send,
                    serde_json::json!({
                        "type": "hello",
                        "protocol": 4,
                        "features": ["attachments"]
                    }),
                )
                .await;
            }
            let _ = send.finish();
        })
        .await;

    let client = create_client(ticket, None);
    let error = client
        .attachment_supported()
        .await
        .expect_err("first probe fails");
    assert_eq!(error.code, ErrorCode::Server);
    client.disconnect().await;
    assert!(client.attachment_supported().await.expect("retry succeeds"));

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clears_the_probe_cache_on_restart() {
    let (server, ticket) =
        start_mock_server_with_rounds(2, |round, _connection, mut send, mut recv| async move {
            let _ = read_prompt_line(&mut recv).await;
            if round == 0 {
                write_line(
                    &mut send,
                    serde_json::json!({
                        "type": "hello",
                        "protocol": 4,
                        "features": ["attachments"]
                    }),
                )
                .await;
            } else {
                write_line(
                    &mut send,
                    serde_json::json!({
                        "type": "error",
                        "code": "invalid_prompt",
                        "message": "Attachments require a newer server."
                    }),
                )
                .await;
            }
            let _ = send.finish();
        })
        .await;

    let client = create_client(ticket, None);
    assert!(client.attachment_supported().await.expect("before restart"));
    client.close().await;
    client.restart().await;
    assert!(!client.attachment_supported().await.expect("after restart"));

    client.close().await;
    server.close().await;
}

#[test]
fn rounds_positive_rtt_up_to_whole_milliseconds() {
    assert_eq!(duration_to_rtt_ms(Duration::ZERO), None);
    assert_eq!(duration_to_rtt_ms(Duration::from_nanos(1)), Some(1));
    assert_eq!(duration_to_rtt_ms(Duration::from_millis(42)), Some(42));
    assert_eq!(duration_to_rtt_ms(Duration::from_micros(1_001)), Some(2));
}

#[tokio::test]
async fn refresh_rtt_omits_missing_estimates() {
    let config = ClientConfig::default();
    let client = IrohClient::new(
        SecretKey::generate(),
        Arc::new(move || config.clone()),
        None,
        None,
    );
    client
        .shared
        .set_status(ConnectionStatus::connected_with_rtt(Some(42)));

    client.refresh_rtt().await;

    assert_eq!(client.get_status(), ConnectionStatus::connected());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn publishes_rtt_immediately_and_refreshes_it_from_the_supervisor() {
    let (server, ticket) = start_mock_server(|_connection, _send, _recv| async move {}).await;
    let config = ClientConfig {
        server_ticket: Some(ticket),
        server_node_id: None,
        relay_url: None,
    };
    let provider: ConfigProvider = Arc::new(move || config.clone());
    let client = Arc::new(IrohClient::new(
        SecretKey::generate(),
        Arc::clone(&provider),
        None,
        Some(Duration::from_secs(10)),
    ));
    let supervisor = crate::iroh::supervisor::ConnectionSupervisor::new(
        Arc::clone(&client),
        provider,
        crate::iroh::retry::RetryPolicy::new(
            vec![Duration::from_millis(20)],
            0.0,
            Duration::from_millis(20),
        ),
    );
    let mut statuses = client.subscribe_status();

    let status = supervisor.connect().await;
    assert_eq!(status.state, ConnectionState::Connected);
    assert!(
        status.rtt_ms.is_some(),
        "connect should publish an available RTT"
    );

    client.shared.set_status(ConnectionStatus::connected());
    statuses.borrow_and_update();

    let refreshed = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            statuses.changed().await.expect("status channel is open");
            let status = statuses.borrow_and_update().clone();
            if status.state == ConnectionState::Connected && status.rtt_ms.is_some() {
                break status;
            }
        }
    })
    .await
    .expect("the supervisor should refresh RTT on its timer");
    assert_eq!(refreshed.state, ConnectionState::Connected);
    assert!(refreshed.rtt_ms.is_some());

    supervisor.close().await;
    server.close().await;
}

#[tokio::test]
async fn disconnect_and_error_clear_rtt() {
    let config = ClientConfig::default();
    let client = IrohClient::new(
        SecretKey::generate(),
        Arc::new(move || config.clone()),
        None,
        None,
    );
    client
        .shared
        .set_status(ConnectionStatus::connected_with_rtt(Some(42)));

    client.disconnect().await;
    let disconnected = client.get_status();
    assert_eq!(disconnected.state, ConnectionState::Disconnected);
    assert_eq!(disconnected.rtt_ms, None);

    client
        .shared
        .set_status(ConnectionStatus::connected_with_rtt(Some(42)));
    client.report_automatic_retry(Duration::from_secs(1));
    let error = client.get_status();
    assert_eq!(error.state, ConnectionState::Error);
    assert_eq!(error.rtt_ms, None);
}

#[tokio::test]
async fn publishes_a_distinct_status_only_when_it_changes() {
    let config = ClientConfig::default();
    let client = IrohClient::new(
        SecretKey::generate(),
        Arc::new(move || config.clone()),
        None,
        None,
    );
    let mut statuses = client.subscribe_status();

    assert!(!statuses.has_changed().expect("watch is open"));
    client.shared.set_status(ConnectionStatus::connecting());
    assert!(statuses.has_changed().expect("watch is open"));
    assert_eq!(
        statuses.borrow_and_update().state,
        ConnectionState::Connecting
    );

    client.shared.set_status(ConnectionStatus::connecting());
    assert!(!statuses.has_changed().expect("watch is open"));

    client.shared.set_status(ConnectionStatus::connected());
    assert!(statuses.has_changed().expect("watch is open"));
    assert_eq!(
        statuses.borrow_and_update().state,
        ConnectionState::Connected
    );
}

#[tokio::test]
async fn appends_the_retry_sentence_to_the_current_error() {
    let config = ClientConfig::default();
    let client = IrohClient::new(
        SecretKey::generate(),
        Arc::new(move || config.clone()),
        None,
        None,
    );

    client.shared.set_status(ConnectionStatus::error(
        "The server refused the connection.",
    ));
    client.report_automatic_retry(Duration::from_secs(4));
    assert_eq!(
        client.get_status().message.as_deref(),
        Some("The server refused the connection. Retrying automatically in 4 s.")
    );

    client.report_automatic_retry(Duration::from_millis(800));
    assert_eq!(
        client.get_status().message.as_deref(),
        Some("The server refused the connection. Retrying automatically in 1 s.")
    );
}

#[tokio::test]
async fn resetting_to_disconnected_clears_the_retry_message() {
    let config = ClientConfig::default();
    let client = IrohClient::new(
        SecretKey::generate(),
        Arc::new(move || config.clone()),
        None,
        None,
    );

    client
        .shared
        .set_status(ConnectionStatus::error("The server is offline."));
    client.report_automatic_retry(Duration::from_secs(2));
    client.reset_to_disconnected();

    assert_eq!(client.get_status(), ConnectionStatus::disconnected());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sends_the_exact_prompt_line_and_receives_start_deltas_and_done() {
    let (received_tx, received_rx) = tokio::sync::oneshot::channel();
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let line = read_prompt_line(&mut recv).await;
        let _ = received_tx.send(line);
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "delta", "content": "Hel" }),
        )
        .await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "delta", "content": "lo" }),
        )
        .await;
        write_line(&mut send, serde_json::json!({ "type": "done" })).await;
        let _ = send.finish();
    })
    .await;

    let statuses = Arc::new(StdMutex::new(Vec::new()));
    let client = create_client(ticket, Some(Arc::clone(&statuses)));
    let events = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;

    assert_eq!(
        received_rx.await.expect("received prompt"),
        "{\"type\":\"prompt\",\"session_id\":\"session-1\",\"text\":\"hello\"}\n"
    );
    assert_eq!(
        event_types(&events),
        vec!["start", "delta", "delta", "done"]
    );
    let content: String = events
        .iter()
        .filter_map(|event| match event {
            PromptEvent::Delta { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(content, "Hello");

    let states: Vec<ConnectionState> = statuses
        .lock()
        .expect("status lock")
        .iter()
        .map(|status| status.state)
        .collect();
    assert_eq!(
        states,
        vec![ConnectionState::Connecting, ConnectionState::Connected]
    );

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sends_a_heartbeat_while_the_server_is_silent() {
    let (ping_tx, ping_rx) = tokio::sync::oneshot::channel();
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _prompt = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        let ping = tokio::time::timeout(Duration::from_secs(8), read_prompt_line(&mut recv))
            .await
            .expect("heartbeat line");
        let _ = ping_tx.send(ping);
        write_line(&mut send, serde_json::json!({ "type": "done" })).await;
        let _ = send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let events = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;

    assert_eq!(
        ping_rx.await.expect("heartbeat received"),
        "{\"type\":\"ping\"}\n"
    );
    assert_eq!(event_types(&events), vec!["start", "done"]);

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sends_attachment_frames_after_the_prompt_line_and_finishes() {
    let (received_tx, received_rx) = tokio::sync::oneshot::channel();
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let bytes = read_prompt_lines(&mut recv, 2).await;
        let _ = received_tx.send(bytes);
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        write_line(&mut send, serde_json::json!({ "type": "done" })).await;
        let _ = send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let attachment = crate::protocol::AttachmentPayload {
        id: "a1".to_owned(),
        kind: crate::protocol::AttachmentKind::File,
        name: "notes.pdf".to_owned(),
        mime: "application/pdf".to_owned(),
        size: 5,
        data: "aGVsbG8=".to_owned(),
    };
    let events = Arc::new(StdMutex::new(Vec::new()));
    let emitted = Arc::clone(&events);
    client
        .stream_prompt(PromptStreamRequest {
            request_id: "request-1".to_owned(),
            session_id: "session-1".to_owned(),
            text: "look".to_owned(),
            attachments: vec![attachment],
            blob_tickets: AttachmentTickets::new(),
            emit: Arc::new(move |event| {
                emitted.lock().expect("event lock").push(event);
            }),
            cancel: CancellationToken::new(),
            control: tokio::sync::mpsc::unbounded_channel().1,
        })
        .await;

    let received = String::from_utf8(received_rx.await.expect("received prompt"))
        .expect("prompt bytes are utf-8");
    assert_eq!(
        received,
        concat!(
            "{\"type\":\"prompt\",\"session_id\":\"session-1\",\"text\":\"look\",",
            "\"attachments\":[{\"id\":\"a1\",\"name\":\"notes.pdf\",",
            "\"mime\":\"application/pdf\",\"size\":5}]}\n",
            "{\"type\":\"attachment\",\"id\":\"a1\",\"data\":\"aGVsbG8=\"}\n"
        )
    );
    assert_eq!(
        event_types(&events.lock().expect("event lock")),
        vec!["start", "done"]
    );

    client.close().await;
    server.close().await;
}

async fn expect_stalled_upload_timeout(upload_timeout: Duration, idle_timeout: Duration) {
    let (server, ticket, prompt_rx, release_tx, received_rx) = start_stalled_upload_server().await;
    let mut client = create_client(ticket, None);
    client.attachment_upload_timeout = upload_timeout;
    client.attachment_chunk_idle_timeout = idle_timeout;
    let client = Arc::new(client);
    let attachment = large_attachment_payload();
    let prompt_line = serialize_prompt("session-1", "upload", &[attachment.clone()]);
    let expected_len = prompt_line.len() + serialize_attachment_frames(&[attachment.clone()]).len();
    let events = Arc::new(StdMutex::new(Vec::new()));
    let emitted = Arc::clone(&events);
    let task_client = Arc::clone(&client);
    let task = tokio::spawn(async move {
        task_client
            .stream_prompt(PromptStreamRequest {
                request_id: "request-1".to_owned(),
                session_id: "session-1".to_owned(),
                text: "upload".to_owned(),
                attachments: vec![attachment],
                blob_tickets: AttachmentTickets::new(),
                emit: Arc::new(move |event| {
                    emitted.lock().expect("event lock").push(event);
                }),
                cancel: CancellationToken::new(),
                control: tokio::sync::mpsc::unbounded_channel().1,
            })
            .await;
    });

    tokio::time::timeout(Duration::from_secs(5), prompt_rx)
        .await
        .expect("prompt line arrives")
        .expect("prompt signal");
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("upload returns")
        .expect("upload task");
    let _ = release_tx.send(());
    let received = tokio::time::timeout(Duration::from_secs(5), received_rx)
        .await
        .expect("server observes EOF")
        .expect("received bytes");

    assert!(received.starts_with(prompt_line.as_bytes()));
    assert!(
        received.len() < expected_len,
        "partial upload must be discarded"
    );
    let events = events.lock().expect("event lock");
    assert_eq!(event_types(&events), vec!["error"]);
    match &events[0] {
        PromptEvent::Error { code, message, .. } => {
            assert_eq!(*code, ErrorCode::Timeout);
            let normalized = message.to_lowercase();
            assert!(normalized.contains("attachment"));
            assert!(normalized.contains("upload"));
        }
        other => panic!("expected an upload timeout, got {other:?}"),
    }
    drop(events);

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_during_attachment_upload_discards_the_partial_stream() {
    let (server, ticket, prompt_rx, release_tx, received_rx) = start_stalled_upload_server().await;
    let client = Arc::new(create_client(ticket, None));
    let attachment = large_attachment_payload();
    let prompt_line = serialize_prompt("session-1", "upload", &[attachment.clone()]);
    let expected_len = prompt_line.len() + serialize_attachment_frames(&[attachment.clone()]).len();
    let events = Arc::new(StdMutex::new(Vec::new()));
    let emitted = Arc::clone(&events);
    let cancel = CancellationToken::new();
    let task_client = Arc::clone(&client);
    let task_cancel = cancel.clone();
    let task = tokio::spawn(async move {
        task_client
            .stream_prompt(PromptStreamRequest {
                request_id: "request-1".to_owned(),
                session_id: "session-1".to_owned(),
                text: "upload".to_owned(),
                attachments: vec![attachment],
                blob_tickets: AttachmentTickets::new(),
                emit: Arc::new(move |event| {
                    emitted.lock().expect("event lock").push(event);
                }),
                cancel: task_cancel,
                control: tokio::sync::mpsc::unbounded_channel().1,
            })
            .await;
    });

    tokio::time::timeout(Duration::from_secs(5), prompt_rx)
        .await
        .expect("prompt line arrives")
        .expect("prompt signal");
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("cancelled upload returns")
        .expect("upload task");
    let _ = release_tx.send(());
    let received = tokio::time::timeout(Duration::from_secs(5), received_rx)
        .await
        .expect("server observes EOF")
        .expect("received bytes");

    assert!(received.starts_with(prompt_line.as_bytes()));
    assert!(
        received.len() < expected_len,
        "partial upload must be discarded"
    );
    let event_types = event_types(&events.lock().expect("event lock"));
    assert!(!event_types.contains(&"done"));
    assert!(!event_types.contains(&"error"));

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn times_out_an_idle_attachment_upload() {
    expect_stalled_upload_timeout(Duration::from_secs(5), Duration::from_millis(100)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enforces_the_total_attachment_upload_deadline() {
    expect_stalled_upload_timeout(Duration::from_millis(100), Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sends_a_blob_only_prompt_without_inline_attachment_frames() {
    let (received_tx, received_rx) = tokio::sync::oneshot::channel();
    let (server, ticket) = start_mock_server(move |_connection, mut send, mut recv| async move {
        let (line, remainder) = read_prompt_line_with_remainder(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        write_line(&mut send, serde_json::json!({ "type": "done" })).await;
        let _ = send.finish();
        let rest = read_prompt_bytes(&mut recv).await;
        let _ = received_tx.send((line, remainder, rest));
    })
    .await;

    let client = create_client(ticket, None);
    let attachment = crate::protocol::AttachmentPayload {
        id: "a1".to_owned(),
        kind: crate::protocol::AttachmentKind::File,
        name: "notes.pdf".to_owned(),
        mime: "application/pdf".to_owned(),
        size: 5,
        data: "aGVsbG8=".to_owned(),
    };
    let mut blob_tickets = AttachmentTickets::new();
    blob_tickets.insert("a1".to_owned(), "blob-ticket-value".to_owned());
    let events = Arc::new(StdMutex::new(Vec::new()));
    let emitted = Arc::clone(&events);
    client
        .stream_prompt(PromptStreamRequest {
            request_id: "request-1".to_owned(),
            session_id: "session-1".to_owned(),
            text: "blob only".to_owned(),
            attachments: vec![attachment],
            blob_tickets,
            emit: Arc::new(move |event| {
                emitted.lock().expect("event lock").push(event);
            }),
            cancel: CancellationToken::new(),
            control: tokio::sync::mpsc::unbounded_channel().1,
        })
        .await;

    let (line, remainder, rest) = received_rx.await.expect("received prompt");
    let parsed: serde_json::Value = serde_json::from_str(&line).expect("prompt json");
    assert_eq!(parsed["attachments"][0]["ticket"], "blob-ticket-value");
    assert!(
        remainder.is_empty(),
        "no inline frames may follow a blob-only prompt"
    );
    assert!(rest.is_empty());
    assert_eq!(
        event_types(&events.lock().expect("event lock")),
        vec!["start", "done"]
    );

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sends_inline_frames_only_for_mixed_attachment_entries() {
    let (received_tx, received_rx) = tokio::sync::oneshot::channel();
    let (server, ticket) = start_mock_server(move |connection, mut send, mut recv| async move {
        let bytes = read_prompt_lines(&mut recv, 2).await;
        let text = String::from_utf8(bytes).expect("utf8 prompt frames");
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        write_line(&mut send, serde_json::json!({ "type": "done" })).await;
        let _ = send.finish();
        let _ = received_tx.send(text);
        let _ = connection.closed().await;
    })
    .await;

    let client = create_client(ticket, None);
    let blob = crate::protocol::AttachmentPayload {
        id: "a1".to_owned(),
        kind: crate::protocol::AttachmentKind::Image,
        name: "photo.png".to_owned(),
        mime: "image/png".to_owned(),
        size: 4,
        data: "AAECAw==".to_owned(),
    };
    let inline = crate::protocol::AttachmentPayload {
        id: "a2".to_owned(),
        kind: crate::protocol::AttachmentKind::File,
        name: "notes.txt".to_owned(),
        mime: "text/plain".to_owned(),
        size: 5,
        data: "aGVsbG8=".to_owned(),
    };
    let mut blob_tickets = AttachmentTickets::new();
    blob_tickets.insert("a1".to_owned(), "blob-ticket-value".to_owned());
    let events = Arc::new(StdMutex::new(Vec::new()));
    let emitted = Arc::clone(&events);
    client
        .stream_prompt(PromptStreamRequest {
            request_id: "request-1".to_owned(),
            session_id: "session-1".to_owned(),
            text: "mixed".to_owned(),
            attachments: vec![blob, inline],
            blob_tickets,
            emit: Arc::new(move |event| {
                emitted.lock().expect("event lock").push(event);
            }),
            cancel: CancellationToken::new(),
            control: tokio::sync::mpsc::unbounded_channel().1,
        })
        .await;

    let text = received_rx.await.expect("received prompt");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    let prompt: serde_json::Value = serde_json::from_str(lines[0]).expect("prompt json");
    assert_eq!(prompt["attachments"][0]["ticket"], "blob-ticket-value");
    assert!(prompt["attachments"][1].get("ticket").is_none());
    let inline_frame: serde_json::Value = serde_json::from_str(lines[1]).expect("inline json");
    assert_eq!(inline_frame["type"], "attachment");
    assert_eq!(inline_frame["id"], "a2");
    assert!(!text.contains("\"id\":\"a1\",\"data\""));
    assert_eq!(
        event_types(&events.lock().expect("event lock")),
        vec!["start", "done"]
    );

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn surfaces_a_server_error_message() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "error", "message": "model overloaded" }),
        )
        .await;
        let _ = send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let events = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;

    assert_eq!(event_types(&events), vec!["start", "error"]);
    assert!(matches!(
        &events[1],
        PromptEvent::Error { code: ErrorCode::Server, message, .. } if message == "model overloaded"
    ));

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_an_early_eof_with_the_allowlist_hint() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        let _ = send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let events = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;

    assert_eq!(events.len(), 1);
    match &events[0] {
        PromptEvent::Error { code, message, .. } => {
            assert_eq!(*code, ErrorCode::ConnectionClosed);
            assert!(message.contains("/iroh_allow"));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fails_the_request_on_malformed_json() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        send.write_all(b"not-json\n").await.expect("write");
        let _ = send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let events = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;

    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        PromptEvent::Error {
            code: ErrorCode::Protocol,
            ..
        }
    ));

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ignores_unknown_frames_and_stops_after_a_terminal_frame() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        write_line(&mut send, serde_json::json!({ "type": "heartbeat" })).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "delta", "content": "ok" }),
        )
        .await;
        write_line(&mut send, serde_json::json!({ "type": "done" })).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "delta", "content": "late" }),
        )
        .await;
        let _ = send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let events = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;

    assert_eq!(event_types(&events), vec!["start", "delta", "done"]);

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forwards_a_tool_frame_before_the_line_it_annotates() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        write_line(
            &mut send,
            serde_json::json!({
                "type": "tool",
                "id": "call-1",
                "name": "search",
                "arguments": { "query": "docs" },
                "truncated": true
            }),
        )
        .await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "delta", "content": "searching\n" }),
        )
        .await;
        write_line(&mut send, serde_json::json!({ "type": "done" })).await;
        let _ = send.finish();
    })
    .await;

    let client = create_client(ticket, None);
    let events = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;

    assert_eq!(event_types(&events), vec!["start", "tool", "delta", "done"]);
    match &events[1] {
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
            assert_eq!(*line_index, 0);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let content: String = events
        .iter()
        .filter_map(|event| match event {
            PromptEvent::Delta { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(content, "searching\n");

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_stops_reading_and_emits_no_error() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "delta", "content": "partial" }),
        )
        .await;
        tokio::time::sleep(Duration::from_secs(30)).await;
    })
    .await;

    let client = create_client(ticket, None);
    let cancel = CancellationToken::new();
    let cancel_task = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            cancel.cancel();
        })
    };
    let events_holder = Arc::new(StdMutex::new(Vec::new()));
    let emitted = Arc::clone(&events_holder);

    tokio::time::timeout(
        Duration::from_secs(5),
        client.stream_prompt(PromptStreamRequest {
            request_id: "request-1".to_owned(),
            session_id: "session-1".to_owned(),
            text: "hello".to_owned(),
            attachments: Vec::new(),
            blob_tickets: AttachmentTickets::new(),
            emit: Arc::new(move |event| {
                emitted.lock().expect("event lock").push(event);
            }),
            cancel,
            control: tokio::sync::mpsc::unbounded_channel().1,
        }),
    )
    .await
    .expect("stream should stop after cancellation");
    cancel_task.await.expect("cancel task");

    let events = events_holder.lock().expect("event lock").clone();
    assert_eq!(event_types(&events), vec!["start", "delta"]);

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnects_and_reconnects_after_a_closed_connection() {
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .alpns(vec![ALPN_PROTOCOL.to_vec()])
        .bind_addr("127.0.0.1:0")
        .expect("bind address")
        .bind()
        .await
        .expect("bind endpoint");
    let ticket = EndpointTicket::new(endpoint.addr()).to_string();

    let accepting = endpoint.clone();
    tokio::spawn(async move {
        let Some(incoming) = accepting.accept().await else {
            return;
        };
        let Ok(connection) = incoming.await else {
            return;
        };
        connection.close(0u32.into(), b"done");
    });

    let client = create_client(ticket, None);
    let status = client.connect().await;
    assert_eq!(status.state, ConnectionState::Connected);

    for _ in 0..100 {
        if client.get_status().state == ConnectionState::Disconnected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(client.get_status().state, ConnectionState::Disconnected);

    client.close().await;
    endpoint.close().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fails_with_a_timeout_when_the_server_goes_silent_after_start() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        tokio::time::sleep(Duration::from_secs(30)).await;
    })
    .await;

    let client = create_client_with_idle(ticket, Duration::from_millis(150));
    let events = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;

    assert_eq!(event_types(&events), vec!["start", "error"]);
    assert!(matches!(
        &events[1],
        PromptEvent::Error {
            code: ErrorCode::Timeout,
            ..
        }
    ));

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn heartbeats_do_not_extend_the_prompt_idle_deadline() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    })
    .await;

    let mut client = create_client_with_idle(ticket, Duration::from_millis(150));
    client.heartbeat_interval = Duration::from_millis(40);
    let events = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;

    assert_eq!(event_types(&events), vec!["start", "error"]);
    assert!(matches!(
        &events[1],
        PromptEvent::Error {
            code: ErrorCode::Timeout,
            ..
        }
    ));

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn received_bytes_refresh_the_prompt_idle_deadline() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(60)).await;
            write_line(
                &mut send,
                serde_json::json!({ "type": "delta", "content": "x" }),
            )
            .await;
        }
        write_line(&mut send, serde_json::json!({ "type": "done" })).await;
    })
    .await;

    let mut client = create_client_with_idle(ticket, Duration::from_millis(150));
    client.heartbeat_interval = Duration::from_millis(40);
    let events = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;

    assert!(
        !events
            .iter()
            .any(|event| matches!(event, PromptEvent::Error { .. })),
        "bytes within the idle interval keep the prompt alive"
    );
    assert!(events
        .iter()
        .any(|event| matches!(event, PromptEvent::Done { .. })));

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_drip_capability_probe_hits_the_overall_deadline() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if send.write_all(b" ").await.is_err() {
                return;
            }
        }
    })
    .await;

    let mut client = create_client(ticket, None);
    client.probe_timeout = Duration::from_millis(200);
    let error = tokio::time::timeout(Duration::from_secs(5), client.negotiate_features())
        .await
        .expect("the probe must end")
        .expect_err("the probe times out");
    assert_eq!(error.code, ErrorCode::Timeout);

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_capability_probe_ends_the_prompt() {
    let (server, ticket) = start_mock_server(|_connection, _send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        tokio::time::sleep(Duration::from_secs(10)).await;
    })
    .await;

    let client = create_client(ticket, None);
    let cancel = CancellationToken::new();
    let probe = client.negotiate_features_with_cancel(cancel.clone());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel.cancel();
    });
    let error = tokio::time::timeout(Duration::from_secs(5), probe)
        .await
        .expect("the probe ends when cancelled")
        .expect_err("the cancelled probe fails");
    assert!(matches!(
        error.code,
        ErrorCode::ConnectionClosed | ErrorCode::Internal
    ));

    client.close().await;
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_during_connect_stops_the_prompt_without_an_error() {
    // Nothing listens for this ticket, so the connect attempt cannot complete.
    let unreachable =
        EndpointTicket::new(iroh::EndpointAddr::new(SecretKey::generate().public())).to_string();
    let config = ClientConfig {
        server_ticket: Some(unreachable),
        server_node_id: None,
        relay_url: None,
    };
    let client = IrohClient::new(
        SecretKey::generate(),
        Arc::new(move || config.clone()),
        None,
        Some(Duration::from_secs(30)),
    );

    let cancel = CancellationToken::new();
    let canceller = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancel.cancel();
        })
    };

    let events = tokio::time::timeout(
        Duration::from_secs(10),
        collect_prompt(&client, "request-1", "session-1", "hello", cancel),
    )
    .await
    .expect("cancellation must interrupt the connect attempt");
    canceller.await.expect("canceller");

    assert!(
        events.is_empty(),
        "cancellation during connect emits no error: {events:?}"
    );

    client.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnect_interrupts_a_pending_connect_instead_of_waiting_for_its_timeout() {
    let config = ClientConfig {
        server_ticket: Some(
            EndpointTicket::new(iroh::EndpointAddr::new(SecretKey::generate().public()))
                .to_string(),
        ),
        server_node_id: None,
        relay_url: None,
    };
    let client = Arc::new(IrohClient::new(
        SecretKey::generate(),
        Arc::new(move || config.clone()),
        None,
        Some(Duration::from_secs(30)),
    ));

    let connecting = {
        let client = Arc::clone(&client);
        tokio::spawn(async move { client.connect().await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    tokio::time::timeout(Duration::from_secs(10), client.disconnect())
        .await
        .expect("disconnect must not wait for the connect timeout");

    let status = tokio::time::timeout(Duration::from_secs(10), connecting)
        .await
        .expect("the connect attempt must end")
        .expect("join");
    assert_ne!(status.state, ConnectionState::Connected);

    client.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnects_when_the_cached_connection_has_closed() {
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .alpns(vec![ALPN_PROTOCOL.to_vec()])
        .bind_addr("127.0.0.1:0")
        .expect("bind address")
        .bind()
        .await
        .expect("bind endpoint");
    let ticket = EndpointTicket::new(endpoint.addr()).to_string();

    let accepting = endpoint.clone();
    tokio::spawn(async move {
        // Serve two connections: the first closes after one prompt, the second serves another.
        for round in 0..2 {
            let Some(incoming) = accepting.accept().await else {
                return;
            };
            let Ok(connection) = incoming.await else {
                return;
            };
            let Ok((mut send, mut recv)) = connection.accept_bi().await else {
                return;
            };
            let _ = read_prompt_line(&mut recv).await;
            write_line(
                &mut send,
                serde_json::json!({ "type": "start", "session_id": "session-1" }),
            )
            .await;
            write_line(&mut send, serde_json::json!({ "type": "done" })).await;
            let _ = send.finish();
            if round == 0 {
                // Give the client time to consume the frames before dropping the stream.
                tokio::time::sleep(Duration::from_millis(150)).await;
                connection.close(0u32.into(), b"bye");
            } else {
                let _ = connection.closed().await;
            }
        }
    });

    let client = create_client(ticket, None);
    let first = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;
    assert!(
        event_types(&first) == vec!["start", "done"],
        "first prompt failed: {first:?}"
    );

    for _ in 0..100 {
        if client.get_status().state == ConnectionState::Disconnected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let second = collect_prompt(
        &client,
        "request-2",
        "session-1",
        "again",
        CancellationToken::new(),
    )
    .await;
    assert!(
        event_types(&second) == vec!["start", "done"],
        "the second prompt must reconnect instead of reusing a closed connection: {second:?}"
    );

    client.close().await;
    endpoint.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_reconnects_after_a_permanent_close() {
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .alpns(vec![ALPN_PROTOCOL.to_vec()])
        .bind_addr("127.0.0.1:0")
        .expect("bind address")
        .bind()
        .await
        .expect("bind endpoint");
    let ticket = EndpointTicket::new(endpoint.addr()).to_string();

    let accepting = endpoint.clone();
    tokio::spawn(async move {
        for _ in 0..2 {
            let Some(incoming) = accepting.accept().await else {
                return;
            };
            let Ok(connection) = incoming.await else {
                return;
            };
            let Ok((mut send, mut recv)) = connection.accept_bi().await else {
                return;
            };
            let _ = read_prompt_line(&mut recv).await;
            write_line(
                &mut send,
                serde_json::json!({ "type": "start", "session_id": "session-1" }),
            )
            .await;
            write_line(&mut send, serde_json::json!({ "type": "done" })).await;
            let _ = send.finish();
            let _ = connection.closed().await;
        }
    });

    let client = create_client(ticket, None);
    let first = collect_prompt(
        &client,
        "request-1",
        "session-1",
        "hello",
        CancellationToken::new(),
    )
    .await;
    assert_eq!(event_types(&first), vec!["start", "done"]);

    client.close().await;
    assert_ne!(client.get_status().state, ConnectionState::Connected);

    let status = client.restart().await;
    assert_eq!(
        status.state,
        ConnectionState::Connected,
        "restart must clear the permanent shutdown flag"
    );

    client.close().await;
    endpoint.close().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keeps_the_send_side_open_for_a_ui_response() {
    let (server, ticket) = start_mock_server(|_connection, mut send, mut recv| async move {
        let _ = read_prompt_line(&mut recv).await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "start", "session_id": "session-1" }),
        )
        .await;
        write_line(
            &mut send,
            serde_json::json!({
                "type": "tool",
                "id": "call-1",
                "name": "prompt_user",
                "arguments": { "question": "Continue?" },
                "mode": "prompt_user",
                "request_id": "ui-1"
            }),
        )
        .await;
        write_line(
            &mut send,
            serde_json::json!({
                "type": "tool_wait",
                "request_id": "ui-1",
                "tool_call_id": "call-1",
                "mode": "prompt_user"
            }),
        )
        .await;
        let response = read_prompt_line(&mut recv).await;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&response).expect("control json"),
            serde_json::json!({
                "type": "ui_response",
                "request_id": "ui-1",
                "tool_call_id": "call-1",
                "response_type": "answer",
                "payload": { "value": "yes" }
            })
        );
        write_line(
            &mut send,
            serde_json::json!({
                "type": "tool_result",
                "request_id": "ui-1",
                "tool_call_id": "call-1",
                "mode": "prompt_user"
            }),
        )
        .await;
        write_line(
            &mut send,
            serde_json::json!({ "type": "delta", "content": "Done" }),
        )
        .await;
        write_line(&mut send, serde_json::json!({ "type": "done" })).await;
        let _ = send.finish();
    })
    .await;

    let client = Arc::new(create_client(ticket, None));
    let events = Arc::new(StdMutex::new(Vec::new()));
    let emitted = Arc::clone(&events);
    let (control, control_rx) = tokio::sync::mpsc::unbounded_channel();
    let streaming = tokio::spawn({
        let client = Arc::clone(&client);
        async move {
            client
                .stream_prompt(PromptStreamRequest {
                    request_id: "request-1".to_owned(),
                    session_id: "session-1".to_owned(),
                    text: "hello".to_owned(),
                    attachments: Vec::new(),
                    blob_tickets: AttachmentTickets::new(),
                    emit: Arc::new(move |event| {
                        emitted.lock().expect("event lock").push(event);
                    }),
                    cancel: CancellationToken::new(),
                    control: control_rx,
                })
                .await;
        }
    });

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let waiting = events
                .lock()
                .expect("event lock")
                .iter()
                .any(|event| matches!(event, PromptEvent::ToolWait { .. }));
            if waiting {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("tool_wait event");

    control
        .send(UiResponseFrame {
            kind: UiResponseFrame::KIND,
            request_id: "ui-1".to_owned(),
            tool_call_id: "call-1".to_owned(),
            response_type: UiResponseType::Answer,
            payload: serde_json::json!({ "value": "yes" }),
        })
        .expect("control frame queued");
    drop(control);
    tokio::time::timeout(Duration::from_secs(5), streaming)
        .await
        .expect("stream completes")
        .expect("stream task");

    let events = events.lock().expect("event lock").clone();
    assert_eq!(
        event_types(&events),
        vec!["start", "tool", "tool_wait", "tool_result", "delta", "done"]
    );
    assert!(events
        .iter()
        .any(|event| matches!(event, PromptEvent::Delta { content, .. } if content == "Done")));

    client.close().await;
    server.close().await;
}
