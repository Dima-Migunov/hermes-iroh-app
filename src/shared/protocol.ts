export type ErrorCode =
  | 'busy'
  | 'timeout'
  | 'network'
  | 'connection-closed'
  | 'connection-refused'
  | 'protocol'
  | 'server'
  | 'identity'
  | 'configuration'
  | 'not-found'
  | 'internal'

export interface ClientConfig {
  serverTicket: string | null
  serverNodeId: string | null
  relayUrl: string | null
}

export type ConnectionState = 'disconnected' | 'connecting' | 'connected' | 'error'

export interface ConnectionStatus {
  state: ConnectionState
  message?: string
  rttMs?: number
}

export type MessageStatus = 'complete' | 'streaming' | 'failed' | 'interrupted'

/** ALPN bytes negotiated with the server (UTF-8 `iroh-channel/2`). */
export const ALPN_PROTOCOL = 'iroh-channel/2'

/** Hello probe protocol version (`{"type":"hello","protocol":3}`). */
export const HELLO_PROTOCOL_VERSION = 3

export interface HelloFrame {
  type: 'hello'
  protocol: typeof HELLO_PROTOCOL_VERSION
  commands?: true
}

/** How a slash command consumes its arguments, as advertised by the gateway. */
export type SlashCommandArgumentMode = 'options' | 'text' | 'mixed'

/** One entry of the gateway command catalog returned by the `commands` hello probe. */
export interface SlashCommand {
  name: string
  description: string
  category: string
  argumentMode: SlashCommandArgumentMode | null
  argsHint: string
  aliases: string[]
  subcommands: string[]
}

export interface HelloResponseFrame {
  type: 'hello'
  protocol: number
  features: string[]
  commands?: SlashCommand[]
}

/** One provider row of the gateway model catalog. */
export interface ModelProvider {
  slug: string
  name: string
  models: string[]
  totalModels: number
  isCurrent: boolean
}

/** The gateway's bounded model catalog for one session. */
export interface ModelCatalog {
  providers: ModelProvider[]
  currentModel: string
  currentProvider: string
}

/** Generative-UI tool modes a `tool` frame may advertise. */
export type UiToolMode = 'present' | 'prompt_user' | 'render_spec'

/** Whether a UI tool renders inline or standalone. */
export type UiToolDisplay = 'inline' | 'standalone'

export interface UiToolMetadata {
  mode: UiToolMode
  title?: string
  display?: UiToolDisplay
}

/** Correlated UI response types sent in a `ui_response` frame. */
export type UiResponseType = 'answer' | 'spec_validation'

export interface UiResponseFrame {
  type: 'ui_response'
  request_id: string
  tool_call_id: string
  response_type: UiResponseType
  payload: Record<string, unknown>
}

export interface TokenUsage {
  input_tokens?: number
  output_tokens?: number
  total_tokens?: number
  reasoning_tokens?: number
  cache_read_tokens?: number
  cache_write_tokens?: number
}

export interface SessionUsage {
  input_tokens?: number
  output_tokens?: number
  total_tokens?: number
  api_calls?: number
  estimated_cost_usd?: number
  cost_status?: string
  cost_source?: string
  context_tokens?: number
  context_length?: number
  context_percent?: number
}

export interface PlanGauge {
  id?: string
  label?: string
  used_bp?: number
  resets_at_ms?: number
}

export interface AccountBalance {
  provider?: string
  remaining_micros?: number
  remaining_usd?: number
  subscription_micros?: number
  subscription_usd?: number
  subscription_limit_usd?: number
  purchased_micros?: number
  purchased_usd?: number
  paid_access?: boolean
  as_of_ms?: number
  plan_gauge?: PlanGauge
}

export interface ResponseMetadata {
  schema: number
  generated_at: string
  latency_ms: number
  model?: string
  provider?: string
  usage?: TokenUsage
  session_usage?: SessionUsage
  balance?: AccountBalance
}

export interface ToolCall {
  id?: string
  name: string
  arguments: Record<string, unknown>
  truncated?: boolean
  lineIndex: number
  contentOffset?: number
  mode?: UiToolMode
  title?: string
  display?: UiToolDisplay
  result?: unknown
  interactions?: unknown
  uiState?: unknown
}

