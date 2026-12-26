import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { IpcApi, PromptResponse, PromptSubmission } from '@shared/ipc'
import type { AttachmentPayload, AppNotice, ConnectionStatus, ManagedFileEntry, ModelCatalog, PromptEvent, SessionDeletionResult, SessionSnapshot, SessionSummary, SlashCommand, UpdaterState } from 'hermes-app-common'
import type { ClientConfig, DownloadState } from '@shared/protocol'
import {
  FILE_UPLOAD_CHUNK_BYTES,
  MANAGED_FILE_MAX_BYTES,
  MANAGED_FILE_PATH_MAX_BYTES,
} from '@shared/protocol'
import {
  isValidAttachmentCount,
  isValidTotalAttachmentSize,
  isValidAttachmentId,
  parseManagedFileListing,
  readAttachmentFields,
} from 'hermes-app-common'
import { isRecord, toError } from 'hermes-app-common'

const EVENTS = {
  promptEvent: 'prompt:event',
  connectionStatusChanged: 'connection:status-changed',
  historyChanged: 'history:changed',
  notice: 'app:notice',
  updaterState: 'updater:state',
  downloadState: 'download:state',
} as const

function requireString(value: unknown, name: string): string {
  if (typeof value !== 'string') {
    throw new TypeError(`${name} must be a string.`)
  }
  return value
}

function requireNonEmptyString(value: unknown, name: string): string {
  const text = requireString(value, name)
  if (text.length === 0) throw new TypeError(`${name} must not be empty.`)
  return text
}

function requireSessionTitle(value: unknown): string {
  const title = requireNonEmptyString(value, 'session title').trim()
  if (title.length === 0) throw new TypeError('session title must not be empty.')
  return title
}

function requireNullableString(value: unknown, name: string): string | null {
  if (value === null || value === undefined) return null
  if (typeof value !== 'string') {
    throw new TypeError(`${name} must be a string or null.`)
  }
  return value
}

function requirePresentNullableString(
  record: Record<string, unknown>,
  key: string,
  label: string,
): string | null {
  if (!(key in record)) {
    throw new TypeError(`${label} is required and must be a string or null.`)
  }
  return requireNullableString(record[key], label)
}

function requireConfig(value: unknown): ClientConfig {
  if (!isRecord(value)) throw new TypeError('config must be an object.')
  return {
    serverTicket: requirePresentNullableString(value, 'serverTicket', 'config.serverTicket'),
    serverNodeId: requirePresentNullableString(value, 'serverNodeId', 'config.serverNodeId'),
    relayUrl: requirePresentNullableString(value, 'relayUrl', 'config.relayUrl'),
  }
}

function requireAttachments(value: unknown): AttachmentPayload[] {
  if (!Array.isArray(value)) throw new TypeError('prompt.attachments must be an array.')
  if (!isValidAttachmentCount(value.length)) {
    throw new TypeError('prompt.attachments exceeds the attachment count limit.')
  }

  const ids = new Set<string>()
  let totalSize = 0
  return value.map((entry, index): AttachmentPayload => {
    if (!isRecord(entry)) {
      throw new TypeError(`prompt.attachments[${index}] must be an object.`)
    }

    const fields = readAttachmentFields(entry)
    if (!fields) {
      throw new TypeError(`prompt.attachments[${index}] is invalid.`)
    }
    if (ids.has(fields.id)) {
      throw new TypeError(`prompt.attachments[${index}].id is invalid or duplicated.`)
    }
    ids.add(fields.id)

    const data = requireString(entry.data, `prompt.attachments[${index}].data`)
    totalSize += fields.size
    if (!isValidTotalAttachmentSize(totalSize)) {
      throw new TypeError('prompt.attachments exceeds the total size limit.')
    }

    return { ...fields, data }
  })
}

function requireFilePath(value: unknown, name: string): string {
  const path = requireNonEmptyString(value, name)
  if (
    path.includes('\0') ||
    new TextEncoder().encode(path).byteLength > MANAGED_FILE_PATH_MAX_BYTES
  ) {
    throw new TypeError(`${name} is invalid.`)
  }
  return path
}

function requireFileBoolean(value: unknown, name: string): boolean {
  if (typeof value !== 'boolean') throw new TypeError(`${name} must be a boolean.`)
  return value
}

