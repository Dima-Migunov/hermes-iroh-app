use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, Endpoint, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::SecretKey;
use tokio::sync::{watch, Mutex, OnceCell};
use tokio_util::sync::CancellationToken;

use crate::blob_upload::{BlobUploadHandler, BlobUploadService};
use crate::errors::{map_iroh_error_with, AppError, ErrorCode};
use crate::iroh::bindings::endpoint_builder;
use crate::line_decoder::LineDecoder;
use crate::protocol::{
    parse_delete_session_response, parse_model_catalog, parse_server_frame,
    serialize_attachment_frames_with_tickets, serialize_delete_session_request,
    serialize_models_request, serialize_prompt_with_tickets, serialize_ui_response,
    AttachmentPayload, AttachmentTickets, ClientConfig, ConnectionState, ConnectionStatus,
    HelloFrame, ModelCatalog, PromptEvent, PromptStateMachine, ServerFeatures, SlashCommand,
    SlashCommandArgumentMode, UiResponseFrame, HELLO_PROTOCOL_VERSION,
};
use crate::targets::resolve_address;

pub use crate::protocol::ALPN_PROTOCOL;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
// Must outlast the plugin's 600 s turn timeout and still receive its terminal frame.
pub const PROMPT_IDLE_TIMEOUT: Duration = Duration::from_secs(660);
pub const ATTACHMENT_UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);
pub const ATTACHMENT_CHUNK_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
// Keeps the QUIC connection alive while a long tool call produces no server frames.
pub const PROMPT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
pub const READ_CHUNK_BYTES: usize = 64 * 1024;
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// Whole deletion probe and request must finish within this bound.
pub const AGENT_DELETE_TIMEOUT: Duration = Duration::from_secs(10);

const RETRY_SENTENCE: &str = "Retrying automatically in ";

const MAX_COMMAND_CATALOG: usize = 200;
const MAX_COMMAND_NAME_CHARS: usize = 64;
const MAX_COMMAND_DESCRIPTION_CHARS: usize = 300;
const MAX_COMMAND_CATEGORY_CHARS: usize = 64;
const MAX_COMMAND_ARGS_HINT_CHARS: usize = 512;
const MAX_COMMAND_ALIASES: usize = 16;
const MAX_COMMAND_SUBCOMMANDS: usize = 64;

fn bounded_text_field(
    record: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    maximum_chars: usize,
) -> Option<String> {
    match record.get(field) {
        None | Some(serde_json::Value::Null) => Some(String::new()),
        Some(value) => {
            let text = value.as_str()?;
            (text.chars().count() <= maximum_chars).then(|| text.to_owned())
        }
    }
}

fn bounded_command_name(value: &serde_json::Value) -> Option<String> {
    let name = value.as_str()?;
    (1..=MAX_COMMAND_NAME_CHARS)
        .contains(&name.chars().count())
        .then(|| name.to_owned())
}

fn bounded_command_names(
    record: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    limit: usize,
) -> Vec<String> {
    record
        .get(field)
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(bounded_command_name)
                .take(limit)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_command_entry(value: &serde_json::Value) -> Option<SlashCommand> {
    let record = value.as_object()?;
    let name = bounded_command_name(record.get("name")?)?;
    let description = bounded_text_field(record, "description", MAX_COMMAND_DESCRIPTION_CHARS)?;
    let category = bounded_text_field(record, "category", MAX_COMMAND_CATEGORY_CHARS)?;
    let args_hint = bounded_text_field(record, "args_hint", MAX_COMMAND_ARGS_HINT_CHARS)?;
    let argument_mode = match record.get("argument_mode") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => {
            Some(serde_json::from_value::<SlashCommandArgumentMode>(value.clone()).ok()?)
        }
    };
    Some(SlashCommand {
        name,
        description,
        category,
        argument_mode,
        args_hint,
        aliases: bounded_command_names(record, "aliases", MAX_COMMAND_ALIASES),
        subcommands: bounded_command_names(record, "subcommands", MAX_COMMAND_SUBCOMMANDS),
    })
}

/// Bounds and validates a catalog sent by the gateway; malformed entries are
/// dropped so the renderer only ever sees usable commands.
fn parse_command_catalog(value: Option<&serde_json::Value>) -> Vec<SlashCommand> {
    let Some(entries) = value.and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(parse_command_entry)
        .take(MAX_COMMAND_CATALOG)
        .collect()
}

fn duration_to_rtt_ms(rtt: Duration) -> Option<u64> {
    if rtt.is_zero() {
        return None;
    }
    let millis = rtt.as_millis() + u128::from(!rtt.subsec_nanos().is_multiple_of(1_000_000));
    Some(u64::try_from(millis).unwrap_or(u64::MAX))
}

fn connection_rtt_ms(connection: &Connection) -> Option<u64> {
    // Iroh exposes its current estimate, including a positive pre-sample default, not sample presence.
    connection
        .paths()
        .iter()
        .find(|path| path.is_selected())
        .and_then(|path| duration_to_rtt_ms(path.rtt()))
}

pub type StatusCallback = Arc<dyn Fn(ConnectionStatus) + Send + Sync>;
pub type EventEmitter = Arc<dyn Fn(PromptEvent) + Send + Sync>;
pub type ConfigProvider = Arc<dyn Fn() -> ClientConfig + Send + Sync>;
/// Invoked whenever the active connection is lost, replaced, or closed.
pub type ConnectionResetHook = Arc<dyn Fn() + Send + Sync>;

pub struct PromptStreamRequest {
    pub request_id: String,
    pub session_id: String,
    pub text: String,
    pub attachments: Vec<AttachmentPayload>,
    pub blob_tickets: AttachmentTickets,
    pub emit: EventEmitter,
    pub cancel: CancellationToken,
    pub control: tokio::sync::mpsc::UnboundedReceiver<UiResponseFrame>,
}

enum OpenError {
    Cancelled,
    Failed(AppError),
}

type OpenStreamsFuture<'a> = Pin<
    Box<
        dyn Future<
                Output = Result<
                    (iroh::endpoint::SendStream, iroh::endpoint::RecvStream),
                    OpenError,
                >,
            > + Send
            + 'a,
    >,
>;

/// What the gateway reported for one agent session deletion request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentSessionDeletion {
    Deleted,
    NotFound,
    Unsupported,
    Unreachable,
}

