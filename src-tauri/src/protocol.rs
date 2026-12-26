use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use crate::errors::{AppError, ErrorCode};

/// ALPN bytes negotiated with the server (UTF-8 `iroh-channel/3`).
pub const ALPN_PROTOCOL: &[u8] = b"iroh-channel/3";

/// Hello probe protocol version (`{"type":"hello","protocol":4}`).
pub const HELLO_PROTOCOL_VERSION: u32 = 4;

/// Features this client advertises in its protocol-4 hello. `blobs-out` opts in to
/// receiving `file_ref` frames, `blobs-in` opts in to uploading attachments as temporary
/// iroh-blobs blobs, `managed-files` opts in to the managed-files stream operations;
/// unknown entries are ignored by older servers.
pub const HELLO_FEATURES: &[&str] = &[
    "attachments",
    "generative-ui",
    "ui-control",
    "blobs-out",
    "blobs-in",
    "managed-files",
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HelloFrame {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub protocol: u32,
    pub features: &'static [&'static str],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commands: Option<bool>,
}

impl HelloFrame {
    pub const KIND: &'static str = "hello";

    pub fn current() -> Self {
        Self {
            kind: Self::KIND,
            protocol: HELLO_PROTOCOL_VERSION,
            features: HELLO_FEATURES,
            commands: None,
        }
    }

    /// The dedicated probe that opts in to the bounded gateway command catalog.
    pub fn requesting_commands() -> Self {
        Self {
            commands: Some(true),
            ..Self::current()
        }
    }
}

/// How a slash command consumes its arguments, as advertised by the gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SlashCommandArgumentMode {
    Options,
    Text,
    Mixed,
}

/// One validated entry of the gateway command catalog, exposed to the renderer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlashCommand {
    pub name: String,
    pub description: String,
    pub category: String,
    pub argument_mode: Option<SlashCommandArgumentMode>,
    pub args_hint: String,
    pub aliases: Vec<String>,
    pub subcommands: Vec<String>,
}

/// Model catalog bounds mirrored from the channel contract.
pub const MAX_MODEL_PROVIDERS: usize = 100;
pub const MAX_MODELS_PER_PROVIDER: usize = 500;
pub const MAX_MODEL_IDS: usize = 5000;
pub const MAX_MODEL_PROVIDER_SLUG_CHARS: usize = 128;
pub const MAX_MODEL_PROVIDER_NAME_CHARS: usize = 200;
pub const MAX_MODEL_ID_CHARS: usize = 256;
pub const MAX_MODEL_CURRENT_CHARS: usize = 256;
pub const MAX_MODEL_TOTAL: u64 = 1_000_000;
pub const MAX_MODEL_MODE_NAME_CHARS: usize = 32;
pub const MAX_MODES_PER_MODEL: usize = 8;

/// One provider row of the gateway model catalog, exposed to the renderer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProvider {
    pub slug: String,
    pub name: String,
    pub models: Vec<String>,
    /// Mode names per model id; absent when the gateway provides none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modes: Option<BTreeMap<String, Vec<String>>>,
    pub total_models: u64,
    pub is_current: bool,
}

/// The gateway's bounded model catalog for one session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalog {
    pub providers: Vec<ModelProvider>,
    pub current_model: String,
    pub current_provider: String,
    /// The session's current mode; absent when the gateway provides none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_mode: Option<String>,
}