function requireFileUploadSize(value: unknown): number {
  if (
    typeof value !== 'number' ||
    !Number.isSafeInteger(value) ||
    value <= 0 ||
    value > MANAGED_FILE_MAX_BYTES
  ) {
    throw new TypeError('upload size is invalid.')
  }
  return value
}

function requireFileUploadId(value: unknown): string {
  const id = requireNonEmptyString(value, 'upload id')
  if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(id)) {
    throw new TypeError('upload id is invalid.')
  }
  return id
}

function requireFileUploadChunk(value: unknown): string {
  if (typeof value !== 'string') throw new TypeError('upload chunk must be a string.')
  if (value.length === 0 || value.length % 4 !== 0) {
    throw new TypeError('upload chunk is invalid.')
  }
  if (!/^[A-Za-z0-9+/]*={0,2}$/.test(value)) {
    throw new TypeError('upload chunk is invalid.')
  }
  const padding = value.endsWith('==') ? 2 : value.endsWith('=') ? 1 : 0
  const decodedLength = (value.length / 4) * 3 - padding
  if (decodedLength <= 0 || decodedLength > FILE_UPLOAD_CHUNK_BYTES) {
    throw new TypeError('upload chunk exceeds the size limit.')
  }
  return value
}

function parseFileEntry(value: unknown): ManagedFileEntry {
  const listing = parseManagedFileListing({
    path: '/',
    parent: null,
    canChangePath: false,
    roots: [],
    entries: [value],
  })
  if (listing.entries.length !== 1) throw new TypeError('file entry is invalid.')
  return listing.entries[0]
}

const DOWNLOAD_STATUSES = new Set([
  'offered',
  'queued',
  'downloading',
  'paused',
  'interrupted',
  'complete',
  'failed',
  'cancelled',
  'deleted',
  'expired',
])

function requireFileId(value: unknown, name: string): string {
  const id = requireNonEmptyString(value, name)
  if (!/^[A-Za-z0-9_-]{1,64}$/.test(id)) {
    throw new TypeError(`${name} is invalid.`)
  }
  return id
}

function requireDownloadState(value: unknown): DownloadState {
  if (!isRecord(value)) throw new TypeError('download must be an object.')
  const id = requireFileId(value.id, 'download.id')
  const status = value.status
  if (typeof status !== 'string' || !DOWNLOAD_STATUSES.has(status)) {
    throw new TypeError('download.status is invalid.')
  }
  const size = value.size
  const bytes = value.bytes
  if (
    typeof size !== 'number' ||
    !Number.isSafeInteger(size) ||
    size <= 0 ||
    typeof bytes !== 'number' ||
    !Number.isSafeInteger(bytes) ||
    bytes < 0
  ) {
    throw new TypeError('download size or progress is invalid.')
  }
  const path = value.path
  if (path !== undefined && path !== 'direct' && path !== 'relay') {
    throw new TypeError('download.path is invalid.')
  }
  const error = value.error
  if (error !== undefined && typeof error !== 'string') {
    throw new TypeError('download.error is invalid.')
  }
  return {
    id,
    toolCallId: requireNonEmptyString(value.toolCallId, 'download.toolCallId'),
    name: requireNonEmptyString(value.name, 'download.name'),
    mime: requireNonEmptyString(value.mime, 'download.mime'),
    size,
    bytes,
    status: status as DownloadState['status'],
    ...(path === undefined ? {} : { path }),
    ...(error === undefined ? {} : { error }),
  }
}

function requirePromptSubmission(value: unknown): PromptSubmission {
  if (!isRecord(value)) throw new TypeError('prompt must be an object.')
  const attachments =
    value.attachments === undefined ? undefined : requireAttachments(value.attachments)
  return {
    sessionId: requireNonEmptyString(value.sessionId, 'prompt.sessionId'),
    text: requireString(value.text, 'prompt.text'),
    ...(attachments === undefined ? {} : { attachments }),
  }
}

const MAX_UI_FRAME_BYTES = 256 * 1024