fn is_unreachable(error: &AppError) -> bool {
    matches!(
        error.code,
        ErrorCode::Timeout
            | ErrorCode::Network
            | ErrorCode::ConnectionClosed
            | ErrorCode::ConnectionRefused
    )
}

fn valid_blobs_node_id(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn parse_server_features_response(line: &str) -> Result<ServerFeatures, AppError> {
    let response: serde_json::Value = serde_json::from_str(line)
        .map_err(|_| AppError::protocol("The server returned an invalid capability response."))?;

    match response.get("type").and_then(serde_json::Value::as_str) {
        Some("hello") => {
            if response.get("protocol").and_then(serde_json::Value::as_u64)
                != Some(u64::from(HELLO_PROTOCOL_VERSION))
            {
                return Err(AppError::protocol(
                    "The server returned an unsupported capability protocol.",
                ));
            }
            let has = |name: &str| {
                response
                    .get("features")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|features| {
                        features
                            .iter()
                            .any(|feature| feature.as_str() == Some(name))
                    })
            };
            let blobs_node_id = has("blobs-in")
                .then(|| {
                    response
                        .get("blobs_node_id")
                        .and_then(serde_json::Value::as_str)
                        .filter(|id| valid_blobs_node_id(id))
                        .map(str::to_owned)
                })
                .flatten();
            Ok(ServerFeatures {
                attachments: has("attachments"),
                blobs_out: has("blobs-out"),
                blobs_in: blobs_node_id.is_some(),
                blobs_node_id,
                models: has("models"),
                model_modes: has("model_modes"),
                session_delete: has("session-delete"),
                managed_files: has("managed-files"),
                commands: parse_command_catalog(response.get("commands")),
            })
        }
        Some("error") => {
            let code = response
                .get("code")
                .and_then(serde_json::Value::as_str)
                .or_else(|| response.get("message").and_then(serde_json::Value::as_str));
            if code == Some("invalid_prompt") {
                return Ok(ServerFeatures::default());
            }
            let message = response
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("The server rejected the capability probe.");
            Err(AppError::new(ErrorCode::Server, message))
        }
        _ => Err(AppError::protocol(
            "The server returned an invalid capability response.",
        )),
    }
}

#[derive(Debug, Clone, Copy)]
struct RejectIncomingChannel;

impl ProtocolHandler for RejectIncomingChannel {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        connection.close(1u32.into(), b"not accepted");
        Ok(())
    }
}

struct Shared {
    status: std::sync::Mutex<ConnectionStatus>,
    status_tx: watch::Sender<ConnectionStatus>,
    on_status: Option<StatusCallback>,
    connection: Mutex<Option<Connection>>,
}

impl Shared {
    fn get_status(&self) -> ConnectionStatus {
        self.status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn set_status(&self, status: ConnectionStatus) {
        let changed = {
            let mut current = self
                .status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *current == status {
                false
            } else {
                *current = status.clone();
                true
            }
        };

        if changed {
            let _ = self.status_tx.send_replace(status.clone());
            if let Some(callback) = &self.on_status {
                callback(status);
            }
        }
    }
}

pub struct IrohClient {
    secret_key: SecretKey,
    get_config: ConfigProvider,
    connect_timeout: Duration,
    idle_timeout: Duration,
    heartbeat_interval: Duration,
    probe_timeout: Duration,
    agent_delete_timeout: Duration,
    attachment_upload_timeout: Duration,
    attachment_chunk_idle_timeout: Duration,
    managed_files_timeout: Duration,
    endpoint: Mutex<Option<Endpoint>>,
    blob_upload_root: Option<PathBuf>,
    blob_uploads: OnceCell<Arc<BlobUploadService>>,
    blob_router: Mutex<Option<Router>>,
    capability: Mutex<Option<(ClientConfig, Option<bool>)>>,
    command_catalog: Mutex<Option<(ClientConfig, Vec<SlashCommand>)>>,
    /// Serializes capability/control streams. The gateway caps streams per node, and a
    /// prompt's hello must not overlap a catalog or deletion stream.
    control: Mutex<()>,
    /// Last negotiated features, keyed by the connection they came from. Reusing them
    /// avoids a second stream per prompt and per catalog read.
    features: Mutex<Option<(usize, ServerFeatures)>>,
    shared: Arc<Shared>,
    connection_reset_hook: Option<ConnectionResetHook>,
    shutting_down: AtomicBool,
    successful_prompts: AtomicUsize,
    connecting: Mutex<Option<CancellationToken>>,
    #[cfg(test)]
    attempts_started: AtomicUsize,
    #[cfg(test)]
    attempts_in_flight: AtomicUsize,
    #[cfg(test)]
    max_attempts_in_flight: AtomicUsize,
}

impl IrohClient {
    pub fn new(
        secret_key: SecretKey,
        get_config: ConfigProvider,
        on_status: Option<StatusCallback>,
        connect_timeout: Option<Duration>,
    ) -> Self {
        let (status_tx, _) = watch::channel(ConnectionStatus::disconnected());

        Self {
            secret_key,
            get_config,
            connect_timeout: connect_timeout.unwrap_or(CONNECT_TIMEOUT),
            idle_timeout: PROMPT_IDLE_TIMEOUT,
            heartbeat_interval: PROMPT_HEARTBEAT_INTERVAL,
            probe_timeout: PROBE_TIMEOUT,
            agent_delete_timeout: AGENT_DELETE_TIMEOUT,
            attachment_upload_timeout: ATTACHMENT_UPLOAD_TIMEOUT,
            attachment_chunk_idle_timeout: ATTACHMENT_CHUNK_IDLE_TIMEOUT,
            managed_files_timeout: crate::protocol::MANAGED_FILES_IDLE_TIMEOUT,
            endpoint: Mutex::new(None),
            blob_upload_root: None,
            blob_uploads: OnceCell::new(),
            blob_router: Mutex::new(None),
            capability: Mutex::new(None),
            command_catalog: Mutex::new(None),
            control: Mutex::new(()),
            features: Mutex::new(None),
            shared: Arc::new(Shared {
                status: std::sync::Mutex::new(ConnectionStatus::disconnected()),
                status_tx,
                on_status,
                connection: Mutex::new(None),
            }),
            connection_reset_hook: None,
            shutting_down: AtomicBool::new(false),
            successful_prompts: AtomicUsize::new(0),
            connecting: Mutex::new(None),
            #[cfg(test)]
            attempts_started: AtomicUsize::new(0),
            #[cfg(test)]
            attempts_in_flight: AtomicUsize::new(0),
            #[cfg(test)]
            max_attempts_in_flight: AtomicUsize::new(0),
        }
    }

