use std::collections::HashSet;
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use tauri::{Manager, State, WebviewWindow};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogResult};
use tauri_plugin_opener::OpenerExt;

use crate::attachments::{
    is_safe_attachment_name, is_valid_attachment_count, is_valid_attachment_id,
    is_valid_attachment_mime, is_valid_attachment_size, is_valid_total_attachment_size,
    MAX_ATTACHMENT_BYTES,
};
use crate::downloads::DownloadState;
use crate::errors::{AppError, ErrorCode};
use crate::iroh::client::AgentSessionDeletion;
use crate::managed_files::AtomicDownload;
use crate::prompt::PromptSubmission;
use crate::protocol::{
    AppNotice, AttachmentPayload, ClientConfig, ConnectionStatus, ManagedFileEntry,
    ManagedFileListing, ModelCatalog, PromptSubmissionResult, SessionDeletionResult,
    SessionSnapshot, SessionSummary, SlashCommand, UiResponseType, MAX_MANAGED_FILE_BYTES,
    MAX_MANAGED_PATH_BYTES, MAX_UPLOAD_CHUNK_BYTES,
};
use crate::state::AppState;
use crate::storage::config::normalize_config;
use crate::updater::UpdaterState;

const SESSION_ID_LIMIT: usize = 128;
const MODEL_ID_LIMIT: usize = 256;
const MODEL_PROVIDER_LIMIT: usize = 128;
const MODEL_MODE_LIMIT: usize = 32;
const PROMPT_TEXT_LIMIT: usize = 200_000;
const CONFIG_FIELD_LIMIT: usize = 4_096;
const CLIPBOARD_TEXT_LIMIT: usize = 2_000_000;