function requirePromptResponse(value: unknown): PromptResponse {
  if (!isRecord(value)) throw new TypeError('ui response must be an object.')
  const responseType = value.responseType
  if (responseType !== 'answer' && responseType !== 'spec_validation') {
    throw new TypeError('ui response.responseType is invalid.')
  }
  if (!isRecord(value.payload)) {
    throw new TypeError('ui response.payload must be an object.')
  }
  const response: PromptResponse = {
    requestId: requireNonEmptyString(value.requestId, 'ui response.requestId'),
    toolCallId: requireNonEmptyString(value.toolCallId, 'ui response.toolCallId'),
    responseType,
    payload: value.payload,
  }
  if (new TextEncoder().encode(JSON.stringify(response.payload)).byteLength > MAX_UI_FRAME_BYTES) {
    throw new TypeError('ui response.payload exceeds the 256 KiB limit.')
  }
  return response
}

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args)
  } catch (error) {
    throw toError(error)
  }
}

function subscribe<T>(event: string, handler: (payload: T) => void): () => void {
  if (typeof handler !== 'function') {
    throw new TypeError('The event handler must be a function.')
  }

  let unlisten: UnlistenFn | null = null
  let disposed = false

  void listen<T>(event, (incoming) => {
    handler(incoming.payload)
  })
    .then((stop) => {
      if (disposed) {
        stop()
        return
      }
      unlisten = stop
    })
    .catch(() => undefined)

  return () => {
    disposed = true
    if (unlisten) {
      unlisten()
      unlisten = null
    }
  }
}