    pub fn with_blob_upload_dir(mut self, root: PathBuf) -> Self {
        self.blob_upload_root = Some(root);
        self
    }

    pub fn with_connection_reset_hook(mut self, hook: ConnectionResetHook) -> Self {
        self.connection_reset_hook = Some(hook);
        self
    }

    fn notify_connection_reset(&self) {
        if let Some(hook) = &self.connection_reset_hook {
            hook();
        }
    }

    async fn blob_upload_service(&self) -> Arc<BlobUploadService> {
        let root = self.blob_upload_root.clone();
        self.blob_uploads
            .get_or_init(move || async move { Arc::new(BlobUploadService::new(root)) })
            .await
            .clone()
    }

    /// Stages attachments as temporary raw blobs and returns their transient tickets.
    pub async fn prepare_blob_uploads(
        &self,
        request_id: &str,
        attachments: &[AttachmentPayload],
        blobs_node_id: &str,
    ) -> Result<AttachmentTickets, AppError> {
        let service = self.blob_upload_service().await;
        let endpoint = self.endpoint().await?;
        service
            .prepare(request_id, attachments, blobs_node_id, &endpoint)
            .await
    }

    /// Stops serving and removes temporary uploads for one prompt request.
    pub async fn cleanup_blob_uploads(&self, request_id: &str) {
        if let Some(service) = self.blob_uploads.get() {
            service.cleanup(request_id).await;
        }
    }

    pub fn get_status(&self) -> ConnectionStatus {
        self.shared.get_status()
    }

    /// Observes every distinct connection status. Only actual state or message changes are
    /// published, never repeated values.
    pub fn subscribe_status(&self) -> watch::Receiver<ConnectionStatus> {
        self.shared.status_tx.subscribe()
    }

    pub async fn refresh_rtt(&self) {
        let slot = self.shared.connection.lock().await;
        if self.shared.get_status().state != ConnectionState::Connected {
            return;
        }
        let rtt_ms = slot.as_ref().and_then(connection_rtt_ms);
        // Keep the slot lock through publication so a concurrent disconnect clears the RTT last.
        self.shared
            .set_status(ConnectionStatus::connected_with_rtt(rtt_ms));
    }

    /// Resets the reported state without closing anything. Used by the supervisor when no
    /// server target is configured and no attempt should be reported as pending.
    pub fn reset_to_disconnected(&self) {
        self.shared.set_status(ConnectionStatus::disconnected());
    }

    #[cfg(test)]
    pub(crate) fn attempts_started(&self) -> usize {
        self.attempts_started.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn max_attempts_in_flight(&self) -> usize {
        self.max_attempts_in_flight.load(Ordering::SeqCst)
    }

    /// How many prompts have produced a terminal `done` on any connection.
    pub fn successful_prompt_count(&self) -> usize {
        self.successful_prompts.load(Ordering::SeqCst)
    }

    /// Keeps the current failure message and appends when the next automatic attempt is due.
    /// A previously appended sentence is replaced rather than repeated.
    pub fn report_automatic_retry(&self, delay: Duration) {
        let base = self
            .get_status()
            .message
            .unwrap_or_default()
            .split(RETRY_SENTENCE)
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_owned();
        let seconds = delay.as_millis().div_ceil(1000).max(1);
        let sentence = format!("{RETRY_SENTENCE}{seconds} s.");
        let message = if base.is_empty() {
            sentence
        } else {
            format!("{base} {sentence}")
        };
        self.shared.set_status(ConnectionStatus::error(message));
    }

    pub fn connect(&self) -> impl std::future::Future<Output = ConnectionStatus> + '_ {
        self.connect_with(None)
    }

    pub async fn restart(&self) -> ConnectionStatus {
        self.shutting_down.store(false, Ordering::SeqCst);
        self.capability.lock().await.take();
        self.command_catalog.lock().await.take();
        self.connect().await
    }

    pub async fn attachment_supported(&self) -> Result<bool, AppError> {
        let _control = self.control.lock().await;
        let mut capability = self.capability.lock().await;
        let config = (self.get_config)();

        if let Some((cached_config, supported)) = capability.as_ref() {
            if cached_config == &config {
                if let Some(supported) = supported {
                    return Ok(*supported);
                }
            } else {
                capability.take();
                self.disconnect().await;
            }
        }

        let result = self
            .probe_server_features(HelloFrame::current(), CancellationToken::new())
            .await
            .map(|features| features.attachments);
        *capability = Some((config, result.as_ref().ok().copied()));
        result
    }

    /// Returns the gateway command catalog, probing the dedicated `commands` hello once
    /// per configured target. A failed probe is not cached so the next open retries.
    pub async fn server_commands(&self) -> Result<Vec<SlashCommand>, AppError> {
        let _control = self.control.lock().await;
        let mut catalog = self.command_catalog.lock().await;
        let config = (self.get_config)();

        if let Some((cached_config, commands)) = catalog.as_ref() {
            if cached_config == &config {
                return Ok(commands.clone());
            }
            catalog.take();
            self.disconnect().await;
        }

        let commands = self
            .probe_server_features(HelloFrame::requesting_commands(), CancellationToken::new())
            .await
            .map(|features| features.commands)?;
        *catalog = Some((config, commands.clone()));
        Ok(commands)
    }

