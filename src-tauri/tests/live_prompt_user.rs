//! Manual protocol-4 live check. Run only with an explicitly configured host:
//!
//! ```bash
//! HERMES_IROH_TEST_TICKET='...' HERMES_IROH_TEST_KEY=/path/to/client.key \
//!   cargo test --test live_prompt_user -- --ignored --nocapture
//! ```

use std::sync::{Arc, Mutex};
use std::time::Duration;

use hermes_iroh_app_lib::iroh::client::{IrohClient, PromptStreamRequest};
use hermes_iroh_app_lib::protocol::{ClientConfig, PromptEvent, UiResponseFrame, UiResponseType};
use iroh::SecretKey;
use tokio_util::sync::CancellationToken;

fn retry(predicate: impl Fn(&[PromptEvent]) -> bool, events: &Mutex<Vec<PromptEvent>>) -> bool {
    for _ in 0..600 {
        if predicate(&events.lock().expect("events")) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires HERMES_IROH_TEST_TICKET and a matching client key"]
async fn live_prompt_user_continues_the_same_turn() {
    let ticket = std::env::var("HERMES_IROH_TEST_TICKET").expect("test ticket");
    let key_path = std::env::var("HERMES_IROH_TEST_KEY").expect("client key path");
    let bytes: [u8; 32] = std::fs::read(key_path)
        .expect("read key")
        .try_into()
        .expect("32-byte key");
    let config = ClientConfig {
        server_ticket: Some(ticket),
        server_node_id: None,
        relay_url: None,
    };
    let client = Arc::new(IrohClient::new(
        SecretKey::from_bytes(&bytes),
        Arc::new(move || config.clone()),
        None,
        Some(Duration::from_secs(30)),
    ));
    let events = Arc::new(Mutex::new(Vec::new()));
    let emitted = Arc::clone(&events);
    let (control, control_rx) = tokio::sync::mpsc::unbounded_channel();
    let streaming = tokio::spawn({
        let client = Arc::clone(&client);
        async move {
            client
                .stream_prompt(PromptStreamRequest {
                    request_id: "live-request".to_owned(),
                    session_id: format!(
                        "live-prompt-user-{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .expect("clock")
                            .as_secs()
                    ),
                    text: "Call the prompt_user tool to ask me whether I approve, with Yes and No \
                           buttons. Wait for my answer in this same turn. After the tool result, \
                           reply with exactly the answer I chose."
                        .to_owned(),
                    attachments: Vec::new(),
                    blob_tickets: Default::default(),
                    emit: Arc::new(move |event| {
                        emitted.lock().expect("events").push(event);
                    }),
                    cancel: CancellationToken::new(),
                    control: control_rx,
                })
                .await;
        }
    });

    assert!(
        tokio::task::spawn_blocking({
            let events = Arc::clone(&events);
            move || {
                retry(
                    |events| {
                        events
                            .iter()
                            .any(|event| matches!(event, PromptEvent::ToolWait { .. }))
                    },
                    &events,
                )
            }
        })
        .await
        .expect("wait task"),
        "no tool_wait arrived: {:?}",
        events.lock().expect("events")
    );

    let wait = events
        .lock()
        .expect("events")
        .iter()
        .find_map(|event| match event {
            PromptEvent::ToolWait {
                ui_request_id,
                tool_call_id,
                ..
            } => Some((ui_request_id.clone(), tool_call_id.clone())),
            _ => None,
        })
        .expect("tool_wait");
    control
        .send(UiResponseFrame {
            kind: UiResponseFrame::KIND,
            request_id: wait.0,
            tool_call_id: wait.1,
            response_type: UiResponseType::Answer,
            payload: serde_json::json!({ "value": "Yes" }),
        })
        .expect("control frame");
    drop(control);

    tokio::time::timeout(Duration::from_secs(180), streaming)
        .await
        .expect("turn completes")
        .expect("stream task");

    let events = events.lock().expect("events").clone();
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
    eprintln!("observed frames: {kinds:?}");
    assert!(kinds.contains(&"tool_wait"));
    assert!(kinds.contains(&"tool_result"));
    assert_eq!(kinds.iter().filter(|kind| **kind == "done").count(), 1);
    assert!(!kinds.contains(&"cancelled"));
    assert!(!kinds.contains(&"error"));

    client.close().await;
}