export type AttachmentKind = 'image' | 'file'

export interface StoredAttachment {
  id: string
  kind: AttachmentKind
  name: string
  mime: string
  size: number
}

export interface AttachmentPayload extends StoredAttachment {
  data: string
}

/** One file offered by `serve_files`; tickets never reach the renderer. */
export interface StoredFileRef {
  id: string
  toolCallId: string
  name: string
  mime: string
  size: number
}

export type DownloadStatus =
  | 'offered'
  | 'queued'
  | 'downloading'
  | 'paused'
  | 'interrupted'
  | 'complete'
  | 'failed'
  | 'cancelled'
  | 'deleted'
  | 'expired'

export interface DownloadState {
  id: string
  toolCallId: string
  name: string
  mime: string
  size: number
  bytes: number
  status: DownloadStatus
  path?: 'direct' | 'relay'
  error?: string
}

export interface StoredMessage {
  id: string
  role: 'user' | 'assistant'
  content: string
  createdAt: string
  status: MessageStatus
  toolCalls?: ToolCall[]
  error?: {
    code: ErrorCode
    message: string
  }
  metadata?: ResponseMetadata
  attachments?: StoredAttachment[]
  files?: StoredFileRef[]
}

export interface SessionSummary {
  id: string
  title: string
  createdAt: string
  updatedAt: string
  customTitle?: boolean
}

export interface SessionSnapshot {
  session: SessionSummary
  messages: StoredMessage[]
}

export interface SessionDeletionResult {
  sessions: SessionSummary[]
  activeSession: SessionSnapshot
  agentSessionDeleted: boolean
}

export interface ClientPromptFrame {
  type: 'prompt'
  session_id: string
  text: string
}

export type ServerFrame =
  | { type: 'start'; session_id: string }
  | { type: 'delta'; content: string }
  | {
      type: 'tool'
      id?: string
      name: string
      arguments: Record<string, unknown>
      truncated?: boolean
      mode?: UiToolMode
      title?: string
      display?: UiToolDisplay
      request_id?: string
    }
  | { type: 'tool_wait'; request_id: string; tool_call_id: string; mode?: UiToolMode; response_type?: UiResponseType }
  | { type: 'tool_result'; request_id: string; tool_call_id: string; mode?: UiToolMode; result?: unknown }
  | {
      type: 'file_ref'
      id: string
      tool_call_id: string
      name: string
      mime: string
      size: number
      ticket: string
    }
  | { type: 'done'; metadata?: ResponseMetadata }
  | { type: 'error'; message: string }

export type PromptEvent =
  | { requestId: string; type: 'start'; sessionId: string }
  | { requestId: string; type: 'delta'; content: string }
  | {
      requestId: string
      type: 'tool'
      sessionId: string
      id?: string
      name: string
      arguments: Record<string, unknown>
      truncated: boolean
      lineIndex: number
      contentOffset?: number
      mode?: UiToolMode
      title?: string
      display?: UiToolDisplay
      uiRequestId?: string
    }
  | {
      requestId: string
      type: 'tool_wait'
      sessionId: string
      uiRequestId: string
      toolCallId: string
      responseType: UiResponseType
    }
  | {
      requestId: string
      type: 'tool_result'
      sessionId: string
      uiRequestId: string
      toolCallId: string
      result?: unknown
    }
  | {
      requestId: string
      type: 'file_ref'
      sessionId: string
      id: string
      toolCallId: string
      name: string
      mime: string
      size: number
    }
  | { requestId: string; type: 'done'; sessionId: string; metadata?: ResponseMetadata }
  | { requestId: string; type: 'cancelled'; sessionId: string }
  | { requestId: string; type: 'error'; sessionId: string; code: ErrorCode; message: string }

export interface AppNotice {
  level: 'info' | 'warning'
  message: string
  autoDismissMs?: number
}

export type UpdaterPhase = 'idle' | 'available' | 'downloading' | 'ready' | 'failed'

export interface UpdaterState {
  phase: UpdaterPhase
  currentVersion: string
  version?: string
  progress?: number
  error?: string
  releaseUrl: string
}