    /// Reads the gateway's model catalog for one session. The catalog is only
    /// requested when the fresh hello advertises `models`, so an old server never
    /// receives an unknown frame and the renderer can hide the control.
    pub async fn server_models(&self, session_id: &str) -> Result<ModelCatalog, AppError> {
        let _control = self.control.lock().await;
        let deadline = tokio::time::Instant::now() + self.probe_timeout;
        let features = self
            .negotiate_features_locked(CancellationToken::new(), deadline)
            .await?;
        if !features.models {
            return Err(AppError::not_found(
                "The server does not provide a model catalog.",
            ));
        }

        let cancel = CancellationToken::new();
        let opened = tokio::select! {
            _ = tokio::time::sleep_until(deadline) => None,
            streams = self.open_with_reconnect(&cancel) => Some(streams),
        };
        let (mut send, mut recv) = match opened {
            Some(Ok(streams)) => streams,
            Some(Err(OpenError::Cancelled)) => {
                return Err(AppError::internal(
                    "The model catalog request was cancelled.",
                ));
            }
            Some(Err(OpenError::Failed(error))) => return Err(error),
            None => {
                return Err(AppError::new(
                    ErrorCode::Timeout,
                    "The server did not return the model catalog in time.",
                ));
            }
        };

        let request = serialize_models_request(session_id);
        let written = tokio::select! {
            _ = tokio::time::sleep_until(deadline) => None,
            result = send.write_all(request.as_bytes()) => Some(result),
        };
        match written {
            None => {
                let _ = recv.stop(0u32.into());
                return Err(AppError::new(
                    ErrorCode::Timeout,
                    "The server did not return the model catalog in time.",
                ));
            }
            Some(Err(error)) => {
                let _ = recv.stop(0u32.into());
                return Err(map_iroh_error_with(&error, true));
            }
            Some(Ok(())) => {}
        }
        let _ = send.finish();

        let mut decoder = LineDecoder::new();
        // Heap, not a 64 KiB array: Tauri builds command futures on the 1 MiB Android IPC thread.
        let mut buffer = vec![0u8; READ_CHUNK_BYTES];
        let result = loop {
            let read = tokio::select! {
                _ = tokio::time::sleep_until(deadline) => {
                    break Err(AppError::new(
                        ErrorCode::Timeout,
                        "The server did not return the model catalog in time.",
                    ));
                }
                result = recv.read(&mut buffer) => result,
            };
            match read {
                Ok(Some(size)) => {
                    let lines = match decoder.push(&buffer[..size]) {
                        Ok(lines) => lines,
                        Err(error) => break Err(error),
                    };
                    if let Some(line) = lines.into_iter().next() {
                        break parse_model_catalog(&line);
                    }
                }
                Ok(None) => {
                    break Err(AppError::new(
                        ErrorCode::ConnectionClosed,
                        "The server closed the connection during the model catalog request.",
                    ));
                }
                Err(error) => break Err(map_iroh_error_with(&error, true)),
            }
        };
        let _ = recv.stop(0u32.into());
        result.map(|mut catalog| {
            // Mode fields are licensed by the `model_modes` feature only.
            if !features.model_modes {
                catalog.current_mode = None;
                for provider in &mut catalog.providers {
                    provider.modes = None;
                }
            }
            catalog
        })
    }

    /// Deletes the matching Hermes session when the gateway supports it.
    ///
    /// A fresh hello decides capability: a missing feature or an old server is
    /// `Unsupported`, and a hello connection failure is `Unreachable`. Once the
    /// capability is known, any request failure is an error so the caller keeps local
    /// history and can retry safely.
    pub async fn delete_agent_session(
        &self,
        session_id: &str,
    ) -> Result<AgentSessionDeletion, AppError> {
        crate::commands::validate_session_id(session_id)?;
        let _control = self.control.lock().await;
        let deadline = tokio::time::Instant::now() + self.agent_delete_timeout;
        let features = match self
            .probe_server_features_until(HelloFrame::current(), CancellationToken::new(), deadline)
            .await
        {
            Ok(features) => features,
            Err(error) if is_unreachable(&error) => return Ok(AgentSessionDeletion::Unreachable),
            Err(error) => return Err(error),
        };
        if !features.session_delete {
            return Ok(AgentSessionDeletion::Unsupported);
        }

        let cancel = CancellationToken::new();
        let opened = tokio::select! {
            _ = tokio::time::sleep_until(deadline) => None,
            streams = self.open_with_reconnect(&cancel) => Some(streams),
        };
        let (mut send, mut recv) = match opened {
            Some(Ok(streams)) => streams,
            Some(Err(OpenError::Cancelled)) => {
                return Err(AppError::internal("The session deletion was cancelled."));
            }
            Some(Err(OpenError::Failed(error))) => return Err(error),
            None => {
                return Err(AppError::new(
                    ErrorCode::Timeout,
                    "The server did not accept the session deletion request in time.",
                ));
            }
        };

        let request = serialize_delete_session_request(session_id);
        let written = tokio::select! {
            _ = tokio::time::sleep_until(deadline) => None,
            result = send.write_all(request.as_bytes()) => Some(result),
        };
        match written {
            None => {
                let _ = recv.stop(0u32.into());
                return Err(AppError::new(
                    ErrorCode::Timeout,
                    "The server did not accept the session deletion request in time.",
                ));
            }
            Some(Err(error)) => {
                let _ = recv.stop(0u32.into());
                return Err(map_iroh_error_with(&error, true));
            }
            Some(Ok(())) => {}
        }
        let _ = send.finish();

        let mut decoder = LineDecoder::new();
        // Heap, not a 64 KiB array: Tauri builds command futures on the 1 MiB Android IPC thread.
        let mut buffer = vec![0u8; READ_CHUNK_BYTES];
        let deleted = loop {
            let read = tokio::select! {
                _ = tokio::time::sleep_until(deadline) => {
                    break Err(AppError::new(
                        ErrorCode::Timeout,
                        "The server did not confirm the session deletion in time.",
                    ));
                }
                result = recv.read(&mut buffer) => result,
            };
            match read {
                Ok(Some(size)) => {
                    let lines = match decoder.push(&buffer[..size]) {
                        Ok(lines) => lines,
                        Err(error) => break Err(error),
                    };
                    if let Some(line) = lines.into_iter().next() {
                        break parse_delete_session_response(&line, session_id);
                    }
                }
                Ok(None) => {
                    break Err(AppError::new(
                        ErrorCode::ConnectionClosed,
                        "The server closed the connection during the session deletion request.",
                    ));
                }
                Err(error) => break Err(map_iroh_error_with(&error, true)),
            }
        };
        let _ = recv.stop(0u32.into());
        deleted.map(|deleted| {
            if deleted {
                AgentSessionDeletion::Deleted
            } else {
                AgentSessionDeletion::NotFound
            }
        })
    }