const api: IpcApi = {
  getIdentity: async () => call('identity_get'),

  getConfig: async () => call('config_get'),

  saveConfig: async (config: ClientConfig) =>
    call('config_save', { payload: requireConfig(config) }),

  getConnectionStatus: async () => call<ConnectionStatus>('connection_status'),

  connect: async () => call<ConnectionStatus>('connection_connect'),

  disconnect: async () => {
    await call('connection_disconnect')
  },

  listSessions: async () => call<SessionSummary[]>('sessions_list'),

  createSession: async () => call<SessionSummary>('sessions_create'),

  activateSession: async (id: string) =>
    call<SessionSnapshot>('sessions_activate', {
      sessionId: requireNonEmptyString(id, 'session id'),
    }),

  renameSession: async (id: string, title: string) =>
    call<SessionSummary>('sessions_rename', {
      sessionId: requireNonEmptyString(id, 'session id'),
      title: requireSessionTitle(title),
    }),

  deleteSession: async (id: string) =>
    call<SessionDeletionResult>('sessions_delete', {
      sessionId: requireNonEmptyString(id, 'session id'),
    }),

  getSession: async (id: string) =>
    call<SessionSnapshot>('sessions_get', {
      sessionId: requireNonEmptyString(id, 'session id'),
    }),

  getActiveSession: async () => call<SessionSnapshot>('sessions_get_active'),

  promptHistory: async () => call<string[]>('prompt_history'),

  getNotices: async () => call<AppNotice[]>('notices_get'),

  sendPrompt: async (input: PromptSubmission) =>
    call<{ requestId: string }>('prompt_send', {
      payload: requirePromptSubmission(input),
    }),

  cancelPrompt: async (target) => {
    if (target === undefined) {
      return call<boolean>('prompt_cancel')
    }
    return call<boolean>('prompt_cancel', {
      payload: { sessionId: requireNonEmptyString(target.sessionId, 'cancel.sessionId') },
    })
  },

  respondToPrompt: async (input: PromptResponse) =>
    call<boolean>('prompt_respond', { payload: requirePromptResponse(input) }),

  copyText: async (text: string) => {
    await call('clipboard_write', { text: requireString(text, 'text') })
  },

  attachmentSupported: async () => call<boolean>('attachment_supported'),

  serverCommands: async () => call<SlashCommand[]>('commands_catalog'),

  modelsCatalog: async (sessionId: string) =>
    call<ModelCatalog>('models_catalog', {
      sessionId: requireNonEmptyString(sessionId, 'session id'),
    }),

  selectModel: async (sessionId: string, model: string, provider: string, mode?: string) =>
    call<string>('model_select', {
      sessionId: requireNonEmptyString(sessionId, 'session id'),
      model: requireNonEmptyString(model, 'model id'),
      provider: requireNonEmptyString(provider, 'provider slug'),
      mode: mode === undefined ? null : requireNonEmptyString(mode, 'model mode'),
    }),

  attachmentRead: async (sessionId: string, attachmentId: string) => {
    const session = requireNonEmptyString(sessionId, 'session id')
    const attachment = requireNonEmptyString(attachmentId, 'attachment id')
    if (!isValidAttachmentId(attachment)) throw new TypeError('attachment id is invalid.')
    return call<string>('attachment_read', { sessionId: session, attachmentId: attachment })
  },

  filesList: async (path?: string) => {
    const target = path === undefined ? null : requireFilePath(path, 'file path')
    const value = await call<unknown>('files_list', { path: target })
    return parseManagedFileListing(value)
  },

  filesCreateDirectory: async (path: string) => {
    const value = await call<unknown>('files_create_directory', {
      path: requireFilePath(path, 'file path'),
    })
    return parseFileEntry(value)
  },

  filesDelete: async (path: string, recursive: boolean) => {
    await call('files_delete', {
      path: requireFilePath(path, 'file path'),
      recursive: requireFileBoolean(recursive, 'recursive'),
    })
  },

  filesDownload: async (path: string) => {
    const saved = await call<unknown>('files_download', {
      path: requireFilePath(path, 'file path'),
    })
    if (typeof saved !== 'string' || saved.length === 0) {
      throw new TypeError('file download path is invalid.')
    }
    return saved
  },

  filesUploadBegin: async (path: string, size: number) => {
    const id = await call<unknown>('files_upload_begin', {
      path: requireFilePath(path, 'file path'),
      size: requireFileUploadSize(size),
    })
    return requireFileUploadId(id)
  },

  filesUploadChunk: async (uploadId: string, data: string) => {
    await call('files_upload_chunk', {
      uploadId: requireFileUploadId(uploadId),
      data: requireFileUploadChunk(data),
    })
  },

  filesUploadFinish: async (uploadId: string) => {
    const value = await call<unknown>('files_upload_finish', {
      uploadId: requireFileUploadId(uploadId),
    })
    return parseFileEntry(value)
  },

  filesUploadCancel: async (uploadId: string) => {
    await call('files_upload_cancel', {
      uploadId: requireFileUploadId(uploadId),
    })
  },

  listDownloads: async () => call<DownloadState[]>('downloads_list'),

  startDownload: async (fileId: string) =>
    call<DownloadState>('download_start', {
      payload: { fileId: requireFileId(fileId, 'file id') },
    }),

  pauseDownload: async (fileId: string) =>
    call<DownloadState>('download_pause', {
      payload: { fileId: requireFileId(fileId, 'file id') },
    }),

  resumeDownload: async (fileId: string) =>
    call<DownloadState>('download_resume', {
      payload: { fileId: requireFileId(fileId, 'file id') },
    }),

  cancelDownload: async (fileId: string) =>
    call<DownloadState>('download_cancel', {
      payload: { fileId: requireFileId(fileId, 'file id') },
    }),

  deleteDownload: async (fileId: string) =>
    call<DownloadState>('download_delete', {
      payload: { fileId: requireFileId(fileId, 'file id') },
    }),

  openDownload: async (fileId: string) => {
    await call('download_open', { payload: { fileId: requireFileId(fileId, 'file id') } })
  },

  saveDownloadAs: async (fileId: string) =>
    call<boolean>('download_save_as', {
      payload: { fileId: requireFileId(fileId, 'file id') },
    }),

  previewDownload: async (fileId: string) =>
    call<string>('download_preview', {
      payload: { fileId: requireFileId(fileId, 'file id') },
    }),

  clipboardReadImage: async () =>
    call<{ mime: string; data: string } | null>('clipboard_read_image'),

  checkForUpdate: async () => call<UpdaterState>('updater_check'),

  installUpdate: async () => call<UpdaterState>('updater_install'),

  restartForUpdate: async () => {
    await call('updater_restart')
  },

  openReleasePage: async () => {
    await call('updater_open_release_page')
  },

  onPromptEvent: (handler: (event: PromptEvent) => void) =>
    subscribe(EVENTS.promptEvent, handler),

  onConnectionStatus: (handler: (status: ConnectionStatus) => void) =>
    subscribe(EVENTS.connectionStatusChanged, handler),

  onHistoryChanged: (handler: () => void) =>
    subscribe(EVENTS.historyChanged, handler),

  onNotice: (handler: (notice: AppNotice) => void) => subscribe(EVENTS.notice, handler),

  onDownloadState: (handler: (state: DownloadState) => void) =>
    subscribe<unknown>(EVENTS.downloadState, (payload) => handler(requireDownloadState(payload))),

  onUpdaterState: (handler: (state: UpdaterState) => void) =>
    subscribe(EVENTS.updaterState, handler),
}

export const bridge: IpcApi = Object.freeze(api)