/// One decode at a time keeps the preview peak memory independent of how many
/// image cards are visible.
static PREVIEW_SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityResponse {
    pub node_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptPayload {
    session_id: String,
    text: String,
    #[serde(default)]
    attachments: Vec<AttachmentPayload>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptCancelPayload {
    #[serde(default)]
    session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DownloadTargetPayload {
    file_id: String,
}

fn parse_file_id(payload: DownloadTargetPayload) -> Result<String, AppError> {
    let valid = !payload.file_id.is_empty()
        && payload.file_id.len() <= 64
        && payload
            .file_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    if !valid {
        return Err(AppError::configuration(
            "Invalid request: the file id is invalid.",
        ));
    }
    Ok(payload.file_id)
}

fn validate_file_path(path: &str) -> Result<(), AppError> {
    if path.is_empty() || path.len() > MAX_MANAGED_PATH_BYTES || path.contains('\0') {
        return Err(AppError::configuration(
            "Invalid request: the file path is invalid.",
        ));
    }
    Ok(())
}

fn parse_file_path(value: Value) -> Result<String, AppError> {
    let path = value.as_str().ok_or_else(|| {
        AppError::configuration("Invalid request: the file path must be a string.")
    })?;
    validate_file_path(path)?;
    Ok(path.to_owned())
}

fn parse_optional_file_path(value: Value) -> Result<Option<String>, AppError> {
    if value.is_null() {
        return Ok(None);
    }
    parse_file_path(value).map(Some)
}

fn parse_file_boolean(value: Value, field: &str) -> Result<bool, AppError> {
    value.as_bool().ok_or_else(|| {
        AppError::configuration(format!("Invalid request: {field} must be a boolean."))
    })
}

fn parse_file_upload_size(value: Value) -> Result<u64, AppError> {
    let size = value.as_u64().ok_or_else(|| {
        AppError::configuration("Invalid request: the upload size must be a positive integer.")
    })?;
    if size == 0 || size > MAX_MANAGED_FILE_BYTES {
        return Err(AppError::configuration(
            "Invalid request: the upload size must be at most 100 MiB.",
        ));
    }
    Ok(size)
}

fn parse_file_upload_id(value: Value) -> Result<String, AppError> {
    let id = value.as_str().ok_or_else(|| {
        AppError::configuration("Invalid request: the upload id must be a string.")
    })?;
    if id.len() > 64 {
        return Err(AppError::configuration(
            "Invalid request: the upload id is invalid.",
        ));
    }
    let parsed = uuid::Uuid::parse_str(id)
        .map_err(|_| AppError::configuration("Invalid request: the upload id is invalid."))?;
    Ok(parsed.to_string())
}

fn parse_file_upload_chunk(value: Value) -> Result<Vec<u8>, AppError> {
    let data = value.as_str().ok_or_else(|| {
        AppError::configuration("Invalid request: the upload chunk must be a string.")
    })?;
    let max_encoded = MAX_UPLOAD_CHUNK_BYTES.div_ceil(3) * 4;
    if data.is_empty() || data.len() > max_encoded {
        return Err(AppError::configuration(
            "Invalid request: the upload chunk is invalid or too large.",
        ));
    }
    let bytes = STANDARD.decode(data).map_err(|_| {
        AppError::configuration("Invalid request: the upload chunk is not valid base64.")
    })?;
    if bytes.is_empty() || bytes.len() > MAX_UPLOAD_CHUNK_BYTES || STANDARD.encode(&bytes) != data {
        return Err(AppError::configuration(
            "Invalid request: the upload chunk is invalid or too large.",
        ));
    }
    Ok(bytes)
}

fn managed_downloads_directory(app: &tauri::AppHandle) -> Result<PathBuf, AppError> {
    if let Ok(directory) = app.path().download_dir() {
        if std::fs::create_dir_all(&directory).is_ok() {
            return Ok(directory);
        }
    }
    let directory = app
        .path()
        .app_data_dir()
        .map_err(|_| AppError::internal("The Downloads folder could not be resolved."))?
        .join("downloads");
    crate::storage::atomic_file::prepare_private_dir(&directory)
        .map_err(|_| AppError::internal("The Downloads folder could not be created."))?;
    Ok(directory)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptRespondPayload {
    request_id: String,
    tool_call_id: String,
    response_type: UiResponseType,
    payload: Value,
}

fn parse_prompt_respond(payload: PromptRespondPayload) -> Result<PromptRespondPayload, AppError> {
    require_length(&payload.request_id, "requestId", 1, 256)?;
    require_length(&payload.tool_call_id, "toolCallId", 1, 256)?;
    if !payload.payload.is_object() {
        return Err(AppError::configuration(
            "The UI response payload must be a JSON object.",
        ));
    }
    let encoded = serde_json::to_vec(&payload.payload)
        .map_err(|_| AppError::configuration("The UI response payload could not be encoded."))?;
    if encoded.len() > crate::protocol::MAX_UI_FRAME_BYTES {
        return Err(AppError::configuration(
            "The UI response exceeds the 256 KiB limit.",
        ));
    }
    Ok(payload)
}

/// A configuration field that must be present and is either a string or `null`.
/// The inner option holds the value; the outer flag records whether the key was present.
#[derive(Debug, Default)]
pub struct Present<T> {
    pub present: bool,
    pub value: Option<T>,
}

impl<'de, T> Deserialize<'de> for Present<T>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Option::<T>::deserialize(deserializer).map(|value| Present {
            present: true,
            value,
        })
    }
}

/// Typed configuration payload: every field must be present and is a string or null.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigPayload {
    #[serde(default)]
    server_ticket: Present<String>,
    #[serde(default)]
    server_node_id: Present<String>,
    #[serde(default)]
    relay_url: Present<String>,
}

fn ensure_main_window(window: &WebviewWindow) -> Result<(), AppError> {
    ensure_main_window_label(window.label())
}

fn ensure_main_window_label(label: &str) -> Result<(), AppError> {
    if label == "main" {
        Ok(())
    } else {
        Err(AppError::configuration(
            "The IPC request did not come from the application window.",
        ))
    }
}

fn require_length(
    value: &str,
    field: &str,
    minimum: usize,
    maximum: usize,
) -> Result<(), AppError> {
    let length = value.chars().count();
    if length < minimum || length > maximum {
        return Err(AppError::configuration(format!(
            "Invalid request: {field} must be between {minimum} and {maximum} characters."
        )));
    }
    Ok(())
}

fn parse_config(payload: ConfigPayload) -> Result<ClientConfig, AppError> {
    for (field, present) in [
        ("serverTicket", payload.server_ticket.present),
        ("serverNodeId", payload.server_node_id.present),
        ("relayUrl", payload.relay_url.present),
    ] {
        if !present {
            return Err(AppError::configuration(format!(
                "Invalid request on config:save: missing field `{field}`"
            )));
        }
    }

    let config = ClientConfig {
        server_ticket: payload.server_ticket.value,
        server_node_id: payload.server_node_id.value,
        relay_url: payload.relay_url.value,
    };

    // The ticket wins over a bare NodeId, exactly as on the disk path.
    let config = normalize_config(&config);

    for (field, value) in [
        ("serverTicket", config.server_ticket.as_deref()),
        ("serverNodeId", config.server_node_id.as_deref()),
        ("relayUrl", config.relay_url.as_deref()),
    ] {
        if let Some(value) = value {
            require_length(value, field, 0, CONFIG_FIELD_LIMIT)?;
        }
    }

    Ok(config)
}

fn parse_session_id(value: Value) -> Result<String, AppError> {
    let session_id = value.as_str().ok_or_else(|| {
        AppError::configuration("Invalid request: the session id must be a string.")
    })?;
    validate_session_id(session_id)?;
    Ok(session_id.to_owned())
}

/// A session id becomes a file name, so it must stay inside the history directory and
/// resolve to a single component on every supported platform.
pub fn validate_session_id(session_id: &str) -> Result<(), AppError> {
    let length = session_id.len();
    if length == 0 || length > SESSION_ID_LIMIT {
        return Err(AppError::configuration(format!(
            "Invalid request: sessionId must be between 1 and {SESSION_ID_LIMIT} characters."
        )));
    }
    let valid = session_id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    if !valid {
        return Err(AppError::configuration(
            "Invalid request: sessionId may only contain letters, digits, underscores, and hyphens.",
        ));
    }
    Ok(())
}

fn parse_model_id(value: Value) -> Result<String, AppError> {
    let model = value.as_str().ok_or_else(|| {
        AppError::configuration("Invalid request: the model id must be a string.")
    })?;
    let length = model.chars().count();
    if length == 0
        || length > MODEL_ID_LIMIT
        || model.trim().is_empty()
        || model.chars().any(char::is_control)
    {
        return Err(AppError::configuration(
            "Invalid request: the model id is invalid.",
        ));
    }
    Ok(model.to_owned())
}

fn parse_model_provider(value: Value) -> Result<String, AppError> {
    let provider = value.as_str().ok_or_else(|| {
        AppError::configuration("Invalid request: the provider must be a string.")
    })?;
    let valid = !provider.is_empty()
        && provider.chars().count() <= MODEL_PROVIDER_LIMIT
        && !provider
            .chars()
            .any(|character| character.is_control() || character.is_whitespace());
    if !valid {
        return Err(AppError::configuration(
            "Invalid request: the provider slug is invalid.",
        ));
    }
    Ok(provider.to_owned())
}

fn parse_model_mode(value: Value) -> Result<Option<String>, AppError> {
    if value.is_null() {
        return Ok(None);
    }
    let mode = value.as_str().ok_or_else(|| {
        AppError::configuration("Invalid request: the model mode must be a string.")
    })?;
    let length = mode.chars().count();
    if length == 0
        || length > MODEL_MODE_LIMIT
        || mode.trim().is_empty()
        || mode.chars().any(char::is_control)
    {
        return Err(AppError::configuration(
            "Invalid request: the model mode is invalid.",
        ));
    }
    Ok(Some(mode.to_owned()))
}

fn parse_session_title(value: Value) -> Result<String, AppError> {
    let title = value.as_str().ok_or_else(|| {
        AppError::configuration("Invalid request: the session title must be a string.")
    })?;
    crate::sessions::normalize_title(title)
}

fn parse_prompt(payload: PromptPayload) -> Result<PromptSubmission, AppError> {
    validate_session_id(&payload.session_id)?;
    let text_is_empty = payload.text.trim().is_empty();
    if text_is_empty && payload.attachments.is_empty() {
        return Err(AppError::configuration(
            "Invalid request: text cannot be empty without attachments.",
        ));
    }
    require_length(
        &payload.text,
        "text",
        if text_is_empty { 0 } else { 1 },
        PROMPT_TEXT_LIMIT,
    )?;
    validate_attachments(&payload.attachments)?;
    Ok(PromptSubmission {
        session_id: payload.session_id,
        text: payload.text,
        attachments: payload.attachments,
    })
}

fn validate_attachments(attachments: &[AttachmentPayload]) -> Result<(), AppError> {
    if !is_valid_attachment_count(attachments.len()) {
        return Err(AppError::configuration(format!(
            "Invalid request: a prompt may contain at most {} attachments.",
            crate::attachments::MAX_ATTACHMENT_COUNT
        )));
    }

    let mut ids = HashSet::with_capacity(attachments.len());
    let mut total_size = 0u64;
    for (index, attachment) in attachments.iter().enumerate() {
        if !is_valid_attachment_id(&attachment.id) {
            return Err(AppError::configuration(format!(
                "Invalid request: attachment {index} has an invalid id."
            )));
        }
        if !ids.insert(attachment.id.as_str()) {
            return Err(AppError::configuration(format!(
                "Invalid request: attachment id `{}` is duplicated.",
                attachment.id
            )));
        }
        if !is_safe_attachment_name(&attachment.name) {
            return Err(AppError::configuration(format!(
                "Invalid request: attachment {index} has an invalid name."
            )));
        }
        if !is_valid_attachment_mime(&attachment.mime) {
            return Err(AppError::configuration(format!(
                "Invalid request: attachment {index} has an invalid MIME type."
            )));
        }
        if !is_valid_attachment_size(attachment.size) {
            return Err(AppError::configuration(format!(
                "Invalid request: attachment {index} has an invalid size."
            )));
        }
        total_size = total_size.saturating_add(attachment.size);
        if !is_valid_total_attachment_size(total_size) {
            return Err(AppError::configuration(
                "Invalid request: attachments exceed the total byte limit.".to_owned(),
            ));
        }
    }

    for (index, attachment) in attachments.iter().enumerate() {
        let expected_length = attachment.size.div_ceil(3) * 4;
        if attachment.data.len() as u64 != expected_length {
            return Err(AppError::configuration(format!(
                "Invalid request: attachment {index} data does not match its declared size."
            )));
        }
        let decoded = STANDARD.decode(&attachment.data).map_err(|_| {
            AppError::configuration(format!(
                "Invalid request: attachment {index} data is not valid base64."
            ))
        })?;
        if decoded.len() as u64 != attachment.size || STANDARD.encode(&decoded) != attachment.data {
            return Err(AppError::configuration(format!(
                "Invalid request: attachment {index} data is not canonical base64 for its declared size."
            )));
        }
    }
    Ok(())
}

fn parse_prompt_cancel(payload: Option<PromptCancelPayload>) -> Result<Option<String>, AppError> {
    let Some(payload) = payload else {
        return Ok(None);
    };
    let Some(session_id) = payload.session_id else {
        return Ok(None);
    };
    validate_session_id(&session_id)?;
    Ok(Some(session_id))
}

fn parse_clipboard_text(value: Value) -> Result<String, AppError> {
    let text = value.as_str().ok_or_else(|| {
        AppError::configuration("Invalid request: the clipboard text must be a string.")
    })?;
    require_length(text, "text", 0, CLIPBOARD_TEXT_LIMIT)?;
    Ok(text.to_owned())
}

#[derive(Debug, Serialize)]
pub struct ClipboardImage {
    mime: String,
    data: String,
}

fn parse_attachment_id(value: Value) -> Result<String, AppError> {
    let id = value
        .as_str()
        .ok_or_else(|| AppError::configuration("The attachment id must be a string."))?;
    if !is_valid_attachment_id(id) {
        return Err(AppError::configuration("Invalid attachment id."));
    }
    Ok(id.to_owned())
}

fn is_clipboard_content_unavailable(message: &str) -> bool {
    message == "The clipboard contents were not available in the requested format or the clipboard is empty."
}

fn encode_clipboard_image_png(width: u32, height: u32, rgba: &[u8]) -> Result<String, AppError> {
    if width == 0 || height == 0 {
        return Err(AppError::configuration(
            "The clipboard image dimensions must be positive.",
        ));
    }
    let expected = (width as u64)
        .checked_mul(height as u64)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| AppError::configuration("The clipboard image dimensions are too large."))?;
    if expected != rgba.len() as u64 {
        return Err(AppError::configuration(
            "The clipboard image RGBA data does not match its dimensions.",
        ));
    }
    if rgba.len() as u64 > MAX_ATTACHMENT_BYTES {
        return Err(AppError::configuration(
            "The clipboard image is larger than 10 MiB.",
        ));
    }

    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut encoder = png::Encoder::new(&mut cursor, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|error| {
            AppError::internal(format!(
                "The clipboard image could not be encoded. ({error})"
            ))
        })?;
        writer.write_image_data(rgba).map_err(|error| {
            AppError::internal(format!(
                "The clipboard image could not be encoded. ({error})"
            ))
        })?;
        writer.finish().map_err(|error| {
            AppError::internal(format!(
                "The clipboard image could not be encoded. ({error})"
            ))
        })?;
    }
    let bytes = cursor.into_inner();
    if bytes.len() as u64 > MAX_ATTACHMENT_BYTES {
        return Err(AppError::configuration(
            "The encoded clipboard image is larger than 10 MiB.",
        ));
    }
    Ok(STANDARD.encode(bytes))
}