    /// Sends this client's protocol-4 hello and returns the server's features.
    ///
    /// The server records `blobs-out` opt-in per node when it sees the hello, so this
    /// must run on the current connection before a prompt can receive `file_ref`
    /// frames. Nothing is cached: a gateway restart must be re-negotiated.
    pub async fn negotiate_features(&self) -> Result<ServerFeatures, AppError> {
        self.negotiate_features_with_cancel(CancellationToken::new())
            .await
    }

    pub(crate) async fn managed_files_features(&self) -> Result<ServerFeatures, AppError> {
        self.negotiate_features().await
    }

    pub(crate) fn managed_files_timeout(&self) -> Duration {
        self.managed_files_timeout
    }

    #[cfg(test)]
    pub(crate) fn set_managed_files_timeout(&mut self, timeout: Duration) {
        self.managed_files_timeout = timeout;
    }

    /// Opens one dedicated bidirectional stream for a managed-files request.
    pub(crate) async fn open_managed_files_stream(
        &self,
    ) -> Result<(SendStream, RecvStream), AppError> {
        let deadline = tokio::time::Instant::now() + self.managed_files_timeout;
        let cancel = CancellationToken::new();
        let opened = tokio::select! {
            _ = tokio::time::sleep_until(deadline) => None,
            streams = self.open_with_reconnect(&cancel) => Some(streams),
        };
        match opened {
            Some(Ok(streams)) => Ok(streams),
            Some(Err(OpenError::Cancelled)) => {
                Err(AppError::internal("The file request was cancelled."))
            }
            Some(Err(OpenError::Failed(error))) => Err(error),
            None => {
                cancel.cancel();
                Err(AppError::new(
                    ErrorCode::Timeout,
                    "The file request timed out.",
                ))
            }
        }
    }

    /// Like [`negotiate_features`](Self::negotiate_features), but the probe is bounded by
    /// one 30-second overall deadline and stops when `cancel` fires.
    pub async fn negotiate_features_with_cancel(
        &self,
        cancel: CancellationToken,
    ) -> Result<ServerFeatures, AppError> {
        let _control = self.control.lock().await;
        let features = self
            .probe_server_features(HelloFrame::current(), cancel)
            .await?;
        self.remember_features(&features).await;
        Ok(features)
    }

    async fn cached_features(&self) -> Option<ServerFeatures> {
        let connection_id = self
            .shared
            .connection
            .lock()
            .await
            .as_ref()
            .map(Connection::stable_id)?;
        let cache = self.features.lock().await;
        cache
            .as_ref()
            .filter(|(cached_id, _)| *cached_id == connection_id)
            .map(|(_, features)| features.clone())
    }

    async fn remember_features(&self, features: &ServerFeatures) {
        let Some(connection_id) = self
            .shared
            .connection
            .lock()
            .await
            .as_ref()
            .map(Connection::stable_id)
        else {
            return;
        };
        *self.features.lock().await = Some((connection_id, features.clone()));
    }

    /// Returns the features negotiated on the current connection, probing only when
    /// the connection has not answered a hello yet.
    async fn negotiate_features_locked(
        &self,
        cancel: CancellationToken,
        deadline: tokio::time::Instant,
    ) -> Result<ServerFeatures, AppError> {
        if let Some(features) = self.cached_features().await {
            return Ok(features);
        }
        let features = self
            .probe_server_features_until(HelloFrame::current(), cancel, deadline)
            .await?;
        self.remember_features(&features).await;
        Ok(features)
    }

    async fn probe_server_features(
        &self,
        hello_frame: HelloFrame,
        cancel: CancellationToken,
    ) -> Result<ServerFeatures, AppError> {
        let deadline = tokio::time::Instant::now() + self.probe_timeout;
        self.probe_server_features_until(hello_frame, cancel, deadline)
            .await
    }

    async fn probe_server_features_until(
        &self,
        hello_frame: HelloFrame,
        cancel: CancellationToken,
        deadline: tokio::time::Instant,
    ) -> Result<ServerFeatures, AppError> {
        let opened = tokio::select! {
            _ = cancel.cancelled() => None,
            _ = tokio::time::sleep_until(deadline) => None,
            result = self.open_with_reconnect(&cancel) => Some(result),
        };
        let (mut send, mut recv) = match opened {
            Some(Ok(streams)) => streams,
            Some(Err(OpenError::Cancelled)) => {
                return Err(AppError::internal("The capability probe was cancelled."));
            }
            Some(Err(OpenError::Failed(error))) => return Err(error),
            None if cancel.is_cancelled() => {
                return Err(AppError::internal("The capability probe was cancelled."));
            }
            None => {
                return Err(AppError::new(
                    ErrorCode::Timeout,
                    "The server did not respond to the capability probe in time.",
                ));
            }
        };

        let hello = serde_json::to_vec(&hello_frame).expect("static hello frame");
        let hello_line = [hello.as_slice(), b"\n"].concat();
        let written = tokio::select! {
            _ = cancel.cancelled() => None,
            _ = tokio::time::sleep_until(deadline) => None,
            result = send.write_all(&hello_line) => Some(result),
        };
        match written {
            None => {
                let _ = recv.stop(0u32.into());
                return Err(if cancel.is_cancelled() {
                    AppError::internal("The capability probe was cancelled.")
                } else {
                    AppError::new(
                        ErrorCode::Timeout,
                        "The server did not respond to the capability probe in time.",
                    )
                });
            }
            Some(Err(error)) => {
                let _ = recv.stop(0u32.into());
                return Err(map_iroh_error_with(&error, true));
            }
            Some(Ok(())) => {}
        }
        let _ = send.finish();

        let mut decoder = LineDecoder::new();
        // Heap, not a 64 KiB array: Tauri builds command futures on the 1 MiB Android IPC thread.
        let mut buffer = vec![0u8; READ_CHUNK_BYTES];
        let result = loop {
            let read = tokio::select! {
                _ = cancel.cancelled() => {
                    break Err(AppError::new(
                        ErrorCode::ConnectionClosed,
                        "The capability probe was cancelled.",
                    ));
                }
                _ = tokio::time::sleep_until(deadline) => {
                    break Err(AppError::new(
                        ErrorCode::Timeout,
                        "The server did not respond to the capability probe in time.",
                    ));
                }
                result = recv.read(&mut buffer) => result,
            };
            match read {
                Ok(Some(size)) => {
                    let lines = match decoder.push(&buffer[..size]) {
                        Ok(lines) => lines,
                        Err(error) => break Err(error),
                    };
                    if let Some(line) = lines.into_iter().next() {
                        break parse_server_features_response(&line);
                    }
                }
                Ok(None) => {
                    break Err(AppError::new(
                        ErrorCode::ConnectionClosed,
                        "The server closed the connection during the capability probe.",
                    ));
                }
                Err(error) => break Err(map_iroh_error_with(&error, true)),
            }
        };
        let _ = recv.stop(0u32.into());
        result
    }