/// Capabilities the server advertises in its hello response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerFeatures {
    pub attachments: bool,
    pub blobs_out: bool,
    pub blobs_in: bool,
    pub blobs_node_id: Option<String>,
    pub models: bool,
    pub model_modes: bool,
    pub session_delete: bool,
    pub managed_files: bool,
    pub commands: Vec<SlashCommand>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientConfig {
    #[serde(default)]
    pub server_ticket: Option<String>,
    #[serde(default)]
    pub server_node_id: Option<String>,
    #[serde(default)]
    pub relay_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Connected,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionStatus {
    pub state: ConnectionState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<u64>,
}

impl ConnectionStatus {
    pub fn disconnected() -> Self {
        Self {
            state: ConnectionState::Disconnected,
            message: None,
            rtt_ms: None,
        }
    }

    pub fn connecting() -> Self {
        Self {
            state: ConnectionState::Connecting,
            message: None,
            rtt_ms: None,
        }
    }

    pub fn connected() -> Self {
        Self {
            state: ConnectionState::Connected,
            message: None,
            rtt_ms: None,
        }
    }

    pub fn connected_with_rtt(rtt_ms: Option<u64>) -> Self {
        Self {
            state: ConnectionState::Connected,
            message: None,
            rtt_ms: rtt_ms.filter(|value| *value > 0),
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            state: ConnectionState::Error,
            message: Some(message.into()),
            rtt_ms: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageStatus {
    Complete,
    Streaming,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<Number>,
}

impl TokenUsage {
    pub fn is_empty(&self) -> bool {
        self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.total_tokens.is_none()
            && self.reasoning_tokens.is_none()
            && self.cache_read_tokens.is_none()
            && self.cache_write_tokens.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionUsage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_calls: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_cost_usd: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_length: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_percent: Option<Number>,
}

impl SessionUsage {
    pub fn is_empty(&self) -> bool {
        self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.total_tokens.is_none()
            && self.api_calls.is_none()
            && self.estimated_cost_usd.is_none()
            && self.cost_status.is_none()
            && self.cost_source.is_none()
            && self.context_tokens.is_none()
            && self.context_length.is_none()
            && self.context_percent.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanGauge {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_bp: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<Number>,
}

impl PlanGauge {
    pub fn is_empty(&self) -> bool {
        self.id.is_none()
            && self.label.is_none()
            && self.used_bp.is_none()
            && self.resets_at_ms.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountBalance {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_micros: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_usd: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subscription_micros: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subscription_usd: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subscription_limit_usd: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purchased_micros: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purchased_usd: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paid_access: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub as_of_ms: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_gauge: Option<PlanGauge>,
}

impl AccountBalance {
    pub fn is_empty(&self) -> bool {
        self.provider.is_none()
            && self.remaining_micros.is_none()
            && self.remaining_usd.is_none()
            && self.subscription_micros.is_none()
            && self.subscription_usd.is_none()
            && self.subscription_limit_usd.is_none()
            && self.purchased_micros.is_none()
            && self.purchased_usd.is_none()
            && self.paid_access.is_none()
            && self.as_of_ms.is_none()
            && self.plan_gauge.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseMetadata {
    pub schema: i64,
    pub generated_at: String,
    pub latency_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_usage: Option<SessionUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balance: Option<AccountBalance>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub arguments: Value,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    pub line_index: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_offset: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<UiToolMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<UiToolDisplay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interactions: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_state: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentKind {
    Image,
    File,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAttachment {
    pub id: String,
    pub kind: AttachmentKind,
    pub name: String,
    pub mime: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentPayload {
    pub id: String,
    pub kind: AttachmentKind,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub data: String,
}

/// One served file reference persisted with the assistant message. Never holds a
/// ticket: tickets are bearer credentials and stay in the download manager.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredFileRef {
    pub id: String,
    pub tool_call_id: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

impl StoredFileRef {
    /// Reads a persisted camelCase reference, re-validating every field so history
    /// files cannot smuggle path separators or control characters into the UI.
    pub fn from_value(value: &Value) -> Option<Self> {
        let record = value.as_object()?;
        let id = record.get("id")?.as_str()?;
        if !valid_file_ref_id(id) {
            return None;
        }
        let tool_call_id = record.get("toolCallId")?.as_str()?;
        if tool_call_id.is_empty()
            || tool_call_id.chars().count() > FILE_REF_TOOL_CALL_ID_MAX_CHARS
            || contains_control_characters(tool_call_id)
        {
            return None;
        }
        let name = record.get("name")?.as_str()?;
        if !valid_file_ref_name(name) {
            return None;
        }
        let mime = record.get("mime")?.as_str()?;
        if mime.is_empty()
            || mime.chars().count() > FILE_REF_MIME_MAX_CHARS
            || contains_control_characters(mime)
        {
            return None;
        }
        let size = record.get("size")?.as_u64()?;
        if size == 0 {
            return None;
        }
        let preview = record
            .get("preview")
            .and_then(Value::as_str)
            .filter(|value| valid_file_ref_preview(value))
            .map(str::to_owned);
        Some(Self {
            id: id.to_owned(),
            tool_call_id: tool_call_id.to_owned(),
            name: name.to_owned(),
            mime: mime.to_owned(),
            size,
            preview,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredMessage {
    pub id: String,
    pub role: MessageRole,
    pub content: String,
    pub created_at: String,
    pub status: MessageStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<StoredError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ResponseMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<StoredAttachment>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<StoredFileRef>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub custom_title: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub session: SessionSummary,
    pub messages: Vec<StoredMessage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDeletionResult {
    pub sessions: Vec<SessionSummary>,
    pub active_session: SessionSnapshot,
    pub agent_session_deleted: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PromptEvent {
    Start {
        request_id: String,
        session_id: String,
    },
    Delta {
        request_id: String,
        content: String,
    },
    Tool {
        request_id: String,
        session_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        name: String,
        arguments: Value,
        truncated: bool,
        line_index: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        content_offset: Option<usize>,
        #[serde(flatten)]
        ui: Option<UiToolMetadata>,
        #[serde(skip_serializing_if = "Option::is_none")]
        ui_request_id: Option<String>,
    },
    #[serde(rename = "tool_wait")]
    ToolWait {
        request_id: String,
        session_id: String,
        ui_request_id: String,
        tool_call_id: String,
        response_type: UiResponseType,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        request_id: String,
        session_id: String,
        ui_request_id: String,
        tool_call_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
    },
    #[serde(rename = "file_ref")]
    FileRef {
        request_id: String,
        session_id: String,
        id: String,
        tool_call_id: String,
        name: String,
        mime: String,
        size: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        preview: Option<String>,
        /// A bearer credential: used by the download manager and never serialized.
        #[serde(skip)]
        ticket: String,
    },
    Done {
        request_id: String,
        session_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        metadata: Option<Box<ResponseMetadata>>,
    },
    Cancelled {
        request_id: String,
        session_id: String,
    },
    Error {
        request_id: String,
        session_id: String,
        code: ErrorCode,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NoticeLevel {
    Info,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppNotice {
    pub level: NoticeLevel,
    pub message: String,
    #[serde(rename = "autoDismissMs", skip_serializing_if = "Option::is_none")]
    pub auto_dismiss_ms: Option<u64>,
}

impl AppNotice {
    pub fn info(message: impl Into<String>) -> Self {
        Self {
            level: NoticeLevel::Info,
            message: message.into(),
            auto_dismiss_ms: None,
        }
    }

    pub fn warning(message: impl Into<String>) -> Self {
        Self {
            level: NoticeLevel::Warning,
            message: message.into(),
            auto_dismiss_ms: None,
        }
    }

    pub fn with_auto_dismiss(mut self, milliseconds: u64) -> Self {
        self.auto_dismiss_ms = Some(milliseconds);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiToolMode {
    Present,
    PromptUser,
    RenderSpec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UiToolDisplay {
    Inline,
    Standalone,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiToolMetadata {
    pub mode: UiToolMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<UiToolDisplay>,
}

impl UiToolMetadata {
    fn from_record(record: &serde_json::Map<String, Value>) -> Option<Self> {
        let mode = serde_json::from_value::<UiToolMode>(record.get("mode")?.clone()).ok()?;
        let title = record
            .get("title")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty() && value.chars().count() <= 200)
            .map(str::to_owned);
        let display = record
            .get("display")
            .and_then(|value| serde_json::from_value::<UiToolDisplay>(value.clone()).ok());
        Some(Self {
            mode,
            title,
            display,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiResponseType {
    Answer,
    SpecValidation,
}

impl UiResponseType {
    pub fn for_mode(mode: UiToolMode) -> Option<Self> {
        match mode {
            UiToolMode::PromptUser => Some(Self::Answer),
            UiToolMode::RenderSpec => Some(Self::SpecValidation),
            UiToolMode::Present => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiResponseFrame {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub request_id: String,
    pub tool_call_id: String,
    pub response_type: UiResponseType,
    pub payload: Value,
}

impl UiResponseFrame {
    pub const KIND: &'static str = "ui_response";
}

/// Serializes one control frame and enforces the protocol's 256 KiB UI bound.
pub fn serialize_ui_response(frame: &UiResponseFrame) -> Result<String, crate::errors::AppError> {
    let mut line = serde_json::to_string(frame).map_err(|_| {
        crate::errors::AppError::configuration("The UI response could not be encoded.")
    })?;
    line.push('\n');
    if line.len() > MAX_UI_FRAME_BYTES {
        return Err(crate::errors::AppError::configuration(
            "The UI response exceeds the 256 KiB limit.",
        ));
    }
    Ok(line)
}

pub const MAX_UI_FRAME_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum ServerFrame {
    Start {
        session_id: String,
    },
    Delta {
        content: String,
    },
    Tool {
        id: Option<String>,
        name: String,
        arguments: Value,
        truncated: bool,
        ui: Option<UiToolMetadata>,
        ui_request_id: Option<String>,
    },
    ToolWait {
        ui_request_id: String,
        tool_call_id: String,
        response_type: UiResponseType,
    },
    ToolResult {
        ui_request_id: String,
        tool_call_id: String,
        result: Option<Value>,
    },
    FileRef {
        id: String,
        tool_call_id: String,
        name: String,
        mime: String,
        size: u64,
        preview: Option<String>,
        ticket: String,
    },
    Done {
        metadata: Option<Box<ResponseMetadata>>,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct PromptSubmissionResult {
    #[serde(rename = "requestId")]
    pub request_id: String,
}

#[derive(Serialize)]
struct ClientAttachmentMetadata<'a> {
    id: &'a str,
    name: &'a str,
    mime: &'a str,
    size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    ticket: Option<&'a str>,
}

#[derive(Serialize)]
struct ClientPromptFrame<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    session_id: &'a str,
    text: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<ClientAttachmentMetadata<'a>>,
}

#[derive(Serialize)]
struct ClientAttachmentFrame<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    id: &'a str,
    data: &'a str,
}

const ATTACHMENT_CHUNK_BYTES: usize = 36 * 1024;

pub const MAX_PROMPT_LINE_BYTES: usize = 65_536;
pub const MAX_NON_DELTA_FRAME_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_NON_DELTA_FRAMES: usize = 1_024;

/// Transient blob ticket metadata keyed by attachment id. Never persisted or logged.
pub type AttachmentTickets = std::collections::HashMap<String, String>;

pub fn serialize_prompt(session_id: &str, text: &str, attachments: &[AttachmentPayload]) -> String {
    serialize_prompt_with_tickets(session_id, text, attachments, &AttachmentTickets::new())
}

pub fn serialize_prompt_with_tickets(
    session_id: &str,
    text: &str,
    attachments: &[AttachmentPayload],
    tickets: &AttachmentTickets,
) -> String {
    let frame = ClientPromptFrame {
        kind: "prompt",
        session_id,
        text,
        attachments: attachments
            .iter()
            .map(|attachment| ClientAttachmentMetadata {
                id: &attachment.id,
                name: &attachment.name,
                mime: &attachment.mime,
                size: attachment.size,
                ticket: tickets.get(&attachment.id).map(String::as_str),
            })
            .collect(),
    };
    format!(
        "{}\n",
        serde_json::to_string(&frame).expect("the prompt frame is serializable")
    )
}

pub fn serialize_attachment_frames(attachments: &[AttachmentPayload]) -> String {
    serialize_attachment_frames_with_tickets(attachments, &AttachmentTickets::new())
}

pub fn serialize_attachment_frames_with_tickets(
    attachments: &[AttachmentPayload],
    tickets: &AttachmentTickets,
) -> String {
    let mut frames = String::new();
    let encoded_chunk_bytes = ATTACHMENT_CHUNK_BYTES / 3 * 4;

    for attachment in attachments {
        if tickets.contains_key(&attachment.id) {
            continue;
        }
        for chunk in attachment.data.as_bytes().chunks(encoded_chunk_bytes) {
            let frame = ClientAttachmentFrame {
                kind: "attachment",
                id: &attachment.id,
                data: std::str::from_utf8(chunk).expect("base64 attachment data is ASCII"),
            };
            frames.push_str(
                &serde_json::to_string(&frame).expect("attachment frame is serializable"),
            );
            frames.push('\n');
        }
    }

    frames
}

#[derive(Serialize)]
struct ClientModelsFrame<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    session_id: &'a str,
}

/// One read-only model catalog request line for the active session.
pub fn serialize_models_request(session_id: &str) -> String {
    let frame = ClientModelsFrame {
        kind: "models",
        session_id,
    };
    format!(
        "{}\n",
        serde_json::to_string(&frame).expect("the models frame is serializable")
    )
}

#[derive(Serialize)]
struct ClientDeleteSessionFrame<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    session_id: &'a str,
}

/// One read-only agent session deletion request line.
pub fn serialize_delete_session_request(session_id: &str) -> String {
    let frame = ClientDeleteSessionFrame {
        kind: "delete_session",
        session_id,
    };
    format!(
        "{}\n",
        serde_json::to_string(&frame).expect("the delete_session frame is serializable")
    )
}

/// Parses the single `delete_session` reply. `false` means no agent session existed.
pub fn parse_delete_session_response(
    line: &str,
    session_id: &str,
) -> Result<bool, crate::errors::AppError> {
    use crate::errors::AppError;
    use crate::errors::ErrorCode;

    let response: Value = serde_json::from_str(line)
        .map_err(|_| AppError::protocol("The server returned an invalid deletion response."))?;
    match response.get("type").and_then(Value::as_str) {
        Some("delete_session") => {}
        Some("error") => {
            let message = response
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("The server could not delete the agent session.");
            if message == "session_busy" {
                return Err(AppError::new(
                    ErrorCode::Busy,
                    "Hermes Agent is still handling a response for this session. Wait for it to finish before deleting.",
                ));
            }
            return Err(AppError::new(ErrorCode::Server, message));
        }
        _ => {
            return Err(AppError::protocol(
                "The server returned an invalid deletion response.",
            ))
        }
    }
    if response.get("session_id").and_then(Value::as_str) != Some(session_id) {
        return Err(AppError::protocol(
            "The server answered for a different session.",
        ));
    }
    response
        .get("deleted")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            AppError::protocol("The server deletion response is missing the deleted flag.")
        })
}

fn bounded_model_current(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| text.chars().take(MAX_MODEL_CURRENT_CHARS).collect())
        .unwrap_or_default()
}

fn parse_model_provider(value: &Value) -> Option<ModelProvider> {
    let record = value.as_object()?;
    let slug = record.get("slug")?.as_str()?;
    let slug_length = slug.chars().count();
    if slug_length == 0 || slug_length > MAX_MODEL_PROVIDER_SLUG_CHARS {
        return None;
    }
    let name = record.get("name")?.as_str()?;
    if name.chars().count() > MAX_MODEL_PROVIDER_NAME_CHARS {
        return None;
    }
    let models = record.get("models")?.as_array()?;
    let total_models = record.get("total_models")?.as_u64()?;
    if total_models > MAX_MODEL_TOTAL {
        return None;
    }
    let is_current = record.get("is_current")?.as_bool()?;
    let models: Vec<String> = models
        .iter()
        .filter_map(|model| {
            let id = model.as_str()?;
            let length = id.chars().count();
            (1..=MAX_MODEL_ID_CHARS)
                .contains(&length)
                .then(|| id.to_owned())
        })
        .collect();
    let modes = record
        .get("modes")
        .and_then(Value::as_object)
        .map(|mapping| {
            let listed: HashSet<&str> = models.iter().map(String::as_str).collect();
            let mut cleaned = BTreeMap::new();
            for (model, names) in mapping {
                if !listed.contains(model.as_str()) {
                    continue;
                }
                let Some(names) = names.as_array() else {
                    continue;
                };
                let cleaned_names: Vec<String> = names
                    .iter()
                    .filter_map(|name| {
                        let text = name.as_str()?;
                        let length = text.chars().count();
                        (1..=MAX_MODEL_MODE_NAME_CHARS)
                            .contains(&length)
                            .then(|| text.to_owned())
                    })
                    .take(MAX_MODES_PER_MODEL)
                    .collect();
                if !cleaned_names.is_empty() {
                    cleaned.insert(model.clone(), cleaned_names);
                }
            }
            cleaned
        })
        .filter(|cleaned| !cleaned.is_empty());
    Some(ModelProvider {
        slug: slug.to_owned(),
        name: name.to_owned(),
        models,
        modes,
        total_models,
        is_current,
    })
}

/// Validates a `models` response line, dropping invalid providers and trimming
/// counts so a malformed or hostile server cannot force unbounded allocation.
pub fn parse_model_catalog(line: &str) -> Result<ModelCatalog, crate::errors::AppError> {
    use crate::errors::AppError;
    use crate::errors::ErrorCode;

    let response: Value = serde_json::from_str(line)
        .map_err(|_| AppError::protocol("The server returned an invalid model catalog."))?;
    match response.get("type").and_then(Value::as_str) {
        Some("models") => {}
        Some("error") => {
            let message = response
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("The server could not provide a model catalog.");
            return Err(AppError::new(ErrorCode::Server, message));
        }
        _ => {
            return Err(AppError::protocol(
                "The server returned an invalid model catalog.",
            ))
        }
    }
    let rows = response
        .get("providers")
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::protocol("The server returned an invalid model catalog."))?;

    let mut providers = Vec::new();
    let mut remaining = MAX_MODEL_IDS;
    for row in rows {
        if providers.len() >= MAX_MODEL_PROVIDERS || remaining == 0 {
            break;
        }
        let Some(mut provider) = parse_model_provider(row) else {
            continue;
        };
        provider
            .models
            .truncate(MAX_MODELS_PER_PROVIDER.min(remaining));
        remaining -= provider.models.len();
        providers.push(provider);
    }

    let current_mode = response
        .get("current_mode")
        .and_then(Value::as_str)
        .map(|text| {
            text.chars()
                .take(MAX_MODEL_MODE_NAME_CHARS)
                .collect::<String>()
        })
        .filter(|text| !text.is_empty());

    Ok(ModelCatalog {
        providers,
        current_model: bounded_model_current(response.get("current_model")),
        current_provider: bounded_model_current(response.get("current_provider")),
        current_mode,
    })
}

fn tool_call_id(record: &serde_json::Map<String, Value>) -> Option<String> {
    record
        .get("tool_call_id")
        .and_then(Value::as_str)
        .filter(|value| {
            !value.is_empty() && value.chars().count() <= FILE_REF_TOOL_CALL_ID_MAX_CHARS
        })
        .map(str::to_owned)
}

fn ui_request_id(record: &serde_json::Map<String, Value>) -> Option<String> {
    record
        .get("request_id")
        .and_then(Value::as_str)
        .filter(|value| {
            !value.is_empty() && value.chars().count() <= FILE_REF_TOOL_CALL_ID_MAX_CHARS
        })
        .map(str::to_owned)
}

/// Accepts the protocol's `mode` field and the legacy explicit `response_type`.
fn response_type(record: &serde_json::Map<String, Value>) -> Option<UiResponseType> {
    if let Some(value) = record.get("response_type").filter(|value| !value.is_null()) {
        if let Ok(response_type) = serde_json::from_value::<UiResponseType>(value.clone()) {
            return Some(response_type);
        }
    }
    let mode = serde_json::from_value::<UiToolMode>(record.get("mode")?.clone()).ok()?;
    UiResponseType::for_mode(mode)
}

/// `file_ref` frames share the protocol's ordinary 64 KiB JSON-line cap.
pub const MAX_FILE_REF_BYTES: usize = 64 * 1024;
const FILE_REF_ID_MAX_CHARS: usize = 64;
const FILE_REF_TOOL_CALL_ID_MAX_CHARS: usize = 256;
const FILE_REF_NAME_MAX_CHARS: usize = 255;
const FILE_REF_MIME_MAX_CHARS: usize = 255;
pub const FILE_REF_PREVIEW_MAX_CHARS: usize = 32768;

/// Accepts canonical standard base64 (at most 32768 chars) decoding to JPEG.
fn valid_file_ref_preview(value: &str) -> bool {
    if value.is_empty()
        || value.len() > FILE_REF_PREVIEW_MAX_CHARS
        || !value.len().is_multiple_of(4)
    {
        return false;
    }
    let Ok(decoded) = STANDARD.decode(value) else {
        return false;
    };
    if decoded.is_empty() || STANDARD.encode(&decoded) != value {
        return false;
    }
    decoded.starts_with(&[0xFF, 0xD8, 0xFF])
}

fn contains_control_characters(value: &str) -> bool {
    value.chars().any(char::is_control)
}

fn valid_file_ref_id(value: &str) -> bool {
    (1..=FILE_REF_ID_MAX_CHARS).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn valid_file_ref_name(value: &str) -> bool {
    let length = value.chars().count();
    (1..=FILE_REF_NAME_MAX_CHARS).contains(&length)
        && value != "."
        && value != ".."
        && !value.contains(['/', '\\'])
        && !contains_control_characters(value)
}

/// Validates a `file_ref` against the spec field table; invalid frames are ignored
/// so a malformed reference never breaks the turn.
fn parse_file_ref(record: &serde_json::Map<String, Value>) -> Option<ServerFrame> {
    let id = record.get("id").and_then(Value::as_str)?;
    if !valid_file_ref_id(id) {
        return None;
    }
    let tool_call_id = record.get("tool_call_id").and_then(Value::as_str)?;
    if tool_call_id.is_empty()
        || tool_call_id.chars().count() > FILE_REF_TOOL_CALL_ID_MAX_CHARS
        || contains_control_characters(tool_call_id)
    {
        return None;
    }
    let name = record.get("name").and_then(Value::as_str)?;
    if !valid_file_ref_name(name) {
        return None;
    }
    let mime = record.get("mime").and_then(Value::as_str)?;
    if mime.is_empty()
        || mime.chars().count() > FILE_REF_MIME_MAX_CHARS
        || contains_control_characters(mime)
    {
        return None;
    }
    let size = record.get("size").and_then(Value::as_u64)?;
    if size == 0 {
        return None;
    }
    let ticket = record.get("ticket").and_then(Value::as_str)?;
    if ticket.is_empty() {
        return None;
    }
    let preview = record
        .get("preview")
        .and_then(Value::as_str)
        .filter(|value| valid_file_ref_preview(value))
        .map(str::to_owned);
    Some(ServerFrame::FileRef {
        id: id.to_owned(),
        tool_call_id: tool_call_id.to_owned(),
        name: name.to_owned(),
        mime: mime.to_owned(),
        size,
        preview,
        ticket: ticket.to_owned(),
    })
}

pub fn parse_server_frame(line: &str) -> Result<Option<ServerFrame>, crate::errors::AppError> {
    use crate::errors::AppError;
    use crate::metadata::normalize_response_metadata;

    let parsed: Value = serde_json::from_str(line).map_err(|_| {
        AppError::protocol("The server sent a response line that is not valid JSON.")
    })?;

    let record = parsed.as_object().ok_or_else(|| {
        AppError::protocol("The server sent a response frame without a valid type.")
    })?;
    let frame_type = record.get("type").and_then(Value::as_str).ok_or_else(|| {
        AppError::protocol("The server sent a response frame without a valid type.")
    })?;

    match frame_type {
        "start" => {
            let session_id = record
                .get("session_id")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AppError::protocol("The server start frame is missing a valid session_id.")
                })?;
            Ok(Some(ServerFrame::Start {
                session_id: session_id.to_owned(),
            }))
        }
        "delta" => {
            let content = record
                .get("content")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AppError::protocol("The server delta frame is missing valid content.")
                })?;
            Ok(Some(ServerFrame::Delta {
                content: content.to_owned(),
            }))
        }
        "tool" => {
            let name = record
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(arguments) = record.get("arguments").filter(|value| value.is_object()) else {
                return Ok(None);
            };
            if name.is_empty() {
                return Ok(None);
            }
            Ok(Some(ServerFrame::Tool {
                id: record
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|value| value.chars().count() <= FILE_REF_TOOL_CALL_ID_MAX_CHARS)
                    .map(str::to_owned),
                name: name.chars().take(128).collect(),
                arguments: arguments.clone(),
                truncated: record
                    .get("truncated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                ui: UiToolMetadata::from_record(record),
                ui_request_id: ui_request_id(record),
            }))
        }
        "tool_wait" => {
            let Some(tool_call_id) = tool_call_id(record) else {
                return Ok(None);
            };
            let Some(ui_request_id) = ui_request_id(record) else {
                return Ok(None);
            };
            let Some(response_type) = response_type(record) else {
                return Ok(None);
            };
            Ok(Some(ServerFrame::ToolWait {
                ui_request_id,
                tool_call_id,
                response_type,
            }))
        }
        "tool_result" => {
            let Some(tool_call_id) = tool_call_id(record) else {
                return Ok(None);
            };
            let Some(ui_request_id) = ui_request_id(record) else {
                return Ok(None);
            };
            Ok(Some(ServerFrame::ToolResult {
                ui_request_id,
                tool_call_id,
                result: record
                    .get("result")
                    .filter(|value| !value.is_null())
                    .cloned(),
            }))
        }
        "file_ref" => {
            if line.len() > MAX_FILE_REF_BYTES {
                return Ok(None);
            }
            Ok(parse_file_ref(record))
        }
        "done" => {
            let metadata = record
                .get("metadata")
                .and_then(normalize_response_metadata)
                .map(Box::new);
            Ok(Some(ServerFrame::Done { metadata }))
        }
        "error" => {
            let message = record
                .get("message")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AppError::protocol("The server error frame is missing a valid message.")
                })?;
            Ok(Some(ServerFrame::Error {
                message: message.to_owned(),
            }))
        }
        _ => Ok(None),
    }
}

pub struct PromptStateMachine<'a> {
    request_id: String,
    expected_session_id: String,
    emit: Box<dyn FnMut(PromptEvent) + Send + 'a>,
    started: bool,
    terminal: bool,
    pending_tools: Vec<PendingTool>,
    file_ref_ids: HashSet<String>,
    line_count: usize,
    at_line_start: bool,
    control_bytes: usize,
    control_frames: usize,
}

const MAX_PENDING_TOOLS: usize = 64;

struct PendingTool {
    id: Option<String>,
    name: String,
    arguments: Value,
    truncated: bool,
}

impl<'a> PromptStateMachine<'a> {
    pub fn new(
        request_id: impl Into<String>,
        expected_session_id: impl Into<String>,
        emit: impl FnMut(PromptEvent) + Send + 'a,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            expected_session_id: expected_session_id.into(),
            emit: Box::new(emit),
            started: false,
            terminal: false,
            pending_tools: Vec::new(),
            file_ref_ids: HashSet::new(),
            line_count: 0,
            at_line_start: true,
            control_bytes: 0,
            control_frames: 0,
        }
    }

    /// Counts one non-delta frame against the per-turn control budget.
    /// Returns false once the budget is exhausted.
    pub fn count_control_frame(&mut self, encoded_bytes: usize) -> bool {
        self.control_frames += 1;
        self.control_bytes = self.control_bytes.saturating_add(encoded_bytes);
        self.control_frames <= MAX_NON_DELTA_FRAMES
            && self.control_bytes <= MAX_NON_DELTA_FRAME_BYTES
    }

    pub fn is_settled(&self) -> bool {
        self.terminal
    }

    pub fn handle_frame(&mut self, frame: ServerFrame) {
        if self.terminal {
            return;
        }

        match frame {
            ServerFrame::Start { session_id } => {
                if self.started {
                    self.fail(
                        ErrorCode::Protocol,
                        "The server sent more than one start frame.",
                    );
                    return;
                }
                if session_id != self.expected_session_id {
                    self.fail(
                        ErrorCode::Protocol,
                        format!(
                            "The server responded for session \"{session_id}\" instead of \"{}\".",
                            self.expected_session_id
                        ),
                    );
                    return;
                }
                self.started = true;
                (self.emit)(PromptEvent::Start {
                    request_id: self.request_id.clone(),
                    session_id,
                });
            }
            ServerFrame::Delta { content } => {
                if !self.started {
                    self.fail(
                        ErrorCode::Protocol,
                        "The server sent response content before the start frame.",
                    );
                    return;
                }
                self.emit_tool_matches(&content);
                (self.emit)(PromptEvent::Delta {
                    request_id: self.request_id.clone(),
                    content,
                });
            }
            ServerFrame::Tool {
                id,
                name,
                arguments,
                truncated,
                ui,
                ui_request_id,
            } => {
                if !self.started {
                    return;
                }
                if ui.is_some() {
                    // UI calls need no progress line and keep their arrival order.
                    (self.emit)(PromptEvent::Tool {
                        request_id: self.request_id.clone(),
                        session_id: self.expected_session_id.clone(),
                        id,
                        name,
                        arguments,
                        truncated,
                        line_index: -1,
                        content_offset: None,
                        ui,
                        ui_request_id,
                    });
                    return;
                }
                if self.pending_tools.len() >= MAX_PENDING_TOOLS {
                    self.pending_tools.clear();
                    return;
                }
                self.pending_tools.push(PendingTool {
                    id,
                    name,
                    arguments,
                    truncated,
                });
            }
            ServerFrame::ToolWait {
                ui_request_id,
                tool_call_id,
                response_type,
            } => {
                if !self.started {
                    return;
                }
                (self.emit)(PromptEvent::ToolWait {
                    request_id: self.request_id.clone(),
                    session_id: self.expected_session_id.clone(),
                    ui_request_id,
                    tool_call_id,
                    response_type,
                });
            }
            ServerFrame::ToolResult {
                ui_request_id,
                tool_call_id,
                result,
            } => {
                if !self.started {
                    return;
                }
                (self.emit)(PromptEvent::ToolResult {
                    request_id: self.request_id.clone(),
                    session_id: self.expected_session_id.clone(),
                    ui_request_id,
                    tool_call_id,
                    result,
                });
            }
            ServerFrame::FileRef {
                id,
                tool_call_id,
                name,
                mime,
                size,
                preview,
                ticket,
            } => {
                if !self.started {
                    return;
                }
                // `id` is unique per stream; a repeat is ignored rather than fatal.
                if !self.file_ref_ids.insert(id.clone()) {
                    return;
                }
                (self.emit)(PromptEvent::FileRef {
                    request_id: self.request_id.clone(),
                    session_id: self.expected_session_id.clone(),
                    id,
                    tool_call_id,
                    name,
                    mime,
                    size,
                    preview,
                    ticket,
                });
            }
            ServerFrame::Done { metadata } => {
                if !self.started {
                    self.fail(
                        ErrorCode::Protocol,
                        "The server sent a done frame before the start frame.",
                    );
                    return;
                }
                self.pending_tools.clear();
                self.terminal = true;
                (self.emit)(PromptEvent::Done {
                    request_id: self.request_id.clone(),
                    session_id: self.expected_session_id.clone(),
                    metadata,
                });
            }
            ServerFrame::Error { message } => {
                self.pending_tools.clear();
                self.terminal = true;
                (self.emit)(PromptEvent::Error {
                    request_id: self.request_id.clone(),
                    session_id: self.expected_session_id.clone(),
                    code: ErrorCode::Server,
                    message,
                });
            }
        }
    }

    fn emit_tool_matches(&mut self, content: &str) {
        let segments: Vec<&str> = content.split('\n').collect();
        let base = self.line_count;
        let mut candidates = Vec::new();
        for (position, segment) in segments.iter().enumerate() {
            let is_new = position > 0 || self.at_line_start;
            if is_new && !segment.trim().is_empty() {
                candidates.push(base + position);
            }
        }

        let matched = self.pending_tools.len().min(candidates.len());
        let tools: Vec<PendingTool> = self.pending_tools.drain(..matched).collect();
        for (tool, line_index) in tools.into_iter().zip(candidates) {
            (self.emit)(PromptEvent::Tool {
                request_id: self.request_id.clone(),
                session_id: self.expected_session_id.clone(),
                id: tool.id,
                name: tool.name,
                arguments: tool.arguments,
                truncated: tool.truncated,
                line_index: line_index as i64,
                content_offset: None,
                ui: None,
                ui_request_id: None,
            });
        }

        self.line_count += segments.len() - 1;
        self.at_line_start = content.is_empty() || content.ends_with('\n');
    }

    pub fn handle_eof(&mut self) {
        if self.terminal {
            return;
        }
        if self.started {
            self.fail(
                ErrorCode::ConnectionClosed,
                "The server closed the connection before the response finished.",
            );
        } else {
            self.fail(
                ErrorCode::ConnectionClosed,
                crate::errors::early_close_message(),
            );
        }
    }

    pub fn handle_transport_error(&mut self, error: &(dyn std::error::Error + 'static)) {
        if self.terminal {
            return;
        }
        let mapped = crate::errors::map_iroh_error_with(error, !self.started);
        self.fail(mapped.code, mapped.message);
    }

    fn fail(&mut self, code: ErrorCode, message: impl Into<String>) {
        self.pending_tools.clear();
        self.terminal = true;
        (self.emit)(PromptEvent::Error {
            request_id: self.request_id.clone(),
            session_id: self.expected_session_id.clone(),
            code,
            message: message.into(),
        });
    }
}

// --- Managed files ---------------------------------------------------------

pub const MANAGED_FILES_FEATURE: &str = "managed-files";
pub const MAX_MANAGED_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_FILES_LIST_BYTES: usize = 256 * 1024;
pub const MAX_FILES_ENTRIES: usize = 1000;
pub const MAX_MANAGED_FILES_LINE_BYTES: usize = 64 * 1024;
pub const MAX_MANAGED_PATH_BYTES: usize = 4096;
pub const MAX_UPLOAD_CHUNK_BYTES: usize = 1024 * 1024;
pub const MANAGED_FILES_CHUNK_BYTES: usize = 256 * 1024;
pub const MANAGED_FILES_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedFileEntry {
    pub name: String,
    pub path: String,
    pub is_directory: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broken_link: Option<bool>,
    pub size: Option<u64>,
    pub mtime: Option<f64>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedFileRoot {
    pub label: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedFileListing {
    pub path: String,
    pub parent: Option<String>,
    pub can_change_path: bool,
    pub roots: Vec<ManagedFileRoot>,
    pub entries: Vec<ManagedFileEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedFileReadStart {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManagedFileEntryResult {
    pub path: String,
    pub entry: ManagedFileEntry,
}

pub fn managed_files_unsupported_error() -> AppError {
    AppError::new(
        ErrorCode::Server,
        "File management is not supported by this server.",
    )
}

/// Maps the channel's stable managed-files error values to concise, path-free
/// application errors. Unknown values never echo server text.
pub fn managed_files_error(code: &str) -> AppError {
    match code {
        "managed_files_unavailable" => managed_files_unsupported_error(),
        "invalid_path" => AppError::configuration("The file path is invalid."),
        "path_forbidden" => AppError::new(ErrorCode::Server, "That location is not available."),
        "not_found" => AppError::not_found("The file or folder was not found."),
        "not_a_file" => AppError::new(ErrorCode::Server, "That item is not a file."),
        "not_a_directory" => AppError::new(ErrorCode::Server, "That item is not a folder."),
        "conflict" => AppError::new(ErrorCode::Server, "An item with that name already exists."),
        "directory_not_empty" => AppError::new(ErrorCode::Server, "The folder is not empty."),
        "file_too_large" => AppError::configuration("The file exceeds the 100 MiB limit."),
        "io_error" | "internal_error" => AppError::new(
            ErrorCode::Server,
            "The server could not complete the file operation.",
        ),
        "timeout" => AppError::new(ErrorCode::Timeout, "The file operation timed out."),
        "unauthorized" => AppError::new(
            ErrorCode::Server,
            "The server rejected this client. Verify that it is allowed on the server.",
        ),
        "rate_limited" => AppError::new(ErrorCode::Busy, "The server is busy. Try again shortly."),
        "invalid_prompt" | "prompt_too_large" => {
            AppError::protocol("The server rejected the file request.")
        }
        _ => AppError::new(ErrorCode::Server, "The server rejected the file operation."),
    }
}

pub fn validate_managed_path(path: &str) -> Result<(), AppError> {
    if path.is_empty() || path.len() > MAX_MANAGED_PATH_BYTES || path.contains('\0') {
        return Err(AppError::configuration(
            "Invalid request: the file path is invalid.",
        ));
    }
    Ok(())
}

fn encode_managed_request<T: Serialize>(frame: &T) -> Result<String, AppError> {
    let mut line = serde_json::to_string(frame)
        .map_err(|_| AppError::configuration("The file request could not be encoded."))?;
    if line.len() > MAX_MANAGED_FILES_LINE_BYTES {
        return Err(AppError::configuration(
            "The file request exceeds the 64 KiB line limit.",
        ));
    }
    line.push('\n');
    Ok(line)
}

#[derive(Serialize)]
struct FilesListRequest<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<&'a str>,
}

#[derive(Serialize)]
struct FilesPathRequest<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    path: &'a str,
}

#[derive(Serialize)]
struct FilesUploadRequest<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    path: &'a str,
    size: u64,
}

#[derive(Serialize)]
struct FilesDeleteRequest<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    path: &'a str,
    recursive: bool,
}

pub fn serialize_files_list_request(path: Option<&str>) -> Result<String, AppError> {
    if let Some(path) = path {
        validate_managed_path(path)?;
    }
    encode_managed_request(&FilesListRequest {
        kind: "files_list",
        path,
    })
}

pub fn serialize_files_read_request(path: &str) -> Result<String, AppError> {
    validate_managed_path(path)?;
    encode_managed_request(&FilesPathRequest {
        kind: "files_read",
        path,
    })
}

pub fn serialize_files_upload_request(path: &str, size: u64) -> Result<String, AppError> {
    validate_managed_path(path)?;
    if size == 0 {
        return Err(AppError::configuration(
            "Invalid request: the upload size is invalid.",
        ));
    }
    if size > MAX_MANAGED_FILE_BYTES {
        return Err(managed_files_error("file_too_large"));
    }
    encode_managed_request(&FilesUploadRequest {
        kind: "files_upload",
        path,
        size,
    })
}

pub fn serialize_files_mkdir_request(path: &str) -> Result<String, AppError> {
    validate_managed_path(path)?;
    encode_managed_request(&FilesPathRequest {
        kind: "files_mkdir",
        path,
    })
}

pub fn serialize_files_delete_request(path: &str, recursive: bool) -> Result<String, AppError> {
    validate_managed_path(path)?;
    encode_managed_request(&FilesDeleteRequest {
        kind: "files_delete",
        path,
        recursive,
    })
}

fn managed_error_from_frame(response: &Value) -> Option<AppError> {
    if response.get("type").and_then(Value::as_str) != Some("error") {
        return None;
    }
    let code = response
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| response.get("code").and_then(Value::as_str))
        .unwrap_or_default();
    Some(managed_files_error(code))
}

fn parse_managed_response(
    line: &str,
    limit: usize,
    invalid: &'static str,
) -> Result<Value, AppError> {
    if line.len() > limit {
        return Err(AppError::protocol(format!(
            "A file response line exceeded the {limit}-byte limit."
        )));
    }
    let response: Value = serde_json::from_str(line).map_err(|_| AppError::protocol(invalid))?;
    if !response.is_object() {
        return Err(AppError::protocol(invalid));
    }
    if let Some(error) = managed_error_from_frame(&response) {
        return Err(error);
    }
    Ok(response)
}

fn non_empty_string(record: &Value, field: &str) -> Option<String> {
    record
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn parse_managed_root(value: &Value) -> Option<ManagedFileRoot> {
    let record = value.as_object()?;
    let label = record.get("label")?.as_str()?;
    let path = record.get("path")?.as_str()?;
    if label.is_empty() || path.is_empty() {
        return None;
    }
    Some(ManagedFileRoot {
        label: label.to_owned(),
        path: path.to_owned(),
    })
}

fn parse_managed_entry(value: &Value) -> Option<ManagedFileEntry> {
    let record = value.as_object()?;
    let name = record.get("name")?.as_str()?;
    let path = record.get("path")?.as_str()?;
    if name.is_empty() || path.is_empty() {
        return None;
    }
    let is_directory = record.get("is_directory")?.as_bool()?;
    let size_value = record.get("size")?;
    let mtime_value = record.get("mtime")?;
    let mime_value = record.get("mime_type")?;
    let size = match size_value {
        Value::Null => None,
        value => Some(value.as_u64()?),
    };
    let mtime = match mtime_value {
        Value::Null => None,
        value => {
            let number = value.as_f64()?;
            if !number.is_finite() {
                return None;
            }
            Some(number)
        }
    };
    let mime_type = match mime_value {
        Value::Null => None,
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        _ => return None,
    };
    let broken_link = match record.get("broken_link") {
        None | Some(Value::Bool(false)) => None,
        Some(Value::Bool(true)) => Some(true),
        Some(_) => return None,
    };
    Some(ManagedFileEntry {
        name: name.to_owned(),
        path: path.to_owned(),
        is_directory,
        broken_link,
        size,
        mtime,
        mime_type,
    })
}

pub fn parse_files_list_response(line: &str) -> Result<ManagedFileListing, AppError> {
    let invalid = "The server returned an invalid file listing.";
    let response = parse_managed_response(line, MAX_FILES_LIST_BYTES, invalid)?;
    if response.get("type").and_then(Value::as_str) != Some("files_list") {
        return Err(AppError::protocol(invalid));
    }
    let path = non_empty_string(&response, "path").ok_or_else(|| AppError::protocol(invalid))?;
    let parent = match response
        .get("parent")
        .ok_or_else(|| AppError::protocol(invalid))?
    {
        Value::Null => None,
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        _ => return Err(AppError::protocol(invalid)),
    };
    let can_change_path = response
        .get("can_change_path")
        .and_then(Value::as_bool)
        .ok_or_else(|| AppError::protocol(invalid))?;
    let raw_roots = response
        .get("roots")
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::protocol(invalid))?;
    let roots = raw_roots.iter().filter_map(parse_managed_root).collect();
    let raw_entries = response
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::protocol(invalid))?;
    let mut truncated = match response.get("truncated") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(AppError::protocol(invalid)),
    };
    let mut entries = Vec::new();
    for value in raw_entries {
        let Some(entry) = parse_managed_entry(value) else {
            continue;
        };
        if entries.len() >= MAX_FILES_ENTRIES {
            truncated = true;
            break;
        }
        entries.push(entry);
    }
    Ok(ManagedFileListing {
        path,
        parent,
        can_change_path,
        roots,
        entries,
        truncated: truncated.then_some(true),
    })
}

pub fn parse_files_read_start_response(line: &str) -> Result<ManagedFileReadStart, AppError> {
    let invalid = "The server returned an invalid file header.";
    let response = parse_managed_response(line, MAX_MANAGED_FILES_LINE_BYTES, invalid)?;
    if response.get("type").and_then(Value::as_str) != Some("files_read_start") {
        return Err(AppError::protocol(invalid));
    }
    let path = non_empty_string(&response, "path").ok_or_else(|| AppError::protocol(invalid))?;
    let name = non_empty_string(&response, "name").ok_or_else(|| AppError::protocol(invalid))?;
    let mime_type =
        non_empty_string(&response, "mime_type").ok_or_else(|| AppError::protocol(invalid))?;
    let size = response
        .get("size")
        .and_then(Value::as_u64)
        .ok_or_else(|| AppError::protocol(invalid))?;
    if size > MAX_MANAGED_FILE_BYTES {
        return Err(managed_files_error("file_too_large"));
    }
    Ok(ManagedFileReadStart {
        path,
        name,
        size,
        mime_type,
    })
}

pub fn parse_files_upload_ready_response(line: &str) -> Result<String, AppError> {
    let invalid = "The server returned an invalid upload response.";
    let response = parse_managed_response(line, MAX_MANAGED_FILES_LINE_BYTES, invalid)?;
    if response.get("type").and_then(Value::as_str) != Some("files_upload_ready") {
        return Err(AppError::protocol(invalid));
    }
    non_empty_string(&response, "path").ok_or_else(|| AppError::protocol(invalid))
}

fn parse_files_entry_result(
    line: &str,
    expected_type: &str,
    invalid: &'static str,
) -> Result<ManagedFileEntryResult, AppError> {
    let response = parse_managed_response(line, MAX_MANAGED_FILES_LINE_BYTES, invalid)?;
    if response.get("type").and_then(Value::as_str) != Some(expected_type) {
        return Err(AppError::protocol(invalid));
    }
    let path = non_empty_string(&response, "path").ok_or_else(|| AppError::protocol(invalid))?;
    let entry = response
        .get("entry")
        .and_then(parse_managed_entry)
        .ok_or_else(|| AppError::protocol(invalid))?;
    Ok(ManagedFileEntryResult { path, entry })
}

pub fn parse_files_upload_response(line: &str) -> Result<ManagedFileEntryResult, AppError> {
    parse_files_entry_result(
        line,
        "files_upload",
        "The server returned an invalid upload response.",
    )
}

pub fn parse_files_mkdir_response(line: &str) -> Result<ManagedFileEntryResult, AppError> {
    parse_files_entry_result(
        line,
        "files_mkdir",
        "The server returned an invalid folder response.",
    )
}

pub fn parse_files_delete_response(line: &str) -> Result<String, AppError> {
    let invalid = "The server returned an invalid deletion response.";
    let response = parse_managed_response(line, MAX_MANAGED_FILES_LINE_BYTES, invalid)?;
    if response.get("type").and_then(Value::as_str) != Some("files_delete") {
        return Err(AppError::protocol(invalid));
    }
    let path = non_empty_string(&response, "path").ok_or_else(|| AppError::protocol(invalid))?;
    match response.get("deleted").and_then(Value::as_bool) {
        Some(true) => Ok(path),
        Some(false) => Err(AppError::protocol(
            "The server did not confirm the deletion.",
        )),
        None => Err(AppError::protocol(invalid)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::AppError;

    #[test]
    fn connection_status_serializes_optional_rtt() {
        let without_rtt = serde_json::to_value(ConnectionStatus::connected()).expect("status");
        assert_eq!(without_rtt, serde_json::json!({ "state": "connected" }));

        let with_rtt = serde_json::to_value(ConnectionStatus {
            state: ConnectionState::Connected,
            message: None,
            rtt_ms: Some(42),
        })
        .expect("status with RTT");
        assert_eq!(
            with_rtt,
            serde_json::json!({ "state": "connected", "rttMs": 42 })
        );
    }

    #[test]
    fn info_notice_serializes_with_the_info_level() {
        let value = serde_json::to_value(AppNotice::info("Downloaded file.bin")).expect("notice");
        assert_eq!(
            value,
            serde_json::json!({ "level": "info", "message": "Downloaded file.bin" })
        );
    }

    #[test]
    fn auto_dismiss_is_serialized_only_when_set() {
        let value =
            serde_json::to_value(AppNotice::info("Downloaded file.bin").with_auto_dismiss(7_000))
                .expect("notice");
        assert_eq!(
            value,
            serde_json::json!({
                "level": "info",
                "message": "Downloaded file.bin",
                "autoDismissMs": 7_000
            })
        );

        let warning =
            serde_json::to_value(AppNotice::warning("history warning")).expect("warning notice");
        assert_eq!(
            warning,
            serde_json::json!({ "level": "warning", "message": "history warning" })
        );
    }

    #[test]
    fn connected_status_accepts_only_positive_rtt() {
        assert_eq!(
            ConnectionStatus::connected_with_rtt(None),
            ConnectionStatus::connected()
        );
        assert_eq!(
            ConnectionStatus::connected_with_rtt(Some(0)),
            ConnectionStatus::connected()
        );

        let status = ConnectionStatus::connected_with_rtt(Some(42));
        assert_eq!(status.state, ConnectionState::Connected);
        assert_eq!(status.rtt_ms, Some(42));
        assert_eq!(status.message, None);
    }

    #[test]
    fn attachment_types_round_trip_with_the_shared_field_names() {
        let stored = StoredAttachment {
            id: "image-1".to_owned(),
            kind: AttachmentKind::Image,
            name: "photo.png".to_owned(),
            mime: "image/png".to_owned(),
            size: 4,
        };
        let stored_value = serde_json::to_value(&stored).expect("serialize attachment");
        assert_eq!(
            stored_value,
            serde_json::json!({
                "id": "image-1",
                "kind": "image",
                "name": "photo.png",
                "mime": "image/png",
                "size": 4
            })
        );
        assert_eq!(
            serde_json::from_value::<StoredAttachment>(stored_value)
                .expect("deserialize attachment"),
            stored
        );

        let payload = AttachmentPayload {
            id: "image-1".to_owned(),
            kind: AttachmentKind::Image,
            name: "photo.png".to_owned(),
            mime: "image/png".to_owned(),
            size: 4,
            data: "aGVsbG8=".to_owned(),
        };
        let payload_value = serde_json::to_value(&payload).expect("serialize payload");
        assert_eq!(payload_value["kind"], "image");
        assert_eq!(payload_value["data"], "aGVsbG8=");
        assert_eq!(
            serde_json::from_value::<AttachmentPayload>(payload_value)
                .expect("deserialize payload"),
            payload
        );
    }

    #[test]
    fn stored_messages_default_to_no_attachments_and_round_trip_metadata() {
        let legacy: StoredMessage = serde_json::from_value(serde_json::json!({
            "id": "message-1",
            "role": "user",
            "content": "hello",
            "createdAt": "2026-01-01T00:00:00.000Z",
            "status": "complete"
        }))
        .expect("legacy message");
        assert_eq!(legacy.attachments, None);

        let attachment = StoredAttachment {
            id: "file-1".to_owned(),
            kind: AttachmentKind::File,
            name: "report.pdf".to_owned(),
            mime: "application/pdf".to_owned(),
            size: 9,
        };
        let message = StoredMessage {
            attachments: Some(vec![attachment]),
            ..legacy
        };
        let value = serde_json::to_value(&message).expect("serialize message");
        assert_eq!(value["attachments"][0]["id"], "file-1");
        assert_eq!(
            serde_json::from_value::<StoredMessage>(value).expect("deserialize message"),
            message
        );
    }

    #[test]
    fn serializes_custom_titles_and_deletion_results() {
        let summary = SessionSummary {
            id: "session-1".to_owned(),
            title: "Chat".to_owned(),
            created_at: "2026-01-01T00:00:00.000Z".to_owned(),
            updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
            custom_title: false,
        };
        let value = serde_json::to_value(&summary).expect("serialize");
        assert!(value.get("customTitle").is_none());

        let mut custom = summary.clone();
        custom.custom_title = true;
        let value = serde_json::to_value(&custom).expect("serialize");
        assert_eq!(value["customTitle"], true);

        let legacy: SessionSummary = serde_json::from_value(serde_json::json!({
            "id": "session-1",
            "title": "Chat",
            "createdAt": "2026-01-01T00:00:00.000Z",
            "updatedAt": "2026-01-01T00:00:00.000Z"
        }))
        .expect("legacy summary");
        assert!(!legacy.custom_title);

        let result = SessionDeletionResult {
            sessions: vec![custom],
            active_session: SessionSnapshot {
                session: summary,
                messages: Vec::new(),
            },
            agent_session_deleted: true,
        };
        let value = serde_json::to_value(&result).expect("serialize result");
        assert!(value.get("activeSession").is_some());
        assert!(value.get("active_session").is_none());
        assert_eq!(value["agentSessionDeleted"], true);
    }

    #[test]
    fn serializes_and_parses_the_deletion_frames() {
        assert_eq!(
            serialize_delete_session_request("session-1"),
            "{\"type\":\"delete_session\",\"session_id\":\"session-1\"}\n"
        );
        assert!(parse_delete_session_response(
            "{\"type\":\"delete_session\",\"session_id\":\"session-1\",\"deleted\":true}",
            "session-1"
        )
        .expect("deleted"));
        assert!(!parse_delete_session_response(
            "{\"type\":\"delete_session\",\"session_id\":\"session-1\",\"deleted\":false}",
            "session-1"
        )
        .expect("absent"));

        for line in [
            "not json",
            "{\"type\":\"models\",\"session_id\":\"session-1\",\"deleted\":true}",
            "{\"type\":\"delete_session\",\"session_id\":\"session-2\",\"deleted\":true}",
            "{\"type\":\"delete_session\",\"session_id\":\"session-1\"}",
            "{\"type\":\"delete_session\",\"session_id\":\"session-1\",\"deleted\":\"yes\"}",
        ] {
            assert_eq!(
                parse_delete_session_response(line, "session-1")
                    .expect_err("invalid response")
                    .code,
                crate::errors::ErrorCode::Protocol,
                "unexpected parse for {line}"
            );
        }

        assert_eq!(
            parse_delete_session_response(
                "{\"type\":\"error\",\"message\":\"session_busy\"}",
                "session-1"
            )
            .expect_err("busy")
            .code,
            crate::errors::ErrorCode::Busy
        );
        assert_eq!(
            parse_delete_session_response(
                "{\"type\":\"error\",\"message\":\"session_delete_unavailable\"}",
                "session-1"
            )
            .expect_err("refused")
            .code,
            crate::errors::ErrorCode::Server
        );
    }

    #[test]
    fn serializes_the_exact_protocol_line() {
        assert_eq!(
            serialize_prompt("s1", "hello", &[]),
            "{\"type\":\"prompt\",\"session_id\":\"s1\",\"text\":\"hello\"}\n"
        );
    }

    #[test]
    fn escapes_special_characters_and_emits_one_trailing_newline() {
        let line = serialize_prompt("session\"1", "line 1\nline \"2\"\\", &[]);

        assert!(line.ends_with('\n'));
        assert_eq!(line.find('\n'), Some(line.len() - 1));
        let parsed: Value = serde_json::from_str(&line).expect("json");
        assert_eq!(parsed["type"], "prompt");
        assert_eq!(parsed["session_id"], "session\"1");
        assert_eq!(parsed["text"], "line 1\nline \"2\"\\");
    }

    #[test]
    fn serializes_attachment_metadata_and_one_chunk_frame() {
        let attachment = AttachmentPayload {
            id: "a1".to_owned(),
            kind: AttachmentKind::Image,
            name: "error.png".to_owned(),
            mime: "image/png".to_owned(),
            size: 5,
            data: "aGVsbG8=".to_owned(),
        };

        assert_eq!(
            serialize_prompt("s1", "look", std::slice::from_ref(&attachment)),
            "{\"type\":\"prompt\",\"session_id\":\"s1\",\"text\":\"look\",\"attachments\":[{\"id\":\"a1\",\"name\":\"error.png\",\"mime\":\"image/png\",\"size\":5}]}\n"
        );
        assert_eq!(
            serialize_attachment_frames(std::slice::from_ref(&attachment)),
            "{\"type\":\"attachment\",\"id\":\"a1\",\"data\":\"aGVsbG8=\"}\n"
        );
    }

    #[test]
    fn serializes_blob_tickets_and_skips_inline_frames_for_ticketed_entries() {
        let inline = AttachmentPayload {
            id: "a1".to_owned(),
            kind: AttachmentKind::File,
            name: "notes.txt".to_owned(),
            mime: "text/plain".to_owned(),
            size: 5,
            data: "aGVsbG8=".to_owned(),
        };
        let blob = AttachmentPayload {
            id: "a2".to_owned(),
            kind: AttachmentKind::Image,
            name: "photo.png".to_owned(),
            mime: "image/png".to_owned(),
            size: 4,
            data: "AAECAw==".to_owned(),
        };
        let mut tickets = AttachmentTickets::new();
        tickets.insert("a2".to_owned(), "blob-ticket-value".to_owned());
        let attachments = vec![inline, blob];

        let line = serialize_prompt_with_tickets("s1", "look", &attachments, &tickets);
        let parsed: Value = serde_json::from_str(&line).expect("prompt json");
        assert_eq!(parsed["attachments"][0].get("ticket"), None);
        assert_eq!(parsed["attachments"][1]["ticket"], "blob-ticket-value");

        let frames = serialize_attachment_frames_with_tickets(&attachments, &tickets);
        let lines: Vec<&str> = frames.lines().collect();
        assert_eq!(lines.len(), 1);
        let frame: Value = serde_json::from_str(lines[0]).expect("frame json");
        assert_eq!(frame["id"], "a1");

        let blob_only = serialize_attachment_frames_with_tickets(&attachments[1..], &tickets);
        assert!(blob_only.is_empty());
    }

    #[test]
    fn serializes_multi_chunk_attachment_frames_independently() {
        use base64::{engine::general_purpose::STANDARD, Engine as _};

        let raw = vec![b'x'; 36_864 + 2];
        let data = STANDARD.encode(&raw);
        let attachment = AttachmentPayload {
            id: "a1".to_owned(),
            kind: AttachmentKind::File,
            name: "large.bin".to_owned(),
            mime: "application/octet-stream".to_owned(),
            size: raw.len() as u64,
            data,
        };

        let frames = serialize_attachment_frames(std::slice::from_ref(&attachment));
        let lines: Vec<&str> = frames.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(frames.ends_with('\n'));

        let first: Value = serde_json::from_str(lines[0]).expect("first frame");
        let second: Value = serde_json::from_str(lines[1]).expect("second frame");
        assert_eq!(first["type"], "attachment");
        assert_eq!(first["id"], "a1");
        assert_eq!(second["type"], "attachment");
        assert_eq!(second["id"], "a1");

        let first_data = first["data"].as_str().expect("first data");
        let second_data = second["data"].as_str().expect("second data");
        assert_eq!(first_data.len(), 49_152);
        assert!(!first_data.ends_with('='));
        assert!(second_data.ends_with('='));
        assert_eq!(
            STANDARD.decode(first_data).expect("decode first"),
            raw[..36_864]
        );
        assert_eq!(
            STANDARD.decode(second_data).expect("decode second"),
            raw[36_864..]
        );
    }

    #[test]
    fn parses_all_documented_frames() {
        assert_eq!(
            parse_server_frame("{\"type\":\"start\",\"session_id\":\"s1\"}")
                .expect("start")
                .expect("frame"),
            ServerFrame::Start {
                session_id: "s1".to_owned()
            }
        );
        assert_eq!(
            parse_server_frame("{\"type\":\"delta\",\"content\":\"a\"}")
                .expect("delta")
                .expect("frame"),
            ServerFrame::Delta {
                content: "a".to_owned()
            }
        );
        assert_eq!(
            parse_server_frame("{\"type\":\"done\"}")
                .expect("done")
                .expect("frame"),
            ServerFrame::Done { metadata: None }
        );
        assert_eq!(
            parse_server_frame("{\"type\":\"error\",\"message\":\"nope\"}")
                .expect("error")
                .expect("frame"),
            ServerFrame::Error {
                message: "nope".to_owned()
            }
        );
    }

    #[test]
    fn ignores_unknown_frame_types() {
        assert!(parse_server_frame("{\"type\":\"heartbeat\"}")
            .expect("unknown")
            .is_none());
    }

    #[test]
    fn parses_a_tool_frame_with_every_field() {
        let frame = parse_server_frame(
            r#"{"type":"tool","id":"call-1","name":"web_search","arguments":{"query":"rust"},"truncated":true}"#,
        )
        .expect("tool")
        .expect("frame");

        assert_eq!(
            frame,
            ServerFrame::Tool {
                id: Some("call-1".to_owned()),
                name: "web_search".to_owned(),
                arguments: serde_json::json!({ "query": "rust" }),
                truncated: true,
                ui: None,
                ui_request_id: None,
            }
        );
    }

    #[test]
    fn normalizes_invalid_optional_tool_fields() {
        let frame = parse_server_frame(
            r#"{"type":"tool","id":7,"name":"web_search","arguments":{},"truncated":"yes"}"#,
        )
        .expect("tool")
        .expect("frame");

        assert_eq!(
            frame,
            ServerFrame::Tool {
                id: None,
                name: "web_search".to_owned(),
                arguments: serde_json::json!({}),
                truncated: false,
                ui: None,
                ui_request_id: None,
            }
        );
    }

    #[test]
    fn ignores_unusable_tool_frames() {
        for line in [
            r#"{"type":"tool","arguments":{}}"#,
            r#"{"type":"tool","name":"","arguments":{}}"#,
            r#"{"type":"tool","name":5,"arguments":{}}"#,
            r#"{"type":"tool","name":"web_search"}"#,
            r#"{"type":"tool","name":"web_search","arguments":[]}"#,
            r#"{"type":"tool","name":"web_search","arguments":"query"}"#,
            r#"{"type":"tool","name":"web_search","arguments":null}"#,
        ] {
            assert!(
                parse_server_frame(line).expect("usable JSON").is_none(),
                "expected unusable tool frame to be ignored: {line}"
            );
        }
    }

    #[test]
    fn rejects_malformed_json() {
        let error = parse_server_frame("not json").expect_err("invalid");
        assert_eq!(error.code, ErrorCode::Protocol);
    }

    #[test]
    fn rejects_recognized_frames_with_missing_fields() {
        assert!(parse_server_frame("{\"type\":\"start\"}").is_err());
        assert!(parse_server_frame("{\"type\":\"delta\",\"content\":5}").is_err());
        assert!(parse_server_frame("{\"type\":\"error\"}").is_err());
        assert!(parse_server_frame("{\"kind\":\"done\"}").is_err());
    }

    #[test]
    fn attaches_normalized_metadata_to_a_done_frame() {
        let line = r#"{"type":"done","metadata":{"schema":1,"generated_at":"2026-11-21T12:00:00.000Z","latency_ms":812}}"#;
        let frame = parse_server_frame(line).expect("done").expect("frame");
        match frame {
            ServerFrame::Done { metadata } => {
                let metadata = metadata.expect("metadata");
                assert_eq!(metadata.schema, 1);
                assert_eq!(metadata.latency_ms, 812);
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    #[test]
    fn drops_invalid_metadata_and_keeps_a_bare_done_frame() {
        for line in [
            "{\"type\":\"done\",\"metadata\":{\"schema\":1}}",
            "{\"type\":\"done\",\"metadata\":\"invalid\"}",
            "{\"type\":\"done\",\"metadata\":null}",
        ] {
            assert_eq!(
                parse_server_frame(line).expect("done").expect("frame"),
                ServerFrame::Done { metadata: None }
            );
        }
    }

    fn run(action: impl FnOnce(&mut PromptStateMachine<'_>)) -> (Vec<PromptEvent>, bool) {
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&events);
        let mut machine = PromptStateMachine::new("req-1", "session-1", move |event| {
            sink.lock().expect("events").push(event)
        });

        action(&mut machine);
        let settled = machine.is_settled();
        drop(machine);

        let events = events.lock().expect("events").clone();
        (events, settled)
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
                PromptEvent::FileRef { .. } => "file_ref",
                PromptEvent::Done { .. } => "done",
                PromptEvent::Cancelled { .. } => "cancelled",
                PromptEvent::Error { .. } => "error",
            })
            .collect()
    }

    #[test]
    fn emits_start_deltas_and_one_done_in_order() {
        let (events, settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Start {
                session_id: "session-1".to_owned(),
            });
            machine.handle_frame(ServerFrame::Delta {
                content: "a".to_owned(),
            });
            machine.handle_frame(ServerFrame::Delta {
                content: "b".to_owned(),
            });
            machine.handle_frame(ServerFrame::Done { metadata: None });
            machine.handle_frame(ServerFrame::Delta {
                content: "ignored".to_owned(),
            });
            machine.handle_frame(ServerFrame::Done { metadata: None });
        });

        assert_eq!(
            event_types(&events),
            vec!["start", "delta", "delta", "done"]
        );
        assert!(settled);
    }

    #[test]
    fn rejects_a_delta_before_start() {
        let (events, settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Delta {
                content: "early".to_owned(),
            });
        });

        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            PromptEvent::Error {
                code: ErrorCode::Protocol,
                ..
            }
        ));
        assert!(settled);
    }

    #[test]
    fn rejects_a_mismatched_session_id() {
        let (events, settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Start {
                session_id: "other".to_owned(),
            });
        });

        match &events[0] {
            PromptEvent::Error { code, message, .. } => {
                assert_eq!(*code, ErrorCode::Protocol);
                assert!(message.contains("other"));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(settled);
    }

    #[test]
    fn rejects_a_duplicate_start_frame() {
        let (events, settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Start {
                session_id: "session-1".to_owned(),
            });
            machine.handle_frame(ServerFrame::Start {
                session_id: "session-1".to_owned(),
            });
        });

        assert_eq!(event_types(&events), vec!["start", "error"]);
        assert!(matches!(
            &events[1],
            PromptEvent::Error {
                code: ErrorCode::Protocol,
                ..
            }
        ));
        assert!(settled);
    }

    #[test]
    fn reports_eof_as_a_connection_closed_error_with_the_allowlist_hint() {
        let (events, settled) = run(|machine| machine.handle_eof());

        assert_eq!(events.len(), 1);
        match &events[0] {
            PromptEvent::Error { code, message, .. } => {
                assert_eq!(*code, ErrorCode::ConnectionClosed);
                assert!(message.contains("/iroh_allow"));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(settled);
    }

    #[test]
    fn reports_eof_after_start_without_the_allowlist_hint() {
        let (events, settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Start {
                session_id: "session-1".to_owned(),
            });
            machine.handle_eof();
        });

        assert_eq!(event_types(&events), vec!["start", "error"]);
        match &events[1] {
            PromptEvent::Error { code, message, .. } => {
                assert_eq!(*code, ErrorCode::ConnectionClosed);
                assert!(
                    !message.contains("/iroh_allow"),
                    "the allowlist hint only applies before any response began"
                );
                assert!(message.contains("before the response finished"));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(settled);
    }

    #[test]
    fn reports_eof_after_deltas_as_a_close_after_start() {
        let (events, settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Start {
                session_id: "session-1".to_owned(),
            });
            machine.handle_frame(ServerFrame::Delta {
                content: "partial".to_owned(),
            });
            machine.handle_eof();
        });

        assert_eq!(event_types(&events), vec!["start", "delta", "error"]);
        assert!(matches!(
            &events[2],
            PromptEvent::Error {
                code: ErrorCode::ConnectionClosed,
                message,
                ..
            } if !message.contains("/iroh_allow")
        ));
        assert!(settled);
    }

    #[test]
    fn rejects_a_done_frame_before_start_as_a_protocol_violation() {
        let (events, settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Done { metadata: None });
        });

        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            PromptEvent::Error {
                code: ErrorCode::Protocol,
                message,
                ..
            } if message.contains("before the start frame")
        ));
        assert!(settled);
    }

    #[test]
    fn accepts_done_after_start() {
        let (events, settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Start {
                session_id: "session-1".to_owned(),
            });
            machine.handle_frame(ServerFrame::Done { metadata: None });
        });

        assert_eq!(event_types(&events), vec!["start", "done"]);
        assert!(settled);
    }

    #[test]
    fn ignores_transport_failures_after_a_terminal_event() {
        let (events, settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Start {
                session_id: "session-1".to_owned(),
            });
            machine.handle_frame(ServerFrame::Done { metadata: None });
            machine.handle_transport_error(&AppError::protocol("late failure"));
        });

        assert_eq!(event_types(&events), vec!["start", "done"]);
        assert!(settled);
    }

    #[test]
    fn treats_attachment_transfer_failed_as_a_terminal_server_error() {
        let line = r#"{"type":"error","message":"attachment_transfer_failed"}"#;
        let frame = parse_server_frame(line).expect("parse").expect("frame");
        let (events, settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Start {
                session_id: "session-1".to_owned(),
            });
            machine.handle_frame(frame);
            machine.handle_frame(ServerFrame::Delta {
                content: "ignored".to_owned(),
            });
        });

        assert_eq!(event_types(&events), vec!["start", "error"]);
        assert!(settled);
        assert!(matches!(
            &events[1],
            PromptEvent::Error { code: ErrorCode::Server, message, .. }
                if message == "attachment_transfer_failed"
        ));
    }

    #[test]
    fn preserves_a_server_error_message_and_ignores_later_frames() {
        let (events, settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Start {
                session_id: "session-1".to_owned(),
            });
            machine.handle_frame(ServerFrame::Error {
                message: "model overloaded".to_owned(),
            });
            machine.handle_frame(ServerFrame::Delta {
                content: "ignored".to_owned(),
            });
        });

        assert_eq!(event_types(&events), vec!["start", "error"]);
        assert!(matches!(
            &events[1],
            PromptEvent::Error {
                code: ErrorCode::Server,
                message,
                ..
            } if message == "model overloaded"
        ));
        assert!(settled);
    }

    #[test]
    fn forwards_metadata_exactly_once() {
        let metadata: ResponseMetadata = serde_json::from_value(serde_json::json!({
            "schema": 1,
            "generated_at": "2026-11-21T12:00:00.000Z",
            "latency_ms": 812
        }))
        .expect("metadata");
        let second_metadata = ResponseMetadata {
            schema: 2,
            ..metadata.clone()
        };

        let (events, settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Start {
                session_id: "session-1".to_owned(),
            });
            machine.handle_frame(ServerFrame::Done {
                metadata: Some(Box::new(metadata.clone())),
            });
            machine.handle_frame(ServerFrame::Done {
                metadata: Some(Box::new(second_metadata)),
            });
            machine.handle_transport_error(&AppError::protocol("late failure"));
        });

        assert_eq!(event_types(&events), vec!["start", "done"]);
        assert!(matches!(
            &events[1],
            PromptEvent::Done {
                metadata: Some(value),
                ..
            } if value.as_ref() == &metadata
        ));
        assert!(settled);
    }

    #[test]
    fn emits_a_bare_done_without_a_metadata_property() {
        let (events, _settled) = run(|machine| {
            machine.handle_frame(ServerFrame::Start {
                session_id: "session-1".to_owned(),
            });
            machine.handle_frame(ServerFrame::Done { metadata: None });
        });

        assert_eq!(
            events[1],
            PromptEvent::Done {
                request_id: "req-1".to_owned(),
                session_id: "session-1".to_owned(),
                metadata: None,
            }
        );
    }

    fn tool(name: &str) -> ServerFrame {
        ServerFrame::Tool {
            id: Some(format!("call-{name}")),
            name: name.to_owned(),
            arguments: serde_json::json!({ "query": name }),
            truncated: false,
            ui: None,
            ui_request_id: None,
        }
    }

    fn start(machine: &mut PromptStateMachine<'_>) {
        machine.handle_frame(ServerFrame::Start {
            session_id: "session-1".to_owned(),
        });
    }

    fn delta(machine: &mut PromptStateMachine<'_>, content: &str) {
        machine.handle_frame(ServerFrame::Delta {
            content: content.to_owned(),
        });
    }

    fn reconstructed(events: &[PromptEvent]) -> String {
        events
            .iter()
            .filter_map(|event| match event {
                PromptEvent::Delta { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect()
    }

    fn tool_matches(events: &[PromptEvent]) -> Vec<(&str, i64)> {
        events
            .iter()
            .filter_map(|event| match event {
                PromptEvent::Tool {
                    name, line_index, ..
                } if *line_index >= 0 => Some((name.as_str(), *line_index)),
                PromptEvent::Tool { .. } => None,
                _ => None,
            })
            .collect()
    }

    #[test]
    fn bounds_the_per_turn_control_frame_budget() {
        let mut machine = PromptStateMachine::new("request-1", "session-1", |_| {});
        for _ in 0..MAX_NON_DELTA_FRAMES {
            assert!(machine.count_control_frame(1));
        }
        assert!(!machine.count_control_frame(1));
    }

    #[test]
    fn bounds_the_per_turn_control_byte_budget() {
        let mut machine = PromptStateMachine::new("request-1", "session-1", |_| {});
        assert!(machine.count_control_frame(MAX_NON_DELTA_FRAME_BYTES));
        assert!(!machine.count_control_frame(1));
    }

    #[test]
    fn drops_oversized_tool_ids_names_and_titles() {
        let line = serde_json::json!({
            "type": "tool",
            "id": "x".repeat(300),
            "name": "n".repeat(300),
            "arguments": {},
            "mode": "prompt_user",
            "title": "t".repeat(300),
        })
        .to_string();
        let frame = parse_server_frame(&line).expect("parse").expect("frame");
        match frame {
            ServerFrame::Tool { id, name, ui, .. } => {
                assert!(id.is_none());
                assert_eq!(name.chars().count(), 128);
                assert!(ui.expect("ui").title.is_none());
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    #[test]
    fn ignores_tool_frames_before_start() {
        let (events, settled) = run(|machine| {
            machine.handle_frame(tool("web_search"));
            start(machine);
            delta(machine, "hello");
        });

        assert_eq!(event_types(&events), vec!["start", "delta"]);
        assert!(tool_matches(&events).is_empty());
        assert_eq!(reconstructed(&events), "hello");
        assert!(!settled);
    }

    #[test]
    fn ignores_tool_frames_after_a_terminal_frame() {
        let (events, settled) = run(|machine| {
            start(machine);
            machine.handle_frame(ServerFrame::Done { metadata: None });
            machine.handle_frame(tool("web_search"));
            delta(machine, "late");
        });

        assert_eq!(event_types(&events), vec!["start", "done"]);
        assert!(tool_matches(&events).is_empty());
        assert_eq!(reconstructed(&events), "");
        assert!(settled);
    }

    #[test]
    fn emits_a_tool_before_the_delta_that_introduces_its_line() {
        let (events, _settled) = run(|machine| {
            start(machine);
            machine.handle_frame(tool("web_search"));
            delta(machine, "Searching the web");
        });

        assert_eq!(event_types(&events), vec!["start", "tool", "delta"]);
        assert_eq!(tool_matches(&events), vec![("web_search", 0)]);
        match &events[1] {
            PromptEvent::Tool {
                request_id,
                session_id,
                id,
                arguments,
                truncated,
                ..
            } => {
                assert_eq!(request_id, "req-1");
                assert_eq!(session_id, "session-1");
                assert_eq!(id.as_deref(), Some("call-web_search"));
                assert_eq!(arguments, &serde_json::json!({ "query": "web_search" }));
                assert!(!truncated);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn skips_blank_lines_when_matching_tools() {
        let (events, _settled) = run(|machine| {
            start(machine);
            machine.handle_frame(tool("web_search"));
            delta(machine, "\n  \nresult");
        });

        assert_eq!(event_types(&events), vec!["start", "tool", "delta"]);
        assert_eq!(tool_matches(&events), vec![("web_search", 2)]);
        assert_eq!(reconstructed(&events), "\n  \nresult");
    }

    #[test]
    fn does_not_match_a_continuation_delta() {
        let (events, _settled) = run(|machine| {
            start(machine);
            delta(machine, "partial");
            machine.handle_frame(tool("web_search"));
            delta(machine, " continuation");
            delta(machine, "\nnext");
        });

        assert_eq!(
            event_types(&events),
            vec!["start", "delta", "delta", "tool", "delta"]
        );
        assert_eq!(tool_matches(&events), vec![("web_search", 1)]);
        assert_eq!(reconstructed(&events), "partial continuation\nnext");
    }

    #[test]
    fn matches_a_line_split_across_deltas_on_its_first_fragment() {
        let (events, _settled) = run(|machine| {
            start(machine);
            machine.handle_frame(tool("web_search"));
            delta(machine, "par");
            delta(machine, "tial\nnext");
        });

        assert_eq!(
            event_types(&events),
            vec!["start", "tool", "delta", "delta"]
        );
        assert_eq!(tool_matches(&events), vec![("web_search", 0)]);
        assert_eq!(reconstructed(&events), "partial\nnext");
    }

    #[test]
    fn counts_earlier_lines_when_indexing() {
        let (events, _settled) = run(|machine| {
            start(machine);
            delta(machine, "one\ntwo\n");
            machine.handle_frame(tool("web_search"));
            delta(machine, "three");
        });

        assert_eq!(tool_matches(&events), vec![("web_search", 2)]);
        assert_eq!(reconstructed(&events), "one\ntwo\nthree");
    }

    #[test]
    fn matches_multiple_tools_to_successive_new_lines() {
        let (events, _settled) = run(|machine| {
            start(machine);
            machine.handle_frame(tool("first"));
            machine.handle_frame(tool("second"));
            delta(machine, "alpha\nbeta");
        });

        assert_eq!(event_types(&events), vec!["start", "tool", "tool", "delta"]);
        assert_eq!(tool_matches(&events), vec![("first", 0), ("second", 1)]);
    }

    #[test]
    fn retains_unmatched_tools_for_later_deltas() {
        let (events, _settled) = run(|machine| {
            start(machine);
            machine.handle_frame(tool("first"));
            machine.handle_frame(tool("second"));
            delta(machine, "alpha");
            delta(machine, "\nbeta");
        });

        assert_eq!(
            event_types(&events),
            vec!["start", "tool", "delta", "tool", "delta"]
        );
        assert_eq!(tool_matches(&events), vec![("first", 0), ("second", 1)]);
    }

    #[test]
    fn discards_unmatched_tools_at_done() {
        let (events, settled) = run(|machine| {
            start(machine);
            machine.handle_frame(tool("web_search"));
            machine.handle_frame(ServerFrame::Done { metadata: None });
        });

        assert_eq!(event_types(&events), vec!["start", "done"]);
        assert!(tool_matches(&events).is_empty());
        assert!(settled);
    }

    #[test]
    fn clears_pending_tools_when_the_cap_is_exceeded() {
        let (events, _settled) = run(|machine| {
            start(machine);
            for _ in 0..=MAX_PENDING_TOOLS {
                machine.handle_frame(tool("web_search"));
            }
            delta(machine, "line");
        });

        assert_eq!(event_types(&events), vec!["start", "delta"]);
        assert!(tool_matches(&events).is_empty());
        assert_eq!(reconstructed(&events), "line");
    }

    #[test]
    fn empty_deltas_do_not_change_reconstructed_content() {
        let (events, _settled) = run(|machine| {
            start(machine);
            delta(machine, "");
            machine.handle_frame(tool("web_search"));
            delta(machine, "x");
            delta(machine, "");
            delta(machine, "\n");
            delta(machine, "y");
        });

        assert_eq!(tool_matches(&events), vec![("web_search", 0)]);
        assert_eq!(reconstructed(&events), "x\ny");
    }

    #[test]
    fn whitespace_only_lines_do_not_consume_tools() {
        let (events, _settled) = run(|machine| {
            start(machine);
            delta(machine, "a\n \t \n");
            machine.handle_frame(tool("web_search"));
            delta(machine, "b");
        });

        assert_eq!(tool_matches(&events), vec![("web_search", 2)]);
        assert_eq!(reconstructed(&events), "a\n \t \nb");
    }

    #[test]
    fn drops_a_tool_with_no_following_text_at_a_terminal_error() {
        let (events, settled) = run(|machine| {
            start(machine);
            delta(machine, "partial");
            machine.handle_frame(tool("web_search"));
            machine.handle_frame(ServerFrame::Error {
                message: "model overloaded".to_owned(),
            });
        });

        assert_eq!(event_types(&events), vec!["start", "delta", "error"]);
        assert!(tool_matches(&events).is_empty());
        assert_eq!(reconstructed(&events), "partial");
        assert!(settled);
    }

    #[test]
    fn shares_the_alpn3_and_hello4_protocol_constants() {
        assert_eq!(ALPN_PROTOCOL, b"iroh-channel/3".as_slice());
        assert_eq!(HELLO_PROTOCOL_VERSION, 4);
        assert_eq!(
            serde_json::to_value(HelloFrame::current()).expect("serialize"),
            serde_json::json!({
                "type": "hello",
                "protocol": 4,
                "features": ["attachments", "generative-ui", "ui-control", "blobs-out", "blobs-in", "managed-files"]
            })
        );
        assert_eq!(
            serde_json::to_value(HelloFrame::requesting_commands()).expect("serialize"),
            serde_json::json!({
                "type": "hello",
                "protocol": 4,
                "features": ["attachments", "generative-ui", "ui-control", "blobs-out", "blobs-in", "managed-files"],
                "commands": true
            })
        );
        assert_eq!(MANAGED_FILES_FEATURE, "managed-files");
    }

    #[test]
    fn serializes_bounded_managed_file_request_lines() {
        assert_eq!(
            serialize_files_list_request(None).expect("list"),
            "{\"type\":\"files_list\"}\n"
        );
        assert_eq!(
            serialize_files_list_request(Some("/home/user")).expect("list path"),
            "{\"type\":\"files_list\",\"path\":\"/home/user\"}\n"
        );
        assert_eq!(
            serialize_files_read_request("/a/b").expect("read"),
            "{\"type\":\"files_read\",\"path\":\"/a/b\"}\n"
        );
        assert_eq!(
            serialize_files_upload_request("/a/b", 5).expect("upload"),
            "{\"type\":\"files_upload\",\"path\":\"/a/b\",\"size\":5}\n"
        );
        assert_eq!(
            serialize_files_mkdir_request("/a/b").expect("mkdir"),
            "{\"type\":\"files_mkdir\",\"path\":\"/a/b\"}\n"
        );
        assert_eq!(
            serialize_files_delete_request("/a/b", true).expect("delete"),
            "{\"type\":\"files_delete\",\"path\":\"/a/b\",\"recursive\":true}\n"
        );
        assert!(
            serialize_files_list_request(Some(&"x".repeat(MAX_MANAGED_PATH_BYTES + 1))).is_err()
        );
        assert!(serialize_files_list_request(Some("")).is_err());
        assert!(serialize_files_read_request("bad\0path").is_err());
        assert!(serialize_files_upload_request("/a", 0).is_err());
        assert_eq!(
            serialize_files_upload_request("/a", MAX_MANAGED_FILE_BYTES + 1)
                .expect_err("too large")
                .message,
            "The file exceeds the 100 MiB limit."
        );
        let path = "/".to_owned() + &"a".repeat(MAX_MANAGED_PATH_BYTES - 1);
        let line = serialize_files_mkdir_request(&path).expect("max path");
        assert!(line.len() - 1 <= MAX_MANAGED_FILES_LINE_BYTES);
        assert_eq!(path.len(), MAX_MANAGED_PATH_BYTES);
    }

    #[test]
    fn parses_listings_with_roots_and_drops_malformed_items() {
        let line = r#"{
            "type":"files_list",
            "path":"/home/user",
            "parent":null,
            "can_change_path":true,
            "roots":[
                {"label":"Home","path":"/home/user"},
                {"label":"","path":"/bad"},
                {"label":"Served files","path":"/srv/files","extra":true},
                "nope"
            ],
            "entries":[
                {"name":"docs","path":"/home/user/docs","is_directory":true,"size":null,"mtime":1700000000.0,"mime_type":null},
                {"name":"bad","path":"/home/user/bad","is_directory":"yes","size":1,"mtime":null,"mime_type":null},
                {"name":"report.txt","path":"/home/user/report.txt","is_directory":false,"broken_link":true,"size":5,"mtime":1700000000,"mime_type":"text/plain","ignored":1},
                {"name":"missing","path":"/home/user/missing","is_directory":false},
                {"name":"neg","path":"/home/user/neg","is_directory":false,"size":-1,"mtime":null,"mime_type":null}
            ],
            "truncated":false,
            "future":true
        }"#;
        let listing = parse_files_list_response(line).expect("listing");
        assert_eq!(listing.path, "/home/user");
        assert_eq!(listing.parent, None);
        assert!(listing.can_change_path);
        assert_eq!(
            listing.roots,
            vec![
                ManagedFileRoot {
                    label: "Home".to_owned(),
                    path: "/home/user".to_owned()
                },
                ManagedFileRoot {
                    label: "Served files".to_owned(),
                    path: "/srv/files".to_owned()
                }
            ]
        );
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].name, "docs");
        assert_eq!(listing.entries[0].size, None);
        assert_eq!(listing.entries[0].mime_type, None);
        assert_eq!(listing.entries[1].broken_link, Some(true));
        assert_eq!(listing.entries[1].size, Some(5));
        assert_eq!(listing.entries[1].mime_type.as_deref(), Some("text/plain"));
        assert_eq!(listing.truncated, None);

        let serialized = serde_json::to_value(&listing).expect("serialize");
        assert!(serialized.get("canChangePath").is_some());
        assert!(serialized.get("can_change_path").is_none());
        assert_eq!(serialized["entries"][1]["isDirectory"], false);
        assert_eq!(serialized["entries"][1]["brokenLink"], true);
        assert_eq!(serialized["entries"][1]["mimeType"], "text/plain");
        assert_eq!(serialized["entries"][0]["size"], Value::Null);
    }

    #[test]
    fn bounds_and_rejects_malformed_listings() {
        let entries: Vec<Value> = (0..MAX_FILES_ENTRIES + 2)
            .map(|index| {
                serde_json::json!({
                    "name": format!("f{index}"),
                    "path": format!("/home/f{index}"),
                    "is_directory": false,
                    "size": 0,
                    "mtime": null,
                    "mime_type": null
                })
            })
            .collect();
        let listing = serde_json::json!({
            "type": "files_list",
            "path": "/home",
            "parent": "/",
            "can_change_path": false,
            "roots": [{"label": "Files", "path": "/home"}],
            "entries": entries
        });
        let parsed = parse_files_list_response(&listing.to_string()).expect("listing");
        assert_eq!(parsed.entries.len(), MAX_FILES_ENTRIES);
        assert_eq!(parsed.truncated, Some(true));

        for invalid in [
            "not json",
            "[]",
            r#"{"type":"delta","content":"x"}"#,
            r#"{"type":"files_list","path":"","parent":null,"can_change_path":true,"roots":[],"entries":[]}"#,
            r#"{"type":"files_list","path":"/a","parent":null,"can_change_path":true,"roots":{},"entries":[]}"#,
            r#"{"type":"files_list","path":"/a","parent":null,"can_change_path":true,"roots":[],"entries":{}}"#,
            r#"{"type":"files_list","path":"/a","can_change_path":true,"roots":[],"entries":[]}"#,
            r#"{"type":"files_list","path":"/a","parent":null,"can_change_path":"yes","roots":[],"entries":[]}"#,
            r#"{"type":"files_list","path":"/a","parent":null,"can_change_path":true,"roots":[],"entries":[],"truncated":"yes"}"#,
        ] {
            assert_eq!(
                parse_files_list_response(invalid).expect_err(invalid).code,
                ErrorCode::Protocol,
                "{invalid}"
            );
        }
        let oversized = format!(
            r#"{{"type":"files_list","path":"/a","parent":null,"can_change_path":true,"roots":[],"entries":[],"x":"{}"}}"#,
            "x".repeat(MAX_FILES_LIST_BYTES)
        );
        assert_eq!(
            parse_files_list_response(&oversized)
                .expect_err("oversize")
                .code,
            ErrorCode::Protocol
        );
    }

    #[test]
    fn maps_every_stable_managed_files_error_code() {
        let cases = [
            (
                "managed_files_unavailable",
                ErrorCode::Server,
                "File management is not supported by this server.",
            ),
            (
                "invalid_path",
                ErrorCode::Configuration,
                "The file path is invalid.",
            ),
            (
                "path_forbidden",
                ErrorCode::Server,
                "That location is not available.",
            ),
            (
                "not_found",
                ErrorCode::NotFound,
                "The file or folder was not found.",
            ),
            ("not_a_file", ErrorCode::Server, "That item is not a file."),
            (
                "not_a_directory",
                ErrorCode::Server,
                "That item is not a folder.",
            ),
            (
                "conflict",
                ErrorCode::Server,
                "An item with that name already exists.",
            ),
            (
                "directory_not_empty",
                ErrorCode::Server,
                "The folder is not empty.",
            ),
            (
                "file_too_large",
                ErrorCode::Configuration,
                "The file exceeds the 100 MiB limit.",
            ),
            (
                "io_error",
                ErrorCode::Server,
                "The server could not complete the file operation.",
            ),
            (
                "internal_error",
                ErrorCode::Server,
                "The server could not complete the file operation.",
            ),
            (
                "timeout",
                ErrorCode::Timeout,
                "The file operation timed out.",
            ),
            (
                "rate_limited",
                ErrorCode::Busy,
                "The server is busy. Try again shortly.",
            ),
            (
                "invalid_prompt",
                ErrorCode::Protocol,
                "The server rejected the file request.",
            ),
            (
                "prompt_too_large",
                ErrorCode::Protocol,
                "The server rejected the file request.",
            ),
        ];
        for (code, expected_code, expected_message) in cases {
            let error = managed_files_error(code);
            assert_eq!(error.code, expected_code, "{code}");
            assert_eq!(error.message, expected_message, "{code}");
            let frame = serde_json::json!({"type": "error", "message": code});
            let parsed = parse_files_mkdir_response(&frame.to_string()).expect_err(code);
            assert_eq!(parsed.code, expected_code);
            assert_eq!(parsed.message, expected_message);
            assert!(!parsed.message.contains('/'), "no path leaks for {code}");
        }
        let unknown = parse_files_list_response(
            &serde_json::json!({"type":"error","message":"/secret/host/path exploded"}).to_string(),
        )
        .expect_err("unknown");
        assert_eq!(unknown.code, ErrorCode::Server);
        assert_eq!(unknown.message, "The server rejected the file operation.");
    }

    #[test]
    fn parses_read_upload_mkdir_and_delete_responses() {
        let header = parse_files_read_start_response(
            r#"{"type":"files_read_start","path":"/a/b.txt","name":"b.txt","size":5,"mime_type":"text/plain"}"#,
        )
        .expect("header");
        assert_eq!(header.path, "/a/b.txt");
        assert_eq!(header.name, "b.txt");
        assert_eq!(header.size, 5);
        assert_eq!(header.mime_type, "text/plain");
        assert_eq!(
            parse_files_read_start_response(&format!(
                r#"{{"type":"files_read_start","path":"/a","name":"a","size":{},"mime_type":"text/plain"}}"#,
                MAX_MANAGED_FILE_BYTES + 1
            ))
            .expect_err("too large")
            .message,
            "The file exceeds the 100 MiB limit."
        );
        for invalid in [
            r#"{"type":"files_read_start","path":"/a","name":"a","size":-1,"mime_type":"text/plain"}"#,
            r#"{"type":"files_read_start","path":"/a","name":"","size":0,"mime_type":"text/plain"}"#,
            r#"{"type":"files_read_start","path":"/a","name":"a","size":1,"mime_type":""}"#,
            r#"{"type":"files_read_start","path":"/a","name":"a","size":1.5,"mime_type":"text/plain"}"#,
        ] {
            assert_eq!(
                parse_files_read_start_response(invalid)
                    .expect_err(invalid)
                    .code,
                ErrorCode::Protocol
            );
        }
        assert_eq!(
            parse_files_upload_ready_response(r#"{"type":"files_upload_ready","path":"/a"}"#)
                .expect("ready"),
            "/a"
        );
        assert!(parse_files_upload_ready_response(r#"{"type":"files_upload_ready"}"#).is_err());

        let entry = r#"{"name":"new.txt","path":"/a/new.txt","is_directory":false,"size":5,"mtime":1,"mime_type":"text/plain"}"#;
        let upload = parse_files_upload_response(&format!(
            r#"{{"type":"files_upload","path":"/a/new.txt","entry":{entry}}}"#
        ))
        .expect("upload");
        assert_eq!(upload.path, "/a/new.txt");
        assert_eq!(upload.entry.size, Some(5));
        let mkdir = parse_files_mkdir_response(&format!(
            r#"{{"type":"files_mkdir","path":"/a/dir","entry":{}}}"#,
            r#"{"name":"dir","path":"/a/dir","is_directory":true,"size":null,"mtime":null,"mime_type":null}"#
        ))
        .expect("mkdir");
        assert_eq!(mkdir.entry.name, "dir");
        assert!(parse_files_upload_response(&format!(
            r#"{{"type":"files_upload","path":"/a/new.txt","entry":{{"name":"x"}}}}"#
        ))
        .is_err());

        assert_eq!(
            parse_files_delete_response(r#"{"type":"files_delete","path":"/a","deleted":true}"#)
                .expect("delete"),
            "/a"
        );
        assert!(parse_files_delete_response(
            r#"{"type":"files_delete","path":"/a","deleted":false}"#
        )
        .is_err());
    }

    #[test]
    fn serializes_the_models_request_as_one_bounded_frame() {
        assert_eq!(
            serialize_models_request("session-1"),
            "{\"type\":\"models\",\"session_id\":\"session-1\"}\n"
        );
    }

    #[test]
    fn parses_and_bounds_the_model_catalog() {
        let line = serde_json::json!({
            "type": "models",
            "providers": [
                {
                    "slug": "openai",
                    "name": "OpenAI",
                    "models": ["gpt-5.1", "", "x".repeat(MAX_MODEL_ID_CHARS + 1)],
                    "total_models": 2,
                    "is_current": true,
                    "base_url": "https://secret.example",
                    "api_key": "secret"
                },
                {
                    "slug": "",
                    "name": "Empty slug",
                    "models": [],
                    "total_models": 0,
                    "is_current": false
                },
                {
                    "slug": "anthropic",
                    "name": "Anthropic",
                    "models": ["claude-sonnet"],
                    "total_models": 1,
                    "is_current": false
                }
            ],
            "current_model": "gpt-5.1",
            "current_provider": "openai",
            "unknown": true
        })
        .to_string();

        let catalog = parse_model_catalog(&line).expect("catalog");
        assert_eq!(catalog.providers.len(), 2);
        assert_eq!(catalog.providers[0].slug, "openai");
        assert_eq!(catalog.providers[0].models, vec!["gpt-5.1".to_owned()]);
        assert_eq!(catalog.providers[0].total_models, 2);
        assert!(catalog.providers[0].is_current);
        assert_eq!(catalog.providers[0].modes, None);
        assert_eq!(catalog.current_model, "gpt-5.1");
        assert_eq!(catalog.current_provider, "openai");
        assert_eq!(catalog.current_mode, None);
        assert_eq!(
            serde_json::to_value(&catalog).expect("serialize")["providers"][0].get("base_url"),
            None
        );
    }

    #[test]
    fn parses_and_bounds_model_modes() {
        let long = "m".repeat(MAX_MODEL_MODE_NAME_CHARS + 1);
        let mut mode_list: Vec<Value> = vec![
            serde_json::json!("ok"),
            serde_json::json!(""),
            serde_json::json!(3),
            Value::Null,
            serde_json::json!(long),
        ];
        mode_list.extend(std::iter::repeat(serde_json::json!("x")).take(MAX_MODES_PER_MODEL + 4));
        let line = serde_json::json!({
            "type": "models",
            "providers": [
                {
                    "slug": "openai",
                    "name": "OpenAI",
                    "models": ["gpt-5.1", "gpt-4"],
                    "total_models": 2,
                    "is_current": true,
                    "modes": {
                        "gpt-5.1": Value::Array(mode_list.clone()),
                        "gpt-4": "not-a-list",
                        "ghost": ["sneaky"]
                    }
                }
            ],
            "current_model": "gpt-5.1",
            "current_provider": "openai",
            "current_mode": "thinking"
        })
        .to_string();

        let catalog = parse_model_catalog(&line).expect("catalog");
        let modes = catalog.providers[0].modes.as_ref().expect("modes");
        let expected: Vec<String> = std::iter::once("ok".to_owned())
            .chain(std::iter::repeat("x".to_owned()).take(MAX_MODES_PER_MODEL - 1))
            .collect();
        assert_eq!(modes.get("gpt-5.1"), Some(&expected));
        assert!(!modes.contains_key("gpt-4"));
        assert!(!modes.contains_key("ghost"));
        assert_eq!(catalog.current_mode.as_deref(), Some("thinking"));
    }

    #[test]
    fn bounds_the_current_mode() {
        let long = serde_json::json!("m".repeat(MAX_MODEL_MODE_NAME_CHARS + 5));
        let line = serde_json::json!({
            "type": "models",
            "providers": [],
            "current_model": "",
            "current_provider": "",
            "current_mode": long
        })
        .to_string();
        let catalog = parse_model_catalog(&line).expect("catalog");
        assert_eq!(
            catalog
                .current_mode
                .as_deref()
                .map(|mode| mode.chars().count()),
            Some(MAX_MODEL_MODE_NAME_CHARS)
        );

        let line = serde_json::json!({
            "type": "models",
            "providers": [],
            "current_model": "",
            "current_provider": "",
            "current_mode": 7
        })
        .to_string();
        let catalog = parse_model_catalog(&line).expect("catalog");
        assert_eq!(catalog.current_mode, None);
    }

    #[test]
    fn rejects_a_wrong_model_catalog_type_and_surfaces_server_errors() {
        assert_eq!(
            parse_model_catalog(r#"{"type":"start","session_id":"s"}"#)
                .expect_err("wrong type")
                .code,
            ErrorCode::Protocol
        );
        assert_eq!(
            parse_model_catalog(r#"{"type":"models"}"#)
                .expect_err("missing providers")
                .code,
            ErrorCode::Protocol
        );
        let error = parse_model_catalog(
            r#"{"type":"error","code":"model_catalog_unavailable","message":"no catalog"}"#,
        )
        .expect_err("server error");
        assert_eq!(error.code, ErrorCode::Server);
        assert_eq!(error.message, "no catalog");
    }

    #[test]
    fn trims_oversized_model_catalogs_in_provider_order() {
        let providers: Vec<Value> = (0..MAX_MODEL_PROVIDERS + 2)
            .map(|index| {
                serde_json::json!({
                    "slug": format!("provider-{index}"),
                    "name": "",
                    "models": vec!["model"; MAX_MODELS_PER_PROVIDER + 1],
                    "total_models": MAX_MODEL_TOTAL,
                    "is_current": false
                })
            })
            .collect();
        let line = serde_json::json!({
            "type": "models",
            "providers": providers,
            "current_model": "x".repeat(MAX_MODEL_CURRENT_CHARS + 1),
            "current_provider": ""
        })
        .to_string();

        let catalog = parse_model_catalog(&line).expect("bounded catalog");
        // The total model cap is reached before the provider cap.
        assert_eq!(
            catalog.providers.len(),
            MAX_MODEL_IDS / MAX_MODELS_PER_PROVIDER
        );
        assert_eq!(catalog.providers[0].models.len(), MAX_MODELS_PER_PROVIDER);
        assert_eq!(
            catalog
                .providers
                .iter()
                .map(|provider| provider.models.len())
                .sum::<usize>(),
            MAX_MODEL_IDS
        );
        assert_eq!(
            catalog.current_model.chars().count(),
            MAX_MODEL_CURRENT_CHARS
        );
        assert_eq!(catalog.providers[0].slug, "provider-0");
    }

    #[test]
    fn parses_a_valid_file_ref_and_skips_invalid_ones() {
        let valid = r#"{"type":"file_ref","id":"file-1","tool_call_id":"call-1","name":"backup.tar","mime":"application/x-tar","size":4096,"ticket":"blob-ticket"}"#;
        assert_eq!(
            parse_server_frame(valid).expect("file ref").expect("frame"),
            ServerFrame::FileRef {
                id: "file-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                name: "backup.tar".to_owned(),
                mime: "application/x-tar".to_owned(),
                size: 4096,
                preview: None,
                ticket: "blob-ticket".to_owned(),
            }
        );

        for line in [
            r#"{"type":"file_ref","id":"bad id","tool_call_id":"c","name":"a","mime":"text/plain","size":1,"ticket":"t"}"#,
            r#"{"type":"file_ref","id":"a","tool_call_id":"","name":"a","mime":"text/plain","size":1,"ticket":"t"}"#,
            r#"{"type":"file_ref","id":"a","tool_call_id":"c","name":"..","mime":"text/plain","size":1,"ticket":"t"}"#,
            r#"{"type":"file_ref","id":"a","tool_call_id":"c","name":"a/b","mime":"text/plain","size":1,"ticket":"t"}"#,
            r#"{"type":"file_ref","id":"a","tool_call_id":"c","name":"a","mime":"","size":1,"ticket":"t"}"#,
            r#"{"type":"file_ref","id":"a","tool_call_id":"c","name":"a","mime":"text/plain","size":0,"ticket":"t"}"#,
            r#"{"type":"file_ref","id":"a","tool_call_id":"c","name":"a","mime":"text/plain","size":1,"ticket":""}"#,
            r#"{"type":"file_ref","id":"a","tool_call_id":"c","name":"a","mime":"text/plain","size":1,"ticket":5}"#,
        ] {
            assert!(
                parse_server_frame(line).expect("valid JSON").is_none(),
                "expected invalid file_ref to be ignored: {line}"
            );
        }

        let oversized = format!(
            r#"{{"type":"file_ref","id":"a","tool_call_id":"c","name":"a","mime":"text/plain","size":1,"ticket":"{}"}}"#,
            "x".repeat(MAX_FILE_REF_BYTES)
        );
        assert!(parse_server_frame(&oversized)
            .expect("valid JSON")
            .is_none());
    }

    #[test]
    fn parses_valid_file_ref_preview_and_ignores_invalid_previews() {
        let base = serde_json::json!({
            "type": "file_ref",
            "id": "file-1",
            "tool_call_id": "call-1",
            "name": "backup.tar",
            "mime": "application/x-tar",
            "size": 4096,
            "ticket": "blob-ticket",
        });

        let preview = "/9j/AA==";
        let mut valid = base.clone();
        valid["preview"] = serde_json::json!(preview);
        match parse_server_frame(&valid.to_string())
            .expect("valid json")
            .expect("frame")
        {
            ServerFrame::FileRef {
                preview: parsed,
                ticket,
                name,
                ..
            } => {
                assert_eq!(parsed.as_deref(), Some(preview));
                assert_eq!(ticket, "blob-ticket");
                assert_eq!(name, "backup.tar");
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        let mut max_raw = vec![0u8; 24576];
        max_raw[..3].copy_from_slice(&[0xFF, 0xD8, 0xFF]);
        let max_preview = STANDARD.encode(&max_raw);
        assert_eq!(max_preview.len(), FILE_REF_PREVIEW_MAX_CHARS);
        let mut max_frame = base.clone();
        max_frame["preview"] = serde_json::json!(max_preview);
        match parse_server_frame(&max_frame.to_string())
            .expect("valid json")
            .expect("frame")
        {
            ServerFrame::FileRef { preview, .. } => assert_eq!(preview, Some(max_preview)),
            other => panic!("unexpected frame: {other:?}"),
        }

        let mut oversized_raw = vec![0u8; 24577];
        oversized_raw[..3].copy_from_slice(&[0xFF, 0xD8, 0xFF]);
        let oversized = STANDARD.encode(&oversized_raw);
        assert!(oversized.len() > FILE_REF_PREVIEW_MAX_CHARS);
        let non_jpeg = STANDARD.encode(b"plain text");
        for bad in [
            serde_json::json!(""),
            serde_json::json!("not base64!"),
            serde_json::json!(42),
            serde_json::json!(non_jpeg),
            serde_json::json!(oversized),
        ] {
            let mut line = base.clone();
            line["preview"] = bad;
            match parse_server_frame(&line.to_string())
                .expect("valid json")
                .expect("frame")
            {
                ServerFrame::FileRef {
                    preview,
                    name,
                    size,
                    ticket,
                    ..
                } => {
                    assert_eq!(preview, None);
                    assert_eq!(name, "backup.tar");
                    assert_eq!(size, 4096);
                    assert_eq!(ticket, "blob-ticket");
                }
                other => panic!("unexpected frame: {other:?}"),
            }
        }
    }

    #[test]
    fn stored_file_refs_validate_and_round_trip_previews() {
        let valid = "/9j/AA==";
        let value = serde_json::json!({
            "id": "file-1",
            "toolCallId": "call-1",
            "name": "photo.png",
            "mime": "image/png",
            "size": 4096,
            "preview": valid,
        });
        let parsed = StoredFileRef::from_value(&value).expect("valid stored ref");
        assert_eq!(parsed.preview.as_deref(), Some(valid));
        let serialized = serde_json::to_value(&parsed).expect("serialize");
        assert_eq!(serialized["preview"], valid);
        assert_eq!(
            serde_json::from_value::<StoredFileRef>(serialized).expect("deserialize"),
            parsed
        );

        let legacy = serde_json::json!({
            "id": "file-1",
            "toolCallId": "call-1",
            "name": "photo.png",
            "mime": "image/png",
            "size": 4096,
        });
        let legacy_parsed = StoredFileRef::from_value(&legacy).expect("legacy ref");
        assert_eq!(legacy_parsed.preview, None);
        assert!(serde_json::to_value(&legacy_parsed)
            .expect("serialize")
            .get("preview")
            .is_none());
        let legacy_message: StoredMessage = serde_json::from_value(serde_json::json!({
            "id": "m1",
            "role": "assistant",
            "content": "x",
            "createdAt": "2026-01-01T00:00:00.000Z",
            "status": "complete",
            "files": [legacy],
        }))
        .expect("legacy stored message");
        assert_eq!(legacy_message.files.expect("files")[0].preview, None);

        let invalid_previews = [
            serde_json::json!(42),
            serde_json::json!("not base64!"),
            serde_json::json!(""),
            serde_json::json!(STANDARD.encode(b"plain text")),
            serde_json::json!("A".repeat(FILE_REF_PREVIEW_MAX_CHARS + 4)),
        ];
        for preview in invalid_previews {
            let with_invalid = serde_json::json!({
                "id": "file-1",
                "toolCallId": "call-1",
                "name": "photo.png",
                "mime": "image/png",
                "size": 4096,
                "preview": preview,
            });
            let parsed = StoredFileRef::from_value(&with_invalid).expect("file retained");
            assert_eq!(parsed.id, "file-1");
            assert_eq!(parsed.preview, None);
        }
    }

    #[test]
    fn file_ref_event_serializes_without_the_ticket() {
        let event = PromptEvent::FileRef {
            request_id: "request-1".to_owned(),
            session_id: "session-1".to_owned(),
            id: "file-1".to_owned(),
            tool_call_id: "call-1".to_owned(),
            name: "backup.tar".to_owned(),
            mime: "application/x-tar".to_owned(),
            size: 4096,
            preview: Some("/9j/AA==".to_owned()),
            ticket: "secret-ticket".to_owned(),
        };
        let value = serde_json::to_value(event).expect("serialize");
        assert_eq!(
            value,
            serde_json::json!({
                "type": "file_ref",
                "requestId": "request-1",
                "sessionId": "session-1",
                "id": "file-1",
                "toolCallId": "call-1",
                "name": "backup.tar",
                "mime": "application/x-tar",
                "size": 4096,
                "preview": "/9j/AA=="
            })
        );
        assert!(!value.to_string().contains("secret-ticket"));

        let without_preview = serde_json::to_value(PromptEvent::FileRef {
            request_id: "request-2".to_owned(),
            session_id: "session-2".to_owned(),
            id: "file-2".to_owned(),
            tool_call_id: "call-2".to_owned(),
            name: "backup.tar".to_owned(),
            mime: "application/x-tar".to_owned(),
            size: 4096,
            preview: None,
            ticket: String::new(),
        })
        .expect("serialize");
        assert!(without_preview.get("preview").is_none());
    }

    #[test]
    fn emits_each_file_ref_once_before_done() {
        let (events, settled) = run(|machine| {
            start(machine);
            machine.handle_frame(ServerFrame::FileRef {
                id: "file-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                name: "backup.tar".to_owned(),
                mime: "application/x-tar".to_owned(),
                size: 4096,
                preview: None,
                ticket: "ticket".to_owned(),
            });
            machine.handle_frame(ServerFrame::FileRef {
                id: "file-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                name: "backup.tar".to_owned(),
                mime: "application/x-tar".to_owned(),
                size: 4096,
                preview: None,
                ticket: "ticket".to_owned(),
            });
            machine.handle_frame(ServerFrame::Done { metadata: None });
        });

        assert_eq!(event_types(&events), vec!["start", "file_ref", "done"]);
        assert!(settled);
    }

    #[test]
    fn ui_tool_metadata_round_trips_with_snake_case_modes() {
        let metadata = UiToolMetadata {
            mode: UiToolMode::PromptUser,
            title: Some("Pick one".to_owned()),
            display: Some(UiToolDisplay::Standalone),
        };
        let value = serde_json::to_value(&metadata).expect("serialize");
        assert_eq!(
            value,
            serde_json::json!({
                "mode": "prompt_user",
                "title": "Pick one",
                "display": "standalone"
            })
        );
        assert_eq!(
            serde_json::from_value::<UiToolMetadata>(value).expect("deserialize"),
            metadata
        );

        for (mode, name) in [
            (UiToolMode::Present, "present"),
            (UiToolMode::PromptUser, "prompt_user"),
            (UiToolMode::RenderSpec, "render_spec"),
        ] {
            let value = serde_json::to_value(mode).expect("mode");
            assert_eq!(value, serde_json::json!(name));
            assert_eq!(
                serde_json::from_value::<UiToolMode>(value).expect("mode"),
                mode
            );
        }

        assert!(serde_json::from_value::<UiToolMode>(serde_json::json!("unknown")).is_err());

        let minimal: UiToolMetadata =
            serde_json::from_value(serde_json::json!({ "mode": "present" })).expect("minimal");
        assert_eq!(minimal.title, None);
        assert_eq!(minimal.display, None);
    }

    #[test]
    fn parses_a_tool_frame_with_ui_metadata() {
        let frame = parse_server_frame(
            r#"{"type":"tool","id":"call-1","name":"prompt_user","arguments":{},"mode":"prompt_user","title":"Choose","display":"inline","request_id":"ui-1"}"#,
        )
        .expect("tool")
        .expect("frame");

        match frame {
            ServerFrame::Tool {
                ui, ui_request_id, ..
            } => {
                assert_eq!(
                    ui,
                    Some(UiToolMetadata {
                        mode: UiToolMode::PromptUser,
                        title: Some("Choose".to_owned()),
                        display: Some(UiToolDisplay::Inline),
                    })
                );
                assert_eq!(ui_request_id.as_deref(), Some("ui-1"));
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    #[test]
    fn drops_malformed_ui_metadata_but_keeps_the_tool_frame() {
        for (mode, display) in [
            (r#""present""#, None),
            (r#""unknown""#, None),
            ("5", None),
            (r#""present""#, Some("popup")),
        ] {
            let line = match display {
                Some(display) => format!(
                    r#"{{"type":"tool","name":"prompt_user","arguments":{{}},"mode":{mode},"display":"{display}"}}"#
                ),
                None => format!(
                    r#"{{"type":"tool","name":"prompt_user","arguments":{{}},"mode":{mode}}}"#
                ),
            };
            match parse_server_frame(&line).expect("tool").expect("frame") {
                ServerFrame::Tool { ui, .. } => {
                    if mode == r#""present""# {
                        let ui = ui.expect("present mode");
                        assert_eq!(ui.mode, UiToolMode::Present);
                        assert_eq!(ui.display, None, "invalid display is dropped: {line}");
                    } else {
                        assert_eq!(ui, None, "line: {line}");
                    }
                }
                other => panic!("unexpected frame: {other:?}"),
            }
        }
    }

    #[test]
    fn parses_tool_wait_and_tool_result_frames() {
        let wait = parse_server_frame(
            r#"{"type":"tool_wait","request_id":"ui-1","tool_call_id":"call-1","mode":"prompt_user"}"#,
        )
        .expect("tool_wait")
        .expect("frame");
        assert_eq!(
            wait,
            ServerFrame::ToolWait {
                ui_request_id: "ui-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                response_type: UiResponseType::Answer,
            }
        );

        let explicit = parse_server_frame(
            r#"{"type":"tool_wait","request_id":"ui-1","tool_call_id":"call-1","response_type":"spec_validation"}"#,
        )
        .expect("tool_wait")
        .expect("frame");
        assert_eq!(
            explicit,
            ServerFrame::ToolWait {
                ui_request_id: "ui-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                response_type: UiResponseType::SpecValidation,
            }
        );

        let result = parse_server_frame(
            r#"{"type":"tool_result","request_id":"ui-1","tool_call_id":"call-1","result":{"value":"yes"}}"#,
        )
        .expect("tool_result")
        .expect("frame");
        assert_eq!(
            result,
            ServerFrame::ToolResult {
                ui_request_id: "ui-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                result: Some(serde_json::json!({ "value": "yes" })),
            }
        );

        let bare_result = parse_server_frame(
            r#"{"type":"tool_result","request_id":"ui-1","tool_call_id":"call-1"}"#,
        )
        .expect("tool_result")
        .expect("frame");
        assert_eq!(
            bare_result,
            ServerFrame::ToolResult {
                ui_request_id: "ui-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                result: None,
            }
        );
    }

    #[test]
    fn ignores_malformed_tool_wait_and_tool_result_frames() {
        for line in [
            r#"{"type":"tool_wait"}"#,
            r#"{"type":"tool_wait","request_id":"ui-1","tool_call_id":""}"#,
            r#"{"type":"tool_wait","request_id":"ui-1","tool_call_id":5,"mode":"prompt_user"}"#,
            r#"{"type":"tool_wait","request_id":"ui-1","tool_call_id":"c"}"#,
            r#"{"type":"tool_wait","tool_call_id":"c","mode":"prompt_user"}"#,
            r#"{"type":"tool_wait","request_id":"ui-1","tool_call_id":"c","mode":"unknown"}"#,
            r#"{"type":"tool_result"}"#,
            r#"{"type":"tool_result","request_id":"ui-1","tool_call_id":null}"#,
            r#"{"type":"tool_result","tool_call_id":"c"}"#,
        ] {
            assert!(
                parse_server_frame(line).expect("usable JSON").is_none(),
                "expected malformed frame to be ignored: {line}"
            );
        }
    }

    #[test]
    fn tool_wait_and_tool_result_do_not_complete_the_turn() {
        let (events, settled) = run(|machine| {
            start(machine);
            machine.handle_frame(ServerFrame::ToolWait {
                ui_request_id: "ui-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                response_type: UiResponseType::Answer,
            });
            delta(machine, "hello");
            machine.handle_frame(ServerFrame::ToolResult {
                ui_request_id: "ui-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                result: Some(serde_json::json!({ "value": "yes" })),
            });
            machine.handle_frame(ServerFrame::Done { metadata: None });
        });

        assert_eq!(
            event_types(&events),
            vec!["start", "tool_wait", "delta", "tool_result", "done"]
        );
        assert_eq!(reconstructed(&events), "hello");
        assert!(settled);
    }

    #[test]
    fn serializes_a_ui_response_control_frame() {
        let frame = UiResponseFrame {
            kind: UiResponseFrame::KIND,
            request_id: "req-1".to_owned(),
            tool_call_id: "call-1".to_owned(),
            response_type: UiResponseType::Answer,
            payload: serde_json::json!({ "value": "yes" }),
        };
        let value = serde_json::to_value(&frame).expect("serialize");
        assert_eq!(
            value,
            serde_json::json!({
                "type": "ui_response",
                "request_id": "req-1",
                "tool_call_id": "call-1",
                "response_type": "answer",
                "payload": { "value": "yes" }
            })
        );

        let validation = serde_json::to_value(UiResponseType::SpecValidation).expect("mode");
        assert_eq!(validation, serde_json::json!("spec_validation"));
    }
    #[test]
    fn emits_ui_tool_frames_unbound_and_in_arrival_order() {
        let (events, settled) = run(|machine| {
            start(machine);
            machine.handle_frame(ServerFrame::Tool {
                id: Some("call-ui".to_owned()),
                name: "prompt_user".to_owned(),
                arguments: serde_json::json!({ "question": "Continue?" }),
                truncated: false,
                ui: Some(UiToolMetadata {
                    mode: UiToolMode::PromptUser,
                    title: Some("Choose".to_owned()),
                    display: Some(UiToolDisplay::Inline),
                }),
                ui_request_id: Some("ui-1".to_owned()),
            });
            machine.handle_frame(tool("web_search"));
            delta(machine, "Running a search\n");
            machine.handle_frame(ServerFrame::Done { metadata: None });
        });

        assert_eq!(
            event_types(&events),
            vec!["start", "tool", "tool", "delta", "done"]
        );
        match &events[1] {
            PromptEvent::Tool {
                name,
                line_index,
                ui,
                ui_request_id,
                ..
            } => {
                assert_eq!(name, "prompt_user");
                assert_eq!(*line_index, -1);
                assert_eq!(ui.as_ref().map(|ui| ui.mode), Some(UiToolMode::PromptUser));
                assert_eq!(ui_request_id.as_deref(), Some("ui-1"));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(tool_matches(&events), vec![("web_search", 0)]);
        assert!(settled);
    }
}
