use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, Endpoint};
use iroh::SecretKey;
use tokio::sync::{watch, Mutex};
use tokio_util::sync::CancellationToken;

use crate::errors::{map_iroh_error_with, AppError, ErrorCode};
use crate::iroh::bindings::endpoint_builder;
use crate::line_decoder::LineDecoder;
use crate::protocol::{
    parse_delete_session_response, parse_model_catalog, parse_server_frame,
    serialize_attachment_frames, serialize_delete_session_request, serialize_models_request,
    serialize_prompt, serialize_ui_response, AttachmentPayload, ClientConfig, ConnectionState,
    ConnectionStatus, HelloFrame, ModelCatalog, PromptEvent, PromptStateMachine, ServerFeatures,
    SlashCommand, SlashCommandArgumentMode, UiResponseFrame, HELLO_PROTOCOL_VERSION,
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

pub struct PromptStreamRequest {
    pub request_id: String,
    pub session_id: String,
    pub text: String,
    pub attachments: Vec<AttachmentPayload>,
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
            Ok(ServerFeatures {
                attachments: has("attachments"),
                blobs_out: has("blobs-out"),
                models: has("models"),
                session_delete: has("session-delete"),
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
    endpoint: Mutex<Option<Endpoint>>,
    capability: Mutex<Option<(ClientConfig, Option<bool>)>>,
    command_catalog: Mutex<Option<(ClientConfig, Vec<SlashCommand>)>>,
    /// Serializes capability/control streams. The gateway caps streams per node, and a
    /// prompt's hello must not overlap a catalog or deletion stream.
    control: Mutex<()>,
    /// Last negotiated features, keyed by the connection they came from. Reusing them
    /// avoids a second stream per prompt and per catalog read.
    features: Mutex<Option<(usize, ServerFeatures)>>,
    shared: Arc<Shared>,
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
            endpoint: Mutex::new(None),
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
        result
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

    /// Sends this client's protocol-3 hello and returns the server's features.
    ///
    /// The server records `blobs-out` opt-in per node when it sees the hello, so this
    /// must run on the current connection before a prompt can receive `file_ref`
    /// frames. Nothing is cached: a gateway restart must be re-negotiated.
    pub async fn negotiate_features(&self) -> Result<ServerFeatures, AppError> {
        self.negotiate_features_with_cancel(CancellationToken::new())
            .await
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
        if let Some(connection) = slot.as_ref() {
            if !connection.close_reason().is_some() {
                return Ok(connection.clone());
            }
            *slot = None;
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
            let endpoint = self.endpoint.lock().await.take();
            if let Some(endpoint) = endpoint {
                endpoint.close().await;
            }
        }

        self.shared.set_status(ConnectionStatus::disconnected());
    }

    pub async fn close(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        self.disconnect().await;
        let endpoint = self.endpoint.lock().await.take();
        if let Some(endpoint) = endpoint {
            endpoint.close().await;
        }
    }

    pub async fn stream_prompt(&self, request: PromptStreamRequest) {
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

        let line = serialize_prompt(&request.session_id, &request.text, &request.attachments);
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

        let attachment_frames = serialize_attachment_frames(&request.attachments);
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
            .alpns(vec![ALPN_PROTOCOL.to_vec()])
            .relay_mode(relay_mode)
            .bind()
            .await
            .map_err(|error| map_iroh_error_with(&error, false))?;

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
            Ok(Err(error)) => Err(map_iroh_error_with(&error, false)),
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
mod tests {
    use super::*;
    use crate::errors::ErrorCode;
    use crate::protocol::{ConnectionState, PromptEvent, UiResponseFrame, UiResponseType};
    use base64::Engine as _;
    use iroh::endpoint::{presets, RecvStream, SendStream};
    use iroh_tickets::endpoint::EndpointTicket;
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;

    async fn read_prompt_line(recv: &mut RecvStream) -> String {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];

        loop {
            match recv.read(&mut chunk).await {
                Ok(Some(size)) => {
                    buffer.extend_from_slice(&chunk[..size]);
                    if buffer.contains(&b'\n') {
                        break;
                    }
                }
                Ok(None) => break,
                Err(_) => break,
            }
        }

        String::from_utf8_lossy(&buffer).into_owned()
    }

    async fn read_prompt_line_with_remainder(recv: &mut RecvStream) -> (String, Vec<u8>) {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];

        loop {
            match recv.read(&mut chunk).await {
                Ok(Some(size)) => {
                    buffer.extend_from_slice(&chunk[..size]);
                    if buffer.contains(&b'\n') {
                        break;
                    }
                }
                Ok(None) => break,
                Err(_) => break,
            }
        }

        let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') else {
            return (String::from_utf8_lossy(&buffer).into_owned(), Vec::new());
        };
        let line = String::from_utf8_lossy(&buffer[..=newline]).into_owned();
        (line, buffer[newline + 1..].to_vec())
    }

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

    async fn start_mock_server_with_rounds<F, Fut>(
        rounds: usize,
        mut handler: F,
    ) -> (Endpoint, String)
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
        let (server, ticket) =
            start_mock_server(move |_connection, mut send, mut recv| async move {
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
        collect_prompt_with_attachments(client, request_id, session_id, text, Vec::new(), cancel)
            .await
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
                    "{\"type\":\"hello\",\"protocol\":3,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\"]}\n"
                );
                server_probes.fetch_add(1, Ordering::SeqCst);
                write_line(
                    &mut send,
                    serde_json::json!({
                        "type": "hello",
                        "protocol": 3,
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
                    "{\"type\":\"hello\",\"protocol\":3,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\"],\"commands\":true}\n"
                );
                server_probes.fetch_add(1, Ordering::SeqCst);
                write_line(
                    &mut send,
                    serde_json::json!({
                        "type": "hello",
                        "protocol": 3,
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
                        "protocol": 3,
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
                "{\"type\":\"hello\",\"protocol\":3,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\"]}\n"
            );
            write_line(
                &mut send,
                serde_json::json!({
                    "type": "hello",
                    "protocol": 3,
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
                    "protocol": 3,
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
                    "protocol": 3,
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

    #[test]
    fn parses_the_session_delete_feature() {
        let advertised = parse_server_features_response(
            r#"{"type":"hello","protocol":3,"features":["session-delete"]}"#,
        )
        .expect("hello");
        assert!(advertised.session_delete);

        let absent = parse_server_features_response(
            r#"{"type":"hello","protocol":3,"features":["attachments"]}"#,
        )
        .expect("hello");
        assert!(!absent.session_delete);

        let old = parse_server_features_response(r#"{"type":"error","message":"invalid_prompt"}"#)
            .expect("old server");
        assert!(!old.session_delete);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deletes_the_agent_session_after_a_fresh_hello() {
        let (server, ticket) = start_mock_server(|connection, mut send, mut recv| async move {
            assert_eq!(
                read_prompt_line(&mut recv).await,
                "{\"type\":\"hello\",\"protocol\":3,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\"]}\n"
            );
            write_line(
                &mut send,
                serde_json::json!({
                    "type": "hello",
                    "protocol": 3,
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
                    "protocol": 3,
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
                    "protocol": 3,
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
            EndpointTicket::new(iroh::EndpointAddr::new(SecretKey::generate().public()))
                .to_string();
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
                    "protocol": 3,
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
                    "protocol": 3,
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
            EndpointTicket::new(iroh::EndpointAddr::new(SecretKey::generate().public()))
                .to_string();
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
        let (server, ticket) =
            start_mock_server(move |connection, mut send, mut recv| async move {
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
                                "protocol": 3,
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
                    "{\"type\":\"hello\",\"protocol\":3,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\"]}\n"
                );
                probes.fetch_add(1, Ordering::SeqCst);
                write_line(
                    &mut send,
                    serde_json::json!({
                        "type": "hello",
                        "protocol": 3,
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
                    "{\"type\":\"hello\",\"protocol\":3,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\"]}\n"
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
                        "protocol": 3,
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
                    "{\"type\":\"hello\",\"protocol\":3,\"features\":[\"attachments\",\"generative-ui\",\"ui-control\",\"blobs-out\"]}\n"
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
                            "protocol": 3,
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
                            "protocol": 3,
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
        let (server, ticket, prompt_rx, release_tx, received_rx) =
            start_stalled_upload_server().await;
        let mut client = create_client(ticket, None);
        client.attachment_upload_timeout = upload_timeout;
        client.attachment_chunk_idle_timeout = idle_timeout;
        let client = Arc::new(client);
        let attachment = large_attachment_payload();
        let prompt_line = serialize_prompt("session-1", "upload", &[attachment.clone()]);
        let expected_len =
            prompt_line.len() + serialize_attachment_frames(&[attachment.clone()]).len();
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
        let (server, ticket, prompt_rx, release_tx, received_rx) =
            start_stalled_upload_server().await;
        let client = Arc::new(create_client(ticket, None));
        let attachment = large_attachment_payload();
        let prompt_line = serialize_prompt("session-1", "upload", &[attachment.clone()]);
        let expected_len =
            prompt_line.len() + serialize_attachment_frames(&[attachment.clone()]).len();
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
            EndpointTicket::new(iroh::EndpointAddr::new(SecretKey::generate().public()))
                .to_string();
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
}