    async fn connect_with(&self, cancel: Option<CancellationToken>) -> ConnectionStatus {
        if cancel.is_none() {
            self.shutting_down.store(false, Ordering::SeqCst);
        }
        let _ = self.ensure_connection_with(cancel).await;
        self.get_status()
    }

    pub async fn ensure_connection(&self) -> Result<Connection, AppError> {
        self.ensure_connection_with(None).await
    }

    pub async fn ensure_connection_with(
        &self,
        cancel: Option<CancellationToken>,
    ) -> Result<Connection, AppError> {
        let mut slot = self.shared.connection.lock().await;
        let mut stale = false;
        if let Some(connection) = slot.as_ref() {
            if !connection.close_reason().is_some() {
                return Ok(connection.clone());
            }
            *slot = None;
            stale = true;
        }
        if stale {
            self.notify_connection_reset();
        }

        let connection = self.establish_connection(cancel.clone()).await?;
        *self.features.lock().await = None;
        *slot = Some(connection.clone());
        drop(slot);
        self.watch_connection(connection.clone());
        Ok(connection)
    }

    pub async fn disconnect(&self) {
        if let Some(cancel) = self.connecting.lock().await.take() {
            cancel.cancel();
        }
        if let Some(service) = self.blob_uploads.get() {
            service.cleanup_all().await;
        }

        let connection = {
            let mut slot = self.shared.connection.lock().await;
            slot.take()
        };
        if let Some(connection) = connection {
            connection.close(0u32.into(), b"");
        }

        let config = (self.get_config)();
        let relay_mode = crate::iroh::bindings::relay_mode_for(config.relay_url.as_deref()).ok();
        let keep_endpoint = {
            let mut slot = self.endpoint.lock().await;
            match (slot.as_ref(), relay_mode) {
                (Some(_), Some(_)) => true,
                (Some(_), None) => {
                    slot.take();
                    false
                }
                (None, _) => false,
            }
        };
        if !keep_endpoint {
            let router = self.blob_router.lock().await.take();
            if let Some(router) = router {
                let _ = router.shutdown().await;
            }
            let endpoint = self.endpoint.lock().await.take();
            if let Some(endpoint) = endpoint {
                endpoint.close().await;
            }
        }

        self.shared.set_status(ConnectionStatus::disconnected());
        self.notify_connection_reset();
    }

    pub async fn close(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        self.disconnect().await;
        if let Some(service) = self.blob_uploads.get() {
            service.cleanup_all().await;
        }
        let router = self.blob_router.lock().await.take();
        if let Some(router) = router {
            let _ = router.shutdown().await;
        }
        let endpoint = self.endpoint.lock().await.take();
        if let Some(endpoint) = endpoint {
            endpoint.close().await;
        }
    }

    pub async fn stream_prompt(&self, request: PromptStreamRequest) {
        let request_id = request.request_id.clone();
        self.stream_prompt_inner(request).await;
        self.cleanup_blob_uploads(&request_id).await;
    }

