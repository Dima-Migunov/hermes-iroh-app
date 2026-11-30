import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { IpcApi, PromptResponse, PromptSubmission } from '@shared/ipc'
import type {
  AttachmentPayload,
  AppNotice,
  ClientConfig,
  ConnectionStatus,
  PromptEvent,
  SessionDeletionResult,
  SessionSnapshot,
  SessionSummary,
  UpdaterState,
} from '@shared/protocol'
import {
  isValidAttachmentCount,
  isValidAttachmentSize,
  isValidTotalAttachmentSize,
  isValidAttachmentId,
  isSafeAttachmentName,
  isValidAttachmentMime,
} from './attachments'

const EVENTS = {
  promptEvent: 'prompt:event',
  connectionStatusChanged: 'connection:status-changed',
  historyChanged: 'history:changed',
  notice: 'app:notice',
  updaterState: 'updater:state',
} as const

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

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

    const id = requireNonEmptyString(entry.id, `prompt.attachments[${index}].id`)
    if (!isValidAttachmentId(id) || ids.has(id)) {
      throw new TypeError(`prompt.attachments[${index}].id is invalid or duplicated.`)
    }
    ids.add(id)

    const kind = entry.kind
    if (kind !== 'image' && kind !== 'file') {
      throw new TypeError(`prompt.attachments[${index}].kind is invalid.`)
    }

    const name = requireString(entry.name, `prompt.attachments[${index}].name`)
    if (!isSafeAttachmentName(name)) {
      throw new TypeError(`prompt.attachments[${index}].name is invalid.`)
    }

    const mime = requireString(entry.mime, `prompt.attachments[${index}].mime`)
    if (!isValidAttachmentMime(mime)) {
      throw new TypeError(`prompt.attachments[${index}].mime is invalid.`)
    }

    const size = entry.size
    if (
      typeof size !== 'number' ||
      !Number.isSafeInteger(size) ||
      !isValidAttachmentSize(size)
    ) {
      throw new TypeError(`prompt.attachments[${index}].size is invalid.`)
    }

    const data = requireString(entry.data, `prompt.attachments[${index}].data`)
    totalSize += size
    if (!isValidTotalAttachmentSize(totalSize)) {
      throw new TypeError('prompt.attachments exceeds the total size limit.')
    }

    return { id, kind, name, mime, size, data }
  })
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

function toError(error: unknown): Error {
  if (error instanceof Error) return new Error(error.message)
  if (typeof error === 'string') return new Error(error)
  if (isRecord(error) && typeof error.message === 'string') {
    const converted = new Error(error.message)
    if (typeof error.code === 'string') {
      Object.assign(converted, { code: error.code })
    }
    return converted
  }
  return new Error('An unexpected error occurred.')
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

  attachmentRead: async (sessionId: string, attachmentId: string) => {
    const session = requireNonEmptyString(sessionId, 'session id')
    const attachment = requireNonEmptyString(attachmentId, 'attachment id')
    if (!isValidAttachmentId(attachment)) throw new TypeError('attachment id is invalid.')
    return call<string>('attachment_read', { sessionId: session, attachmentId: attachment })
  },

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

  onUpdaterState: (handler: (state: UpdaterState) => void) =>
    subscribe(EVENTS.updaterState, handler),
}

export const bridge: IpcApi = Object.freeze(api)
