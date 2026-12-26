import type {
  AppNotice,
  AttachmentPayload,
  ConnectionStatus,
  ManagedFileEntry,
  ManagedFileListing,
  ModelCatalog,
  PromptEvent,
  SessionDeletionResult,
  SlashCommand,
  UpdaterState,
  SessionSnapshot,
  SessionSummary,
} from 'hermes-app-common'
import type { ClientConfig, DownloadState } from './protocol'

export interface PromptSubmission {
  sessionId: string
  text: string
  attachments?: AttachmentPayload[]
}

export interface PromptSubmissionResult {
  requestId: string
}

export interface PromptCancelTarget {
  sessionId: string
}

export interface PromptResponse {
  requestId: string
  toolCallId: string
  responseType: 'answer' | 'spec_validation'
  payload: Record<string, unknown>
}

export interface IpcApi {
  getIdentity(): Promise<{ nodeId: string }>
  getConfig(): Promise<ClientConfig>
  saveConfig(config: ClientConfig): Promise<ClientConfig>
  getConnectionStatus(): Promise<ConnectionStatus>
  connect(): Promise<ConnectionStatus>
  disconnect(): Promise<void>
  listSessions(): Promise<SessionSummary[]>
  createSession(): Promise<SessionSummary>
  activateSession(id: string): Promise<SessionSnapshot>
  renameSession(id: string, title: string): Promise<SessionSummary>
  deleteSession(id: string): Promise<SessionDeletionResult>
  getSession(id: string): Promise<SessionSnapshot>
  getActiveSession(): Promise<SessionSnapshot>
  promptHistory(): Promise<string[]>
  getNotices(): Promise<AppNotice[]>
  sendPrompt(input: PromptSubmission): Promise<PromptSubmissionResult>
  cancelPrompt(target?: PromptCancelTarget): Promise<boolean>
  respondToPrompt(input: PromptResponse): Promise<boolean>
  copyText(text: string): Promise<void>
  attachmentSupported(): Promise<boolean>
  serverCommands(): Promise<SlashCommand[]>
  modelsCatalog(sessionId: string): Promise<ModelCatalog>
  selectModel(sessionId: string, model: string, provider: string, mode?: string): Promise<string>
  attachmentRead(sessionId: string, attachmentId: string): Promise<string>
  filesList(path?: string): Promise<ManagedFileListing>
  filesCreateDirectory(path: string): Promise<ManagedFileEntry>
  filesDelete(path: string, recursive: boolean): Promise<void>
  filesDownload(path: string): Promise<string>
  filesUploadBegin(path: string, size: number): Promise<string>
  filesUploadChunk(uploadId: string, data: string): Promise<void>
  filesUploadFinish(uploadId: string): Promise<ManagedFileEntry>
  filesUploadCancel(uploadId: string): Promise<void>
  listDownloads(): Promise<DownloadState[]>
  startDownload(fileId: string): Promise<DownloadState>
  pauseDownload(fileId: string): Promise<DownloadState>
  resumeDownload(fileId: string): Promise<DownloadState>
  cancelDownload(fileId: string): Promise<DownloadState>
  deleteDownload(fileId: string): Promise<DownloadState>
  openDownload(fileId: string): Promise<void>
  saveDownloadAs(fileId: string): Promise<boolean>
  previewDownload(fileId: string): Promise<string>
  onDownloadState(handler: (state: DownloadState) => void): () => void
  clipboardReadImage(): Promise<{ mime: string; data: string } | null>
  checkForUpdate(): Promise<UpdaterState>
  installUpdate(): Promise<UpdaterState>
  restartForUpdate(): Promise<void>
  openReleasePage(): Promise<void>
  onPromptEvent(handler: (event: PromptEvent) => void): () => void
  onUpdaterState(handler: (state: UpdaterState) => void): () => void
  onConnectionStatus(handler: (status: ConnectionStatus) => void): () => void
  onHistoryChanged(handler: () => void): () => void
  onNotice(handler: (notice: AppNotice) => void): () => void
}