    async fn stream_prompt_inner(&self, request: PromptStreamRequest) {
        let cancel = request.cancel.clone();
        let emit = Arc::clone(&request.emit);
        let successes = &self.successful_prompts;
        let mut machine = PromptStateMachine::new(
            request.request_id.clone(),
            request.session_id.clone(),
            move |event: PromptEvent| {
                if matches!(event, PromptEvent::Done { .. }) {
                    successes.fetch_add(1, Ordering::SeqCst);
                }
                emit(event);
            },
        );

        if cancel.is_cancelled() {
            return;
        }

        let connection = match self.open_with_reconnect(&cancel).await {
            Ok(stream) => stream,
            Err(OpenError::Cancelled) => return,
            Err(OpenError::Failed(error)) => {
                if !cancel.is_cancelled() {
                    machine.handle_transport_error(&error);
                }
                return;
            }
        };
        let (mut send, mut recv) = connection;

        let line = serialize_prompt_with_tickets(
            &request.session_id,
            &request.text,
            &request.attachments,
            &request.blob_tickets,
        );
        let written = tokio::select! {
            _ = cancel.cancelled() => None,
            result = send.write_all(line.as_bytes()) => Some(result),
        };
        match written {
            None => {
                let _ = recv.stop(0u32.into());
                return;
            }
            Some(Err(error)) => {
                if !cancel.is_cancelled() {
                    machine.handle_transport_error(&error);
                }
                let _ = recv.stop(0u32.into());
                return;
            }
            Some(Ok(())) => {}
        }

        let attachment_frames =
            serialize_attachment_frames_with_tickets(&request.attachments, &request.blob_tickets);
        if !attachment_frames.is_empty() {
            let deadline = tokio::time::Instant::now() + self.attachment_upload_timeout;
            let timeout_error = AppError::new(
                ErrorCode::Timeout,
                "Attachment upload timed out. The partial upload was discarded.",
            );
            for bytes in attachment_frames.split_inclusive('\n') {
                let written = tokio::select! {
                    _ = cancel.cancelled() => None,
                    _ = tokio::time::sleep_until(deadline) => {
                        if !cancel.is_cancelled() {
                            machine.handle_transport_error(&timeout_error);
                        }
                        let _ = recv.stop(0u32.into());
                        return;
                    }
                    result = tokio::time::timeout(
                        self.attachment_chunk_idle_timeout,
                        send.write_all(bytes.as_bytes()),
                    ) => match result {
                        Ok(result) => Some(result),
                        Err(_) => {
                            if !cancel.is_cancelled() {
                                machine.handle_transport_error(&timeout_error);
                            }
                            let _ = recv.stop(0u32.into());
                            return;
                        }
                    },
                };
                match written {
                    None => {
                        let _ = recv.stop(0u32.into());
                        return;
                    }
                    Some(Err(error)) => {
                        if !cancel.is_cancelled() {
                            machine.handle_transport_error(&error);
                        }
                        let _ = recv.stop(0u32.into());
                        return;
                    }
                    Some(Ok(())) => {}
                }
            }
        }
        // The send side stays open for correlated UI responses until the terminal
        // frame arrives. One loop owns the writer, so control frames are serialized.
        let mut control = request.control;
        let mut control_open = true;

        let mut decoder = LineDecoder::new();
        let mut buffer = vec![0u8; READ_CHUNK_BYTES];
        let mut heartbeat = tokio::time::interval_at(
            tokio::time::Instant::now() + self.heartbeat_interval,
            self.heartbeat_interval,
        );
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // One persistent inactivity deadline: only received bytes reset it, not
        // heartbeat or control writes.
        let mut idle_deadline = tokio::time::Instant::now() + self.idle_timeout;

        loop {
            if machine.is_settled() || cancel.is_cancelled() {
                break;
            }

            let read = tokio::select! {
                _ = heartbeat.tick() => {
                    // The server ignores unknown control frames; the write keeps the
                    // QUIC connection from idling out during long tool calls.
                    let ping = tokio::time::timeout(
                        self.idle_timeout,
                        send.write_all(b"{\"type\":\"ping\"}\n"),
                    )
                    .await;
                    match ping {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => {
                            if !cancel.is_cancelled() {
                                machine.handle_transport_error(&error);
                            }
                            break;
                        }
                        Err(_) => {
                            if !cancel.is_cancelled() {
                                machine.handle_transport_error(&AppError::new(
                                    ErrorCode::Timeout,
                                    format!(
                                        "The server stopped responding for {} seconds. Reconnect and try again.",
                                        self.idle_timeout.as_secs()
                                    ),
                                ));
                            }
                            break;
                        }
                    }
                    continue;
                }
                _ = cancel.cancelled() => {
                    let _ = send.finish();
                    let _ = recv.stop(0u32.into());
                    return;
                }
                frame = control.recv(), if control_open => {
                    match frame {
                        Some(frame) => {
                            if let Ok(line) = serialize_ui_response(&frame) {
                                let written = tokio::select! {
                                    _ = cancel.cancelled() => None,
                                    result = tokio::time::timeout(
                                        self.idle_timeout,
                                        send.write_all(line.as_bytes()),
                                    ) => Some(result),
                                };
                                match written {
                                    None => {
                                        let _ = send.finish();
                                        let _ = recv.stop(0u32.into());
                                        return;
                                    }
                                    Some(Ok(Err(error))) => {
                                        if !cancel.is_cancelled() {
                                            machine.handle_transport_error(&error);
                                        }
                                        break;
                                    }
                                    Some(Err(_)) => {
                                        break;
                                    }
                                    Some(Ok(Ok(()))) => {}
                                }
                            }
                        }
                        None => control_open = false,
                    }
                    continue;
                }
                _ = tokio::time::sleep_until(idle_deadline) => {
                    if !cancel.is_cancelled() {
                        machine.handle_transport_error(&AppError::new(
                            ErrorCode::Timeout,
                            format!(
                                "The server stopped responding for {} seconds. Reconnect and try again.",
                                self.idle_timeout.as_secs()
                            ),
                        ));
                    }
                    break;
                }
                result = recv.read(&mut buffer) => result,
            };

            match read {
                Ok(Some(size)) if size > 0 => {
                    idle_deadline = tokio::time::Instant::now() + self.idle_timeout;
                    let lines = match decoder.push(&buffer[..size]) {
                        Ok(lines) => lines,
                        Err(error) => {
                            machine.handle_transport_error(&error);
                            break;
                        }
                    };
                    if forward_lines(&mut machine, lines).is_err() {
                        break;
                    }
                }
                Ok(_) => {
                    match decoder.end() {
                        Ok(lines) => {
                            let _ = forward_lines(&mut machine, lines);
                        }
                        Err(error) => machine.handle_transport_error(&error),
                    }
                    break;
                }
                Err(error) => {
                    if !cancel.is_cancelled() {
                        machine.handle_transport_error(&error);
                    }
                    break;
                }
            }
        }

        if !machine.is_settled() && !cancel.is_cancelled() {
            machine.handle_eof();
        }

        let _ = send.finish();
        let _ = recv.stop(0u32.into());
    }

    /// Boxed because the inline QUIC handshake state is ~400 KiB: Tauri builds command futures
    /// on the IPC thread, whose Android stack is only 1 MiB.
    fn open_with_reconnect<'a>(&'a self, cancel: &'a CancellationToken) -> OpenStreamsFuture<'a> {
        Box::pin(async move {
            let connection = self.ensure_connection_with(Some(cancel.clone())).await;
            let connection = match connection {
                Ok(connection) => connection,
                Err(error) => return Err(OpenError::Failed(error)),
            };

            let opened = tokio::select! {
                _ = cancel.cancelled() => Err(OpenError::Cancelled),
                result = connection.open_bi() => Ok(result),
            }?;
            let opened = match opened {
                Ok(stream) => Ok(stream),
                Err(_) => {
                    self.shared.connection.lock().await.take();
                    let reconnected = self.ensure_connection_with(Some(cancel.clone())).await;
                    match reconnected {
                        Ok(connection) => tokio::select! {
                            _ = cancel.cancelled() => Err(OpenError::Cancelled),
                            result = connection.open_bi() => match result {
                                Ok(stream) => Ok(stream),
                                Err(error) => Err(OpenError::Failed(map_iroh_error_with(&error, true))),
                            },
                        },
                        Err(error) => Err(OpenError::Failed(error)),
                    }
                }
            };
            opened
        })
    }

    async fn establish_connection(
        &self,
        cancel: Option<CancellationToken>,
    ) -> Result<Connection, AppError> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(AppError::new(
                ErrorCode::ConnectionClosed,
                "The Iroh endpoint has been shut down.",
            ));
        }

        #[cfg(test)]
        let _attempt_guard = AttemptGuard::begin(self);

        self.shared.set_status(ConnectionStatus::connecting());