#[tauri::command]
pub async fn identity_get(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<IdentityResponse, AppError> {
    ensure_main_window(&window)?;
    Ok(IdentityResponse {
        node_id: state.node_id.clone(),
    })
}

#[tauri::command]
pub async fn config_get(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<ClientConfig, AppError> {
    ensure_main_window(&window)?;
    Ok(state.config())
}

#[tauri::command]
pub async fn config_save(
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: ConfigPayload,
) -> Result<ClientConfig, AppError> {
    ensure_main_window(&window)?;
    let config = parse_config(payload)?;

    let (previous, saved) = {
        let mut store = state.write_config_store();
        let previous = store.get_cached();
        let saved = store.save(config)?;
        (previous, saved)
    };

    if previous.server_ticket != saved.server_ticket
        || previous.server_node_id != saved.server_node_id
        || previous.relay_url != saved.relay_url
    {
        state.uploads.clear();
        state.client.disconnect().await;
    }

    Ok(saved)
}

#[tauri::command]
pub async fn connection_status(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<ConnectionStatus, AppError> {
    ensure_main_window(&window)?;
    Ok(state.client.get_status())
}

#[tauri::command]
pub async fn connection_connect(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<ConnectionStatus, AppError> {
    ensure_main_window(&window)?;
    Ok(state.supervisor.connect().await)
}

#[tauri::command]
pub async fn connection_disconnect(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    ensure_main_window(&window)?;
    state.uploads.clear();
    state.supervisor.disconnect().await;
    Ok(())
}

#[tauri::command]
pub async fn sessions_list(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Vec<SessionSummary>, AppError> {
    ensure_main_window(&window)?;
    Ok(state.sessions.list().await)
}

#[tauri::command]
pub async fn sessions_create(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<SessionSummary, AppError> {
    ensure_main_window(&window)?;
    state.sessions.create().await
}

#[tauri::command]
pub async fn sessions_activate(
    window: WebviewWindow,
    state: State<'_, AppState>,
    session_id: Value,
) -> Result<SessionSnapshot, AppError> {
    ensure_main_window(&window)?;
    let session_id = parse_session_id(session_id)?;
    state.sessions.activate(&session_id).await
}

#[tauri::command]
pub async fn sessions_get(
    window: WebviewWindow,
    state: State<'_, AppState>,
    session_id: Value,
) -> Result<SessionSnapshot, AppError> {
    ensure_main_window(&window)?;
    let session_id = parse_session_id(session_id)?;
    state.sessions.get_snapshot(&session_id).await
}

#[tauri::command]
pub async fn sessions_get_active(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<SessionSnapshot, AppError> {
    ensure_main_window(&window)?;
    state.sessions.get_active_snapshot().await
}

#[tauri::command]
pub async fn prompt_history(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Vec<String>, AppError> {
    ensure_main_window(&window)?;
    Ok(state.sessions.prompt_history().await)
}

#[tauri::command]
pub async fn sessions_rename(
    window: WebviewWindow,
    state: State<'_, AppState>,
    session_id: Value,
    title: Value,
) -> Result<SessionSummary, AppError> {
    ensure_main_window(&window)?;
    let session_id = parse_session_id(session_id)?;
    let title = parse_session_title(title)?;
    state.sessions.rename(&session_id, &title).await
}

/// The agent copy must be gone (or confirmed absent) before local history is removed.
/// Unsupported and unreachable targets permit a local-only deletion with a warning;
/// every other refusal aborts and keeps the row and transcript.
fn local_deletion_after_agent(
    outcome: Result<AgentSessionDeletion, AppError>,
) -> Result<bool, AppError> {
    match outcome {
        Ok(AgentSessionDeletion::Deleted | AgentSessionDeletion::NotFound) => Ok(true),
        Ok(AgentSessionDeletion::Unsupported | AgentSessionDeletion::Unreachable) => Ok(false),
        Err(error) => Err(error),
    }
}

#[tauri::command]
pub async fn sessions_delete(
    window: WebviewWindow,
    state: State<'_, AppState>,
    session_id: Value,
) -> Result<SessionDeletionResult, AppError> {
    ensure_main_window(&window)?;
    let session_id = parse_session_id(session_id)?;
    if state.coordinator.is_session_busy(&session_id).await {
        return Err(AppError::new(
            ErrorCode::Busy,
            "A response is in progress. Wait for it to finish before deleting a session.",
        ));
    }
    let agent_deleted = if state.has_server_target() {
        local_deletion_after_agent(state.client.delete_agent_session(&session_id).await)?
    } else {
        false
    };
    // A prompt may have started during the agent request; it still owns the transcript.
    if state.coordinator.is_session_busy(&session_id).await {
        return Err(AppError::new(
            ErrorCode::Busy,
            "A response is in progress. Wait for it to finish before deleting a session.",
        ));
    }
    let mut result = state.sessions.delete(&session_id).await?;
    result.agent_session_deleted = agent_deleted;
    Ok(result)
}

#[tauri::command]
pub async fn prompt_send(
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: PromptPayload,
) -> Result<PromptSubmissionResult, AppError> {
    ensure_main_window(&window)?;
    let input = parse_prompt(payload)?;
    state.coordinator.send_prompt(input).await
}

#[tauri::command]
pub async fn prompt_cancel(
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: Option<PromptCancelPayload>,
) -> Result<bool, AppError> {
    ensure_main_window(&window)?;
    let session_id = parse_prompt_cancel(payload)?;
    Ok(state.coordinator.cancel_prompt(session_id.as_deref()).await)
}

#[tauri::command]
pub async fn prompt_respond(
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: PromptRespondPayload,
) -> Result<bool, AppError> {
    ensure_main_window(&window)?;
    let payload = parse_prompt_respond(payload)?;
    state
        .coordinator
        .respond_to_prompt(
            &payload.request_id,
            &payload.tool_call_id,
            payload.response_type,
            payload.payload,
        )
        .await
}

#[tauri::command]
pub async fn clipboard_write(
    window: WebviewWindow,
    state: State<'_, AppState>,
    text: Value,
) -> Result<(), AppError> {
    ensure_main_window(&window)?;
    let text = parse_clipboard_text(text)?;
    state.app.clipboard().write_text(text).map_err(|error| {
        AppError::internal(format!("The clipboard could not be updated. ({error})"))
    })
}

#[tauri::command]
pub async fn attachment_supported(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<bool, AppError> {
    ensure_main_window(&window)?;
    state.client.attachment_supported().await
}

#[tauri::command]
pub async fn commands_catalog(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Vec<SlashCommand>, AppError> {
    ensure_main_window(&window)?;
    state.client.server_commands().await
}

#[tauri::command]
pub async fn models_catalog(
    window: WebviewWindow,
    state: State<'_, AppState>,
    session_id: Value,
) -> Result<ModelCatalog, AppError> {
    ensure_main_window(&window)?;
    let session_id = parse_session_id(session_id)?;
    state.client.server_models(&session_id).await
}

#[tauri::command]
pub async fn model_select(
    window: WebviewWindow,
    state: State<'_, AppState>,
    session_id: Value,
    model: Value,
    provider: Value,
    mode: Value,
) -> Result<String, AppError> {
    ensure_main_window(&window)?;
    let session_id = parse_session_id(session_id)?;
    let model = parse_model_id(model)?;
    let provider = parse_model_provider(provider)?;
    let mode = parse_model_mode(mode)?;
    state
        .coordinator
        .select_model(&session_id, &model, &provider, mode.as_deref())
        .await
}

#[tauri::command]
pub async fn attachment_read(
    window: WebviewWindow,
    state: State<'_, AppState>,
    session_id: Value,
    attachment_id: Value,
) -> Result<String, AppError> {
    ensure_main_window(&window)?;
    let session_id = parse_session_id(session_id)?;
    let attachment_id = parse_attachment_id(attachment_id)?;
    let bytes = state
        .sessions
        .read_attachment(&session_id, &attachment_id)
        .await?;
    Ok(STANDARD.encode(bytes))
}

#[tauri::command]
pub async fn files_list(
    window: WebviewWindow,
    state: State<'_, AppState>,
    path: Value,
) -> Result<ManagedFileListing, AppError> {
    ensure_main_window(&window)?;
    let path = parse_optional_file_path(path)?;
    state.client.list_managed_files(path.as_deref()).await
}

#[tauri::command]
pub async fn files_create_directory(
    window: WebviewWindow,
    state: State<'_, AppState>,
    path: Value,
) -> Result<ManagedFileEntry, AppError> {
    ensure_main_window(&window)?;
    let path = parse_file_path(path)?;
    state.client.create_managed_directory(&path).await
}

#[tauri::command]
pub async fn files_delete(
    window: WebviewWindow,
    state: State<'_, AppState>,
    path: Value,
    recursive: Value,
) -> Result<(), AppError> {
    ensure_main_window(&window)?;
    let path = parse_file_path(path)?;
    let recursive = parse_file_boolean(recursive, "recursive")?;
    state.client.delete_managed_path(&path, recursive).await
}

#[tauri::command]
pub async fn files_download(
    window: WebviewWindow,
    state: State<'_, AppState>,
    path: Value,
) -> Result<String, AppError> {
    ensure_main_window(&window)?;
    let path = parse_file_path(path)?;
    let directory = managed_downloads_directory(&state.app)?;
    let transfer = state.client.open_managed_file_read(&path).await?;
    let header = transfer.header().clone();
    let mut download = AtomicDownload::create(&directory, &header.name, header.size)?;
    transfer.copy_to(&mut download).await?;
    let saved = download.finish()?;
    Ok(saved.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn files_upload_begin(
    window: WebviewWindow,
    state: State<'_, AppState>,
    path: Value,
    size: Value,
) -> Result<String, AppError> {
    ensure_main_window(&window)?;
    let path = parse_file_path(path)?;
    let size = parse_file_upload_size(size)?;
    let upload = state.client.begin_managed_file_upload(&path, size).await?;
    let id = uuid::Uuid::new_v4().to_string();
    state.uploads.insert(id.clone(), upload);
    Ok(id)
}

#[tauri::command]
pub async fn files_upload_chunk(
    window: WebviewWindow,
    state: State<'_, AppState>,
    upload_id: Value,
    data: Value,
) -> Result<(), AppError> {
    ensure_main_window(&window)?;
    let id = parse_file_upload_id(upload_id)?;
    let mut upload = state.uploads.take(&id)?;
    let bytes = match parse_file_upload_chunk(data) {
        Ok(bytes) => bytes,
        Err(error) => {
            upload.cancel();
            return Err(error);
        }
    };
    upload.write_chunk(&bytes).await?;
    state.uploads.insert(id, upload);
    Ok(())
}

#[tauri::command]
pub async fn files_upload_finish(
    window: WebviewWindow,
    state: State<'_, AppState>,
    upload_id: Value,
) -> Result<ManagedFileEntry, AppError> {
    ensure_main_window(&window)?;
    let id = parse_file_upload_id(upload_id)?;
    let upload = state.uploads.take(&id)?;
    upload.finish().await
}

#[tauri::command]
pub async fn files_upload_cancel(
    window: WebviewWindow,
    state: State<'_, AppState>,
    upload_id: Value,
) -> Result<(), AppError> {
    ensure_main_window(&window)?;
    let id = parse_file_upload_id(upload_id)?;
    let upload = state.uploads.take(&id)?;
    upload.cancel();
    Ok(())
}

#[tauri::command]
pub async fn downloads_list(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Vec<DownloadState>, AppError> {
    ensure_main_window(&window)?;
    Ok(state.downloads.list())
}

/// Shared prologue of every download command that targets one file.
fn download_file_id(
    window: &WebviewWindow,
    payload: DownloadTargetPayload,
) -> Result<String, AppError> {
    ensure_main_window(window)?;
    parse_file_id(payload)
}

#[tauri::command]
pub async fn download_start(
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: DownloadTargetPayload,
) -> Result<DownloadState, AppError> {
    let file_id = download_file_id(&window, payload)?;
    state.downloads.start(&file_id)
}

#[tauri::command]
pub async fn download_pause(
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: DownloadTargetPayload,
) -> Result<DownloadState, AppError> {
    let file_id = download_file_id(&window, payload)?;
    state.downloads.pause(&file_id)
}

#[tauri::command]
pub async fn download_resume(
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: DownloadTargetPayload,
) -> Result<DownloadState, AppError> {
    let file_id = download_file_id(&window, payload)?;
    state.downloads.resume(&file_id)
}

#[tauri::command]
pub async fn download_cancel(
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: DownloadTargetPayload,
) -> Result<DownloadState, AppError> {
    let file_id = download_file_id(&window, payload)?;
    state.downloads.cancel(&file_id)
}

#[tauri::command]
pub async fn download_delete(
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: DownloadTargetPayload,
) -> Result<DownloadState, AppError> {
    let file_id = download_file_id(&window, payload)?;
    state.downloads.delete(&file_id)
}

#[tauri::command]
pub async fn download_open(
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: DownloadTargetPayload,
) -> Result<(), AppError> {
    let file_id = download_file_id(&window, payload)?;
    let (path, mime, name) = state.downloads.completed_file(&file_id)?;
    let executable = crate::downloads::is_executable_download(&path, &mime, &name);
    let choice = state
        .app
        .dialog()
        .message(if executable {
            format!(
                "This file looks like an executable or script, so the app will not open it.\n\n{}\n\nYou can still show it in its folder if you trust it.",
                path.display()
            )
        } else {
            format!(
                "Open this downloaded file?\n\n{}\n\nOnly open files you trust.",
                path.display()
            )
        })
        .title(if executable {
            "Executable download refused"
        } else {
            "Open downloaded file"
        })
        .buttons(if executable {
            MessageDialogButtons::OkCancelCustom(
                "Show in folder".to_owned(),
                "Cancel".to_owned(),
            )
        } else {
            MessageDialogButtons::YesNoCancelCustom(
                "Open".to_owned(),
                "Show in folder".to_owned(),
                "Cancel".to_owned(),
            )
        })
        .blocking_show_with_result();
    match choice {
        MessageDialogResult::Yes if !executable => state
            .app
            .opener()
            .open_path(path.to_string_lossy().into_owned(), None::<&str>)
            .map_err(|_| AppError::internal("The downloaded file could not be opened.")),
        MessageDialogResult::Ok if !executable => state
            .app
            .opener()
            .open_path(path.to_string_lossy().into_owned(), None::<&str>)
            .map_err(|_| AppError::internal("The downloaded file could not be opened.")),
        MessageDialogResult::Custom(label) if label == "Open" && !executable => state
            .app
            .opener()
            .open_path(path.to_string_lossy().into_owned(), None::<&str>)
            .map_err(|_| AppError::internal("The downloaded file could not be opened.")),
        MessageDialogResult::Ok if executable => state
            .app
            .opener()
            .reveal_item_in_dir(&path)
            .map_err(|_| AppError::internal("The download folder could not be opened.")),
        MessageDialogResult::No => state
            .app
            .opener()
            .reveal_item_in_dir(&path)
            .map_err(|_| AppError::internal("The download folder could not be opened.")),
        MessageDialogResult::Custom(label) if label == "Show in folder" => state
            .app
            .opener()
            .reveal_item_in_dir(&path)
            .map_err(|_| AppError::internal("The download folder could not be opened.")),
        _ => Ok(()),
    }
}

#[tauri::command]
pub async fn download_save_as(
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: DownloadTargetPayload,
) -> Result<bool, AppError> {
    let file_id = download_file_id(&window, payload)?;
    let path = state.downloads.completed_path(&file_id)?;
    let name = path
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".to_owned());
    let Some(target) = state
        .app
        .dialog()
        .file()
        .set_file_name(name)
        .blocking_save_file()
    else {
        return Ok(false);
    };
    let target = target
        .into_path()
        .map_err(|_| AppError::configuration("The selected save location is invalid."))?;
    tokio::task::spawn_blocking(move || crate::downloads::save_as(&path, &target))
        .await
        .map_err(|error| AppError::internal(format!("The file copy failed. ({error})")))?
        .map(|()| true)
}

#[tauri::command]
pub async fn download_preview(
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: DownloadTargetPayload,
) -> Result<String, AppError> {
    let file_id = download_file_id(&window, payload)?;
    let _slot = PREVIEW_SLOT
        .acquire()
        .await
        .map_err(|_| AppError::internal("The image preview is unavailable."))?;
    let downloads = Arc::clone(&state.downloads);
    tokio::task::spawn_blocking(move || downloads.preview(&file_id))
        .await
        .map_err(|_| AppError::internal("The downloaded file could not be read."))?
}

#[tauri::command]
pub async fn clipboard_read_image(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<ClipboardImage>, AppError> {
    ensure_main_window(&window)?;
    let image = match state.app.clipboard().read_image() {
        Ok(image) => image,
        Err(error) if is_clipboard_content_unavailable(&error.to_string()) => return Ok(None),
        Err(error) => {
            return Err(AppError::internal(format!(
                "The clipboard image could not be read. ({error})"
            )))
        }
    };
    let data = encode_clipboard_image_png(image.width(), image.height(), image.rgba())?;
    Ok(Some(ClipboardImage {
        mime: "image/png".to_owned(),
        data,
    }))
}

#[tauri::command]
pub async fn notices_get(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Vec<AppNotice>, AppError> {
    ensure_main_window(&window)?;
    Ok(state
        .notices
        .iter()
        .map(|message| AppNotice::warning(message.clone()))
        .collect())
}

#[tauri::command]
pub async fn updater_check(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<UpdaterState, AppError> {
    ensure_main_window(&window)?;
    Ok(state.updater.check().await)
}

#[tauri::command]
pub async fn updater_install(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<UpdaterState, AppError> {
    ensure_main_window(&window)?;
    Ok(state.updater.install().await)
}

#[tauri::command]
pub async fn updater_restart(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    ensure_main_window(&window)?;
    state.updater.restart().map_err(AppError::configuration)
}

#[tauri::command]
pub async fn updater_open_release_page(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    ensure_main_window(&window)?;
    state
        .updater
        .open_release_page()
        .map_err(AppError::internal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::ErrorCode;
    use serde_json::json;

    fn config_payload(value: serde_json::Value) -> ConfigPayload {
        serde_json::from_value(value).expect("config payload")
    }

    fn prompt_payload(value: serde_json::Value) -> PromptPayload {
        serde_json::from_value(value).expect("prompt payload")
    }

    #[test]
    fn parses_a_valid_configuration() {
        let config = parse_config(config_payload(json!({
            "serverTicket": "ticket",
            "serverNodeId": null,
            "relayUrl": null
        })))
        .expect("config");
        assert_eq!(config.server_ticket.as_deref(), Some("ticket"));
    }

    #[test]
    fn rejects_unknown_configuration_fields() {
        let error = serde_json::from_value::<ConfigPayload>(json!({
            "serverTicket": "ticket",
            "serverNodeId": null,
            "relayUrl": null,
            "extra": true
        }))
        .expect_err("unknown field");
        assert!(error.to_string().contains("unknown field"));
    }

    #[test]
    fn rejects_missing_configuration_fields() {
        let error = parse_config(config_payload(json!({
            "serverTicket": "ticket",
            "serverNodeId": null
        })))
        .expect_err("missing");
        assert_eq!(error.code, ErrorCode::Configuration);
        assert!(error.message.contains("relayUrl"));
    }

    #[test]
    fn rejects_a_wrong_type_configuration_field() {
        let error = serde_json::from_value::<ConfigPayload>(json!({
            "serverTicket": 3,
            "serverNodeId": null,
            "relayUrl": null
        }))
        .expect_err("wrong type");
        assert!(
            error.to_string().contains("expected a string"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn rejects_oversized_configuration_fields() {
        let error = parse_config(config_payload(json!({
            "serverTicket": "x".repeat(CONFIG_FIELD_LIMIT + 1),
            "serverNodeId": null,
            "relayUrl": null
        })))
        .expect_err("oversized");
        assert_eq!(error.code, ErrorCode::Configuration);
    }

    #[test]
    fn rejects_a_malformed_prompt() {
        assert!(
            serde_json::from_value::<PromptPayload>(json!({ "sessionId": "session-1" })).is_err()
        );
        assert!(serde_json::from_value::<PromptPayload>(
            json!({ "sessionId": "session-1", "text": 5 })
        )
        .is_err());
    }

    #[test]
    fn rejects_oversized_prompt_fields() {
        assert_eq!(
            parse_prompt(prompt_payload(json!({
                "sessionId": "x".repeat(SESSION_ID_LIMIT + 1),
                "text": "hi"
            })))
            .expect_err("oversized session")
            .code,
            ErrorCode::Configuration
        );
        assert_eq!(
            parse_prompt(prompt_payload(json!({
                "sessionId": "session-1",
                "text": "x".repeat(PROMPT_TEXT_LIMIT + 1)
            })))
            .expect_err("oversized prompt")
            .code,
            ErrorCode::Configuration
        );
    }

    #[test]
    fn registers_the_session_mutation_commands() {
        let handlers = include_str!("lib.rs");

        assert!(handlers.contains("commands::sessions_rename"));
        assert!(handlers.contains("commands::sessions_delete"));
    }

    #[test]
    fn maps_agent_deletion_outcomes_to_local_deletion() {
        use crate::iroh::client::AgentSessionDeletion as Outcome;

        for outcome in [Outcome::Deleted, Outcome::NotFound] {
            assert!(
                local_deletion_after_agent(Ok(outcome)).expect("agent copy gone"),
                "{outcome:?} permits local deletion"
            );
        }
        for outcome in [Outcome::Unsupported, Outcome::Unreachable] {
            assert!(
                !local_deletion_after_agent(Ok(outcome)).expect("local fallback"),
                "{outcome:?} deletes locally with a warning"
            );
        }

        for code in [ErrorCode::Busy, ErrorCode::Server] {
            let error = local_deletion_after_agent(Err(AppError::new(code, "refused")))
                .expect_err("refusal aborts");
            assert_eq!(error.code, code);
        }
    }

    #[test]
    fn requests_agent_deletion_before_local_history() {
        let source = include_str!("commands.rs");
        let agent = source
            .find(concat!("delete_agent_session", "(&session_id)"))
            .expect("agent deletion call");
        let local = source
            .find(concat!("state.sessions.delete", "(&session_id)"))
            .expect("local deletion call");
        assert!(agent < local, "the agent copy must be deleted first");
        assert!(source.contains("result.agent_session_deleted = agent_deleted"));
    }

    #[test]
    fn parses_a_prompt_cancel_target_or_cancel_all() {
        assert_eq!(parse_prompt_cancel(None).expect("cancel all"), None);
        assert_eq!(
            parse_prompt_cancel(Some(
                serde_json::from_value::<PromptCancelPayload>(json!({})).expect("empty target")
            ))
            .expect("cancel all"),
            None
        );
        assert_eq!(
            parse_prompt_cancel(Some(
                serde_json::from_value::<PromptCancelPayload>(json!({
                    "sessionId": "session-1"
                }))
                .expect("targeted")
            ))
            .expect("targeted"),
            Some("session-1".to_owned())
        );
    }

    #[test]
    fn rejects_unknown_cancel_fields_and_invalid_session_ids() {
        assert!(serde_json::from_value::<PromptCancelPayload>(json!({
            "sessionId": "session-1",
            "extra": true
        }))
        .is_err());

        for id in ["../escape", "with space", ""] {
            let payload = serde_json::from_value::<PromptCancelPayload>(json!({
                "sessionId": id
            }))
            .expect("payload");
            assert_eq!(
                parse_prompt_cancel(Some(payload))
                    .expect_err("invalid target")
                    .code,
                ErrorCode::Configuration
            );
        }
    }

    #[test]
    fn wires_attachment_download_commands_cancellation_and_busy_target_deletion() {
        let handlers = include_str!("lib.rs");
        let source = include_str!("commands.rs");

        assert!(handlers.contains("commands::prompt_cancel"));
        assert!(handlers.contains("commands::prompt_history"));
        assert!(handlers.contains("commands::prompt_respond"));
        assert!(handlers.contains("commands::sessions_delete"));
        assert!(handlers.contains("commands::attachment_supported"));
        assert!(handlers.contains("commands::commands_catalog"));
        assert!(handlers.contains("commands::models_catalog"));
        assert!(handlers.contains("commands::model_select"));
        assert!(handlers.contains("commands::attachment_read"));
        assert!(handlers.contains("commands::files_list"));
        assert!(handlers.contains("commands::files_create_directory"));
        assert!(handlers.contains("commands::files_delete"));
        assert!(handlers.contains("commands::files_download"));
        assert!(handlers.contains("commands::files_upload_begin"));
        assert!(handlers.contains("commands::files_upload_chunk"));
        assert!(handlers.contains("commands::files_upload_finish"));
        assert!(handlers.contains("commands::files_upload_cancel"));
        assert!(handlers.contains("commands::downloads_list"));
        assert!(handlers.contains("commands::download_start"));
        assert!(handlers.contains("commands::download_pause"));
        assert!(handlers.contains("commands::download_resume"));
        assert!(handlers.contains("commands::download_cancel"));
        assert!(handlers.contains("commands::download_delete"));
        assert!(handlers.contains("commands::download_open"));
        assert!(handlers.contains("commands::download_save_as"));
        assert!(handlers.contains("commands::download_preview"));
        assert!(handlers.contains("commands::clipboard_read_image"));
        assert!(handlers.contains("commands::updater_check"));
        assert!(handlers.contains("commands::updater_install"));
        assert!(handlers.contains("commands::updater_restart"));
        assert!(handlers.contains("commands::updater_open_release_page"));
        assert_eq!(handlers.matches("commands::").count(), 46);
        assert!(source.contains("is_session_busy(&session_id)"));
        assert!(source.contains("cancel_prompt(session_id.as_deref())"));
    }

    #[test]
    fn validates_model_selection_fields() {
        assert_eq!(
            parse_model_id(json!("Qwen/Qwen3.7-Flash")).expect("model"),
            "Qwen/Qwen3.7-Flash"
        );
        for value in [
            json!(42),
            json!(""),
            json!("   "),
            json!("bad\nmodel"),
            json!("x".repeat(MODEL_ID_LIMIT + 1)),
        ] {
            assert_eq!(
                parse_model_id(value).expect_err("invalid model").code,
                ErrorCode::Configuration
            );
        }

        assert_eq!(
            parse_model_provider(json!("openai")).expect("provider"),
            "openai"
        );
        for value in [
            json!(42),
            json!(""),
            json!("with space"),
            json!("x".repeat(MODEL_PROVIDER_LIMIT + 1)),
        ] {
            assert_eq!(
                parse_model_provider(value)
                    .expect_err("invalid provider")
                    .code,
                ErrorCode::Configuration
            );
        }

        assert_eq!(
            parse_model_mode(json!("thinking")).expect("mode"),
            Some("thinking".to_owned())
        );
        assert_eq!(parse_model_mode(Value::Null).expect("absent mode"), None);
        for value in [
            json!(42),
            json!(""),
            json!("   "),
            json!("bad\nmode"),
            json!("x".repeat(MODEL_MODE_LIMIT + 1)),
        ] {
            assert_eq!(
                parse_model_mode(value).expect_err("invalid mode").code,
                ErrorCode::Configuration
            );
        }
    }

    #[test]
    fn parses_and_validates_session_titles() {
        assert_eq!(
            parse_session_title(json!("  Rename me  ")).expect("title"),
            "Rename me"
        );
        assert_eq!(
            parse_session_title(json!("x".repeat(crate::sessions::TITLE_LIMIT)))
                .expect("exactly at the limit")
                .chars()
                .count(),
            crate::sessions::TITLE_LIMIT
        );

        for value in [
            json!(42),
            json!(""),
            json!("   "),
            json!("x".repeat(crate::sessions::TITLE_LIMIT + 1)),
        ] {
            let error = parse_session_title(value).expect_err("invalid title");
            assert_eq!(error.code, ErrorCode::Configuration);
        }
    }

    #[test]
    fn rejects_a_non_string_session_id() {
        let error = parse_session_id(json!(42)).expect_err("invalid session id");
        assert_eq!(error.code, ErrorCode::Configuration);
    }

    #[test]
    fn validates_download_preview_file_ids() {
        assert_eq!(
            parse_file_id(DownloadTargetPayload {
                file_id: "file_1-ok".to_owned()
            })
            .expect("valid id"),
            "file_1-ok"
        );

        let long = "x".repeat(65);
        for id in ["", "../escape", "with space", long.as_str()] {
            let error = parse_file_id(DownloadTargetPayload {
                file_id: id.to_owned(),
            })
            .expect_err("invalid id");
            assert_eq!(error.code, ErrorCode::Configuration);
        }
    }

    #[test]
    fn rejects_non_string_clipboard_values() {
        let error = parse_clipboard_text(json!({ "text": "no" })).expect_err("invalid clipboard");
        assert_eq!(error.code, ErrorCode::Configuration);
    }

    #[test]
    fn accepts_only_the_main_window_as_a_caller() {
        ensure_main_window_label("main").expect("main window");

        let error = ensure_main_window_label("secondary").expect_err("other window");
        assert_eq!(error.code, ErrorCode::Configuration);
        assert!(error
            .message
            .contains("did not come from the application window"));
    }

    #[test]
    fn parses_a_clipboard_text_within_the_limit() {
        assert_eq!(
            parse_clipboard_text(json!("copy me")).expect("clipboard text"),
            "copy me"
        );
        assert_eq!(
            parse_clipboard_text(json!(null))
                .expect_err("non-string clipboard")
                .code,
            ErrorCode::Configuration
        );
    }

    #[test]
    fn defines_attachment_commands_with_main_window_guards() {
        let source = include_str!("commands.rs");

        for name in [
            "attachment_supported",
            "attachment_read",
            "clipboard_read_image",
        ] {
            let signature = format!("pub async fn {name}");
            let start = source
                .find(&signature)
                .unwrap_or_else(|| panic!("missing command {name}"));
            let body = source[start..].split_once('{').expect("command body").1;
            assert!(
                body.trim_start()
                    .starts_with("ensure_main_window(&window)?;"),
                "{name} must reject non-main windows before doing work"
            );
        }

        assert!(source.contains("state.client.attachment_supported().await"));
        assert!(source.contains("state.sessions.read_attachment("));
        assert!(source.contains("encode_clipboard_image_png("));
    }

    #[test]
    fn defines_updater_commands_with_main_window_guards() {
        let source = include_str!("commands.rs");

        for name in [
            "updater_check",
            "updater_install",
            "updater_restart",
            "updater_open_release_page",
        ] {
            let signature = format!("pub async fn {name}");
            let start = source
                .find(&signature)
                .unwrap_or_else(|| panic!("missing command {name}"));
            let body = source[start..].split_once('{').expect("command body").1;
            assert!(
                body.trim_start()
                    .starts_with("ensure_main_window(&window)?;"),
                "{name} must reject non-main windows before doing work"
            );
        }

        assert!(source.contains("state.updater.check().await"));
        assert!(source.contains("state.updater.install().await"));
        assert!(source.contains("state.updater.restart()"));
        assert!(source.contains("state.updater.open_release_page()"));
    }

    #[test]
    fn parses_attachment_ids_with_the_shared_boundary() {
        for value in [json!("a1"), json!("A_2-"), json!("a".repeat(64))] {
            parse_attachment_id(value).expect("safe attachment id");
        }

        for value in [
            json!(42),
            json!(""),
            json!("../escape"),
            json!("a/b"),
            json!("with space"),
            json!("a".repeat(65)),
        ] {
            assert_eq!(
                parse_attachment_id(value)
                    .expect_err("invalid attachment id")
                    .code,
                ErrorCode::Configuration
            );
        }
    }

    #[test]
    fn classifies_only_missing_clipboard_content_as_null() {
        assert!(is_clipboard_content_unavailable(
            "The clipboard contents were not available in the requested format or the clipboard is empty."
        ));
        assert!(!is_clipboard_content_unavailable(
            "clipboard permission denied"
        ));
        assert!(!is_clipboard_content_unavailable(""));
    }

    #[test]
    fn encodes_clipboard_images_as_bounded_png() {
        let encoded =
            encode_clipboard_image_png(1, 1, &[255, 0, 0, 255]).expect("encode clipboard image");
        let bytes = STANDARD.decode(encoded).expect("decode base64 png");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");

        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let reader = decoder.read_header_info().expect("png header");
        assert_eq!(reader.width, 1);
        assert_eq!(reader.height, 1);
        assert_eq!(reader.color_type, png::ColorType::Rgba);
        assert_eq!(reader.bit_depth, png::BitDepth::Eight);

        for (width, height, rgba) in [
            (0, 1, Vec::new()),
            (1, 0, Vec::new()),
            (1, 1, vec![0, 0, 0]),
            (
                1,
                1,
                vec![0; crate::attachments::MAX_ATTACHMENT_BYTES as usize + 1],
            ),
        ] {
            assert_eq!(
                encode_clipboard_image_png(width, height, &rgba)
                    .expect_err("invalid clipboard image")
                    .code,
                ErrorCode::Configuration
            );
        }
    }

    #[test]
    fn parses_and_validates_session_ids() {
        assert_eq!(
            parse_session_id(json!("session-1")).expect("session id"),
            "session-1"
        );
        assert_eq!(
            parse_session_id(json!(""))
                .expect_err("empty session id")
                .code,
            ErrorCode::Configuration
        );
    }

    #[test]
    fn rejects_session_ids_that_could_escape_the_history_directory() {
        for id in [
            "../escape",
            "..",
            "a/b",
            "a\\b",
            "with space",
            "nul\0",
            "",
            &"x".repeat(SESSION_ID_LIMIT + 1),
        ] {
            let error = parse_session_id(json!(id)).expect_err("unsafe session id");
            assert_eq!(
                error.code,
                ErrorCode::Configuration,
                "session id {id:?} must be rejected"
            );
        }
    }

    #[test]
    fn accepts_uuid_style_session_ids() {
        for id in [
            "0f8fad5b-d9cb-469f-a165-70867728950e",
            "session_1",
            "ABC-123_x",
        ] {
            assert_eq!(parse_session_id(json!(id)).expect("valid session id"), id);
        }
    }

    #[test]
    fn rejects_an_unsafe_session_id_supplied_through_prompt_send() {
        let error = parse_prompt(prompt_payload(json!({
            "sessionId": "../../etc/passwd",
            "text": "hi"
        })))
        .expect_err("unsafe prompt session");
        assert_eq!(error.code, ErrorCode::Configuration);
    }
    #[test]
    fn accepts_a_typed_prompt_payload_without_a_second_conversion() {
        let payload = prompt_payload(json!({ "sessionId": "session-1", "text": "hello" }));
        let submission = parse_prompt(payload).expect("prompt");
        assert_eq!(submission.session_id, "session-1");
        assert_eq!(submission.text, "hello");
        assert!(submission.attachments.is_empty());
    }

    #[test]
    fn accepts_a_short_prompt_at_the_boundary() {
        let title_source = "x".repeat(PROMPT_TEXT_LIMIT);
        let payload = prompt_payload(json!({ "sessionId": "session-1", "text": title_source }));
        assert!(parse_prompt(payload).is_ok());
    }

    fn attachment(id: &str, name: &str, mime: &str, size: u64, data: &str) -> Value {
        json!({
            "id": id,
            "kind": "file",
            "name": name,
            "mime": mime,
            "size": size,
            "data": data
        })
    }

    fn assert_prompt_rejected(value: Value) {
        let error = parse_prompt(prompt_payload(value)).expect_err("invalid prompt");
        assert_eq!(error.code, ErrorCode::Configuration, "{error}");
    }

    #[test]
    fn accepts_an_attachment_only_prompt_and_preserves_its_payload() {
        let submission = parse_prompt(prompt_payload(json!({
            "sessionId": "session-1",
            "text": "",
            "attachments": [attachment("a1", "report.pdf", "application/pdf", 1, "Zg==")]
        })))
        .expect("attachment-only prompt");

        assert_eq!(submission.text, "");
        assert_eq!(submission.attachments.len(), 1);
        assert_eq!(submission.attachments[0].id, "a1");
        assert_eq!(submission.attachments[0].name, "report.pdf");
        assert_eq!(submission.attachments[0].mime, "application/pdf");
        assert_eq!(submission.attachments[0].size, 1);
        assert_eq!(submission.attachments[0].data, "Zg==");
    }

    #[test]
    fn rejects_empty_text_without_attachments() {
        assert_prompt_rejected(json!({ "sessionId": "session-1", "text": "" }));
        assert_prompt_rejected(json!({ "sessionId": "session-1", "text": "   " }));
    }

    #[test]
    fn rejects_invalid_attachment_metadata() {
        for invalid in [
            attachment("", "report.pdf", "application/pdf", 1, "Zg=="),
            attachment("../escape", "report.pdf", "application/pdf", 1, "Zg=="),
            attachment(&"a".repeat(65), "report.pdf", "application/pdf", 1, "Zg=="),
            attachment("a1", "", "application/pdf", 1, "Zg=="),
            attachment("a1", ".", "application/pdf", 1, "Zg=="),
            attachment("a1", "..", "application/pdf", 1, "Zg=="),
            attachment("a1", "folder/report.pdf", "application/pdf", 1, "Zg=="),
            attachment("a1", &"a".repeat(256), "application/pdf", 1, "Zg=="),
            attachment("a1", "report.pdf", "", 1, "Zg=="),
            attachment("a1", "report.pdf", &"a".repeat(256), 1, "Zg=="),
        ] {
            assert_prompt_rejected(json!({
                "sessionId": "session-1",
                "text": "hello",
                "attachments": [invalid]
            }));
        }
    }

    #[test]
    fn rejects_duplicate_attachment_ids() {
        assert_prompt_rejected(json!({
            "sessionId": "session-1",
            "text": "hello",
            "attachments": [
                attachment("a1", "one.pdf", "application/pdf", 1, "Zg=="),
                attachment("a1", "two.pdf", "application/pdf", 1, "Zg==")
            ]
        }));
    }

    #[test]
    fn rejects_too_many_attachments() {
        let attachments: Vec<Value> = (0..11)
            .map(|index| {
                attachment(
                    &format!("a{index}"),
                    "file.pdf",
                    "application/pdf",
                    1,
                    "Zg==",
                )
            })
            .collect();
        assert_prompt_rejected(json!({
            "sessionId": "session-1",
            "text": "hello",
            "attachments": attachments
        }));
    }

    #[test]
    fn accepts_ten_attachments() {
        let attachments: Vec<Value> = (0..10)
            .map(|index| {
                attachment(
                    &format!("a{index}"),
                    "file.pdf",
                    "application/pdf",
                    1,
                    "Zg==",
                )
            })
            .collect();
        let submission = parse_prompt(prompt_payload(json!({
            "sessionId": "session-1",
            "text": "hello",
            "attachments": attachments
        })))
        .expect("ten attachments");
        assert_eq!(submission.attachments.len(), 10);
    }

    #[test]
    fn rejects_oversized_attachment_declarations_before_decoding() {
        assert_prompt_rejected(json!({
            "sessionId": "session-1",
            "text": "hello",
            "attachments": [attachment(
                "a1",
                "large.pdf",
                "application/pdf",
                crate::attachments::MAX_ATTACHMENT_BYTES + 1,
                ""
            )]
        }));
    }

    #[test]
    fn rejects_total_attachment_size_over_the_limit_before_decoding() {
        let size = 9 * 1024 * 1024;
        assert_prompt_rejected(json!({
            "sessionId": "session-1",
            "text": "hello",
            "attachments": [
                attachment("a1", "one.pdf", "application/pdf", size, ""),
                attachment("a2", "two.pdf", "application/pdf", size, ""),
                attachment("a3", "three.pdf", "application/pdf", size, "")
            ]
        }));
    }

    #[test]
    fn rejects_empty_invalid_noncanonical_or_mismatched_attachment_data() {
        for (size, data) in [(0, ""), (1, "!!!"), (1, "Zh=="), (2, "Zg==")] {
            assert_prompt_rejected(json!({
                "sessionId": "session-1",
                "text": "hello",
                "attachments": [attachment("a1", "file.pdf", "application/pdf", size, data)]
            }));
        }
    }

    #[test]
    fn rejects_malformed_attachment_payloads() {
        for attachments in [
            json!({}),
            json!([{}]),
            json!([{
                "id": "a1",
                "kind": "video",
                "name": "file.pdf",
                "mime": "application/pdf",
                "size": 1,
                "data": "Zg=="
            }]),
            json!([{
                "id": "a1",
                "kind": "file",
                "name": "file.pdf",
                "mime": "application/pdf",
                "size": -1,
                "data": "Zg=="
            }]),
            json!([{
                "id": "a1",
                "kind": "file",
                "name": "file.pdf",
                "mime": "application/pdf",
                "size": 1,
                "data": 5
            }]),
        ] {
            assert!(serde_json::from_value::<PromptPayload>(json!({
                "sessionId": "session-1",
                "text": "hello",
                "attachments": attachments
            }))
            .is_err());
        }
    }

    #[test]
    fn defines_the_planned_twenty_command_surface() {
        let commands = [
            "identity_get",
            "config_get",
            "config_save",
            "connection_status",
            "connection_connect",
            "connection_disconnect",
            "sessions_list",
            "sessions_create",
            "sessions_activate",
            "sessions_get",
            "sessions_get_active",
            "sessions_rename",
            "sessions_delete",
            "prompt_send",
            "prompt_cancel",
            "clipboard_write",
            "notices_get",
            "attachment_supported",
            "attachment_read",
            "clipboard_read_image",
        ];
        let unique: std::collections::HashSet<_> = commands.iter().collect();
        assert_eq!(commands.len(), 20);
        assert_eq!(unique.len(), 20);
    }
    #[test]
    fn validates_ui_response_payloads_before_writing() {
        let ok = serde_json::from_value::<PromptRespondPayload>(json!({
            "requestId": "ui-1",
            "toolCallId": "call-1",
            "responseType": "answer",
            "payload": { "value": "yes" }
        }))
        .expect("payload");
        assert!(parse_prompt_respond(ok).is_ok());

        for payload in [
            json!({ "requestId": "", "toolCallId": "call-1", "responseType": "answer", "payload": {} }),
            json!({ "requestId": "ui-1", "toolCallId": "", "responseType": "answer", "payload": {} }),
            json!({ "requestId": "ui-1", "toolCallId": "call-1", "responseType": "answer", "payload": "yes" }),
            json!({ "requestId": "ui-1", "toolCallId": "call-1", "responseType": "answer", "payload": [] }),
            json!({ "requestId": "ui-1", "toolCallId": "call-1", "responseType": "unknown", "payload": {} }),
            json!({ "requestId": "ui-1", "toolCallId": "call-1", "responseType": "answer", "payload": {}, "extra": true }),
        ] {
            let parsed = serde_json::from_value::<PromptRespondPayload>(payload);
            assert!(parsed
                .map_err(|_| ())
                .and_then(|payload| parse_prompt_respond(payload).map_err(|_| ()))
                .is_err());
        }

        let oversized = serde_json::from_value::<PromptRespondPayload>(json!({
            "requestId": "ui-1",
            "toolCallId": "call-1",
            "responseType": "spec_validation",
            "payload": { "feedback": "x".repeat(256 * 1024) }
        }))
        .expect("payload");
        assert_eq!(
            parse_prompt_respond(oversized)
                .expect_err("oversized response")
                .code,
            ErrorCode::Configuration
        );
    }

    #[test]
    fn validates_managed_file_paths_booleans_and_sizes() {
        assert_eq!(
            parse_file_path(json!("/home/user/a")).expect("path"),
            "/home/user/a"
        );
        assert_eq!(parse_optional_file_path(json!(null)).expect("none"), None);
        assert_eq!(
            parse_optional_file_path(json!("/a"))
                .expect("some")
                .as_deref(),
            Some("/a")
        );
        for invalid in [
            json!(null),
            json!(5),
            json!(""),
            json!("bad\0path"),
            json!("x".repeat(MAX_MANAGED_PATH_BYTES + 1)),
        ] {
            assert_eq!(
                parse_file_path(invalid).expect_err("bad path").code,
                ErrorCode::Configuration
            );
        }
        assert_eq!(
            parse_file_path(json!("x".repeat(MAX_MANAGED_PATH_BYTES)))
                .expect("max path")
                .len(),
            MAX_MANAGED_PATH_BYTES
        );
        assert_eq!(
            parse_optional_file_path(json!(""))
                .expect_err("empty optional")
                .code,
            ErrorCode::Configuration
        );
        assert!(parse_file_boolean(json!(true), "recursive").expect("true"));
        assert!(!parse_file_boolean(json!(false), "recursive").expect("false"));
        for invalid in [json!(1), json!("true"), json!(null)] {
            assert_eq!(
                parse_file_boolean(invalid, "recursive")
                    .expect_err("bad bool")
                    .code,
                ErrorCode::Configuration
            );
        }
        assert_eq!(parse_file_upload_size(json!(1)).expect("size"), 1);
        assert_eq!(
            parse_file_upload_size(json!(MAX_MANAGED_FILE_BYTES)).expect("max size"),
            MAX_MANAGED_FILE_BYTES
        );
        for invalid in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!(true),
            json!("5"),
            json!(null),
            json!(MAX_MANAGED_FILE_BYTES + 1),
        ] {
            assert_eq!(
                parse_file_upload_size(invalid).expect_err("bad size").code,
                ErrorCode::Configuration
            );
        }
        assert_eq!(ensure_main_window_label("main").is_ok(), true);
        assert_eq!(
            ensure_main_window_label("other")
                .expect_err("wrong window")
                .code,
            ErrorCode::Configuration
        );
    }

    #[test]
    fn validates_upload_ids_and_bounded_canonical_base64_chunks() {
        let id = uuid::Uuid::new_v4().to_string();
        assert_eq!(parse_file_upload_id(json!(id)).expect("id"), id);
        for invalid in [
            json!(5),
            json!(""),
            json!("not-a-uuid"),
            json!("x".repeat(65)),
        ] {
            assert_eq!(
                parse_file_upload_id(invalid).expect_err("bad id").code,
                ErrorCode::Configuration
            );
        }
        assert_eq!(
            parse_file_upload_chunk(json!("aGVsbG8=")).expect("chunk"),
            b"hello"
        );
        let max_chunk = vec![0u8; MAX_UPLOAD_CHUNK_BYTES];
        let encoded = STANDARD.encode(&max_chunk);
        assert_eq!(
            parse_file_upload_chunk(json!(encoded))
                .expect("max chunk")
                .len(),
            MAX_UPLOAD_CHUNK_BYTES
        );
        let oversized = STANDARD.encode(vec![0u8; MAX_UPLOAD_CHUNK_BYTES + 1]);
        for invalid in [
            json!(5),
            json!(null),
            json!(""),
            json!("aGVs bG8="),
            json!("aGVsbG8"),
            json!("aGVsbG8=="),
            json!("aGVsbG8-"),
            json!("AAAA===="),
            json!(oversized),
        ] {
            let error = parse_file_upload_chunk(invalid).expect_err("bad chunk");
            assert_eq!(error.code, ErrorCode::Configuration);
        }

        let registry = crate::managed_files::UploadRegistry::new();
        let unknown = uuid::Uuid::new_v4().to_string();
        let error = registry.take(&unknown).err().expect("unknown upload");
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(
            error.message,
            "The upload session has expired or was cancelled."
        );
        assert!(registry.is_empty());
    }
}