        let attempt_token = CancellationToken::new();
        if let Some(cancel) = &cancel {
            if cancel.is_cancelled() {
                self.shared.set_status(ConnectionStatus::disconnected());
                return Err(AppError::new(
                    ErrorCode::ConnectionClosed,
                    "The connection attempt was cancelled.",
                ));
            }
        }
        *self.connecting.lock().await = Some(attempt_token.clone());

        let interrupted = async {
            attempt_token.cancelled().await;
            AppError::new(
                ErrorCode::ConnectionClosed,
                "The connection attempt was cancelled.",
            )
        };

        let result = async {
            let endpoint = self.get_endpoint().await?;
            let address = self.resolve_target()?;
            let attempt = self.connect_with_timeout(&endpoint, address);
            match &cancel {
                Some(cancel) => tokio::select! {
                    interrupted = interrupted => Err(interrupted),
                    _ = cancel.cancelled() => Err(AppError::new(
                        ErrorCode::ConnectionClosed,
                        "The connection attempt was cancelled.",
                    )),
                    result = attempt => result,
                },
                None => tokio::select! {
                    interrupted = interrupted => Err(interrupted),
                    result = attempt => result,
                },
            }
        }
        .await;

        {
            let mut slot = self.connecting.lock().await;
            if slot.as_ref().is_some_and(|token| token == &attempt_token) {
                *slot = None;
            }
        }

        match result {
            Ok(connection) => {
                self.shared
                    .set_status(ConnectionStatus::connected_with_rtt(connection_rtt_ms(
                        &connection,
                    )));
                Ok(connection)
            }
            Err(error) => {
                if error.code == ErrorCode::ConnectionClosed {
                    self.shared.set_status(ConnectionStatus::disconnected());
                } else {
                    self.shared
                        .set_status(ConnectionStatus::error(error.message.clone()));
                }
                Err(error)
            }
        }
    }

    /// The shared chat endpoint, reusing `client.key` so the sidecar allowlist sees
    /// the same node id for blob downloads.
    pub async fn endpoint(&self) -> Result<Endpoint, AppError> {
        self.get_endpoint().await
    }

    async fn get_endpoint(&self) -> Result<Endpoint, AppError> {
        let mut slot = self.endpoint.lock().await;
        if let Some(endpoint) = slot.as_ref() {
            return Ok(endpoint.clone());
        }

        let config = (self.get_config)();
        let relay_mode = crate::iroh::bindings::relay_mode_for(config.relay_url.as_deref())?;
        let endpoint = endpoint_builder(&self.secret_key)
            .alpns(vec![ALPN_PROTOCOL.to_vec(), iroh_blobs::ALPN.to_vec()])
            .relay_mode(relay_mode)
            .bind()
            .await
            .map_err(|error| map_iroh_error_with(&error, false))?;
        let service = self.blob_upload_service().await;
        let router = Router::builder(endpoint.clone())
            .accept(ALPN_PROTOCOL, RejectIncomingChannel)
            .accept(iroh_blobs::ALPN, BlobUploadHandler::new(service))
            .spawn();

        *self.blob_router.lock().await = Some(router);
        *slot = Some(endpoint.clone());
        Ok(endpoint)
    }

    fn resolve_target(&self) -> Result<iroh::EndpointAddr, AppError> {
        resolve_address(&(self.get_config)())
    }

    async fn connect_with_timeout(
        &self,
        endpoint: &Endpoint,
        address: iroh::EndpointAddr,
    ) -> Result<Connection, AppError> {
        let attempt = endpoint.connect(address, ALPN_PROTOCOL);
        match tokio::time::timeout(self.connect_timeout, attempt).await {
            Ok(Ok(connection)) => Ok(connection),
            Ok(Err(error)) => {
                let detail = error.to_string().to_lowercase();
                let unsupported_alpn = detail.contains("peer doesn't support any known protocol")
                    || detail.contains("no application protocol")
                    || detail.contains("alpn");
                if unsupported_alpn {
                    return Err(AppError::new(
                        ErrorCode::Protocol,
                        "The server does not accept iroh-channel/3. Update the Hermes Iroh-channel plugin and this app together to a matching paired release.",
                    ));
                }
                Err(map_iroh_error_with(&error, false))
            }
            Err(_) => Err(AppError::new(
                ErrorCode::Timeout,
                format!(
                    "The server did not respond within {} seconds. Check the server ticket or NodeId, the relay URL, and that the server is online.",
                    self.connect_timeout.as_secs()
                ),
            )),
        }
    }

    fn watch_connection(&self, connection: Connection) {
        let shared = Arc::clone(&self.shared);
        let hook = self.connection_reset_hook.clone();
        let watched = connection.clone();

        tokio::spawn(async move {
            let _ = watched.closed().await;

            let mut slot = shared.connection.lock().await;
            let is_current = slot
                .as_ref()
                .is_some_and(|current| current.stable_id() == watched.stable_id());
            if is_current {
                *slot = None;
                drop(slot);
                shared.set_status(ConnectionStatus::disconnected());
                if let Some(hook) = hook {
                    hook();
                }
            }
        });
    }
}

#[cfg(test)]
struct AttemptGuard<'a> {
    in_flight: &'a AtomicUsize,
}

#[cfg(test)]
impl<'a> AttemptGuard<'a> {
    fn begin(client: &'a IrohClient) -> Self {
        client.attempts_started.fetch_add(1, Ordering::SeqCst);
        let current = client.attempts_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        client
            .max_attempts_in_flight
            .fetch_max(current, Ordering::SeqCst);
        Self {
            in_flight: &client.attempts_in_flight,
        }
    }
}

#[cfg(test)]
impl Drop for AttemptGuard<'_> {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

fn forward_lines(machine: &mut PromptStateMachine<'_>, lines: Vec<String>) -> Result<(), ()> {
    for line in lines {
        if machine.is_settled() {
            return Ok(());
        }
        match parse_server_frame(&line) {
            Ok(Some(frame)) => {
                if !matches!(frame, crate::protocol::ServerFrame::Delta { .. })
                    && !machine.count_control_frame(line.len())
                {
                    machine.handle_transport_error(&AppError::protocol(
                        "The server exceeded the per-turn control-frame budget.",
                    ));
                    return Err(());
                }
                machine.handle_frame(frame)
            }
            Ok(None) => {}
            Err(error) => {
                machine.handle_transport_error(&error);
                return Err(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod support;

#[cfg(test)]
mod tests;
