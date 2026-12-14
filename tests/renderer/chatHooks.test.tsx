import { act, useReducer, useRef } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ConnectionStatus } from 'hermes-app-common'
import { useDownloads } from '@renderer/hooks/useDownloads'
import { useModelCatalog } from '@renderer/hooks/useModelCatalog'
import { useNotices } from '@renderer/hooks/useNotices'
import { useSessionLifecycle } from '@renderer/hooks/useSessionLifecycle'
import { downloadPreviewCache } from '@renderer/previewCache'
import { SessionBookkeeping } from '@renderer/state/sessionBookkeeping'
import { chatReducer, initialChatState, type ChatState } from '@renderer/state/chatReducer'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const session = {
  id: 'session-a',
  title: 'Session A',
  createdAt: '2026-01-01T00:00:00.000Z',
  updatedAt: '2026-01-01T00:00:01.000Z',
}

const catalog = {
  providers: [],
  currentModel: 'hermes-test',
  currentProvider: 'test',
}

const api = vi.hoisted(() => ({
  getIdentity: vi.fn(),
  getConfig: vi.fn(),
  saveConfig: vi.fn(),
  getConnectionStatus: vi.fn(),
  connect: vi.fn(),
  disconnect: vi.fn(),
  listSessions: vi.fn(),
  createSession: vi.fn(),
  activateSession: vi.fn(),
  renameSession: vi.fn(),
  deleteSession: vi.fn(),
  getSession: vi.fn(),
  getActiveSession: vi.fn(),
  promptHistory: vi.fn(),
  getNotices: vi.fn(),
  sendPrompt: vi.fn(),
  cancelPrompt: vi.fn(),
  respondToPrompt: vi.fn(),
  attachmentSupported: vi.fn(),
  serverCommands: vi.fn(),
  modelsCatalog: vi.fn(),
  selectModel: vi.fn(),
  listDownloads: vi.fn(),
  startDownload: vi.fn(),
  pauseDownload: vi.fn(),
  resumeDownload: vi.fn(),
  cancelDownload: vi.fn(),
  deleteDownload: vi.fn(),
  openDownload: vi.fn(),
  saveDownloadAs: vi.fn(),
  previewDownload: vi.fn(),
  copyText: vi.fn(),
  attachmentRead: vi.fn(),
  onPromptEvent: vi.fn(),
  onConnectionStatus: vi.fn(),
  onHistoryChanged: vi.fn(),
  onNotice: vi.fn(),
  onDownloadState: vi.fn(),
  checkForUpdate: vi.fn(),
  installUpdate: vi.fn(),
  restartForUpdate: vi.fn(),
  openReleasePage: vi.fn(),
  onUpdaterState: vi.fn(),
}))

vi.mock('@renderer/bridge', () => ({ bridge: api }))

let root: Root | null = null
let container: HTMLDivElement | null = null

let probe: Record<string, unknown> = {}
const noPrefetch = async (): Promise<void> => undefined

async function flush(): Promise<void> {
  await act(async () => {
    for (let index = 0; index < 10; index += 1) await Promise.resolve()
  })
}

async function mount(render: () => React.ReactNode): Promise<void> {
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
  await act(async () => {
    root?.render(render())
  })
  await flush()
}

function stateWith(overrides: Partial<ChatState>): ChatState {
  return { ...initialChatState, ...overrides }
}

const CONNECTED: ConnectionStatus = { state: 'connected' }

beforeEach(() => {
  vi.clearAllMocks()
  probe = {}
  downloadPreviewCache.clear()
  api.getIdentity.mockResolvedValue({ nodeId: 'client-node' })
  api.getConfig.mockResolvedValue({ serverTicket: null, serverNodeId: null, relayUrl: null })
  api.getConnectionStatus.mockResolvedValue(CONNECTED)
  api.listSessions.mockResolvedValue([session])
  api.getActiveSession.mockResolvedValue({ session, messages: [] })
  api.getNotices.mockResolvedValue([])
  api.listDownloads.mockResolvedValue([])
  api.modelsCatalog.mockResolvedValue(catalog)
  api.onConnectionStatus.mockReturnValue(() => undefined)
  api.onHistoryChanged.mockReturnValue(() => undefined)
  api.onNotice.mockReturnValue(() => undefined)
  api.onDownloadState.mockReturnValue(() => undefined)
  api.copyText.mockResolvedValue(undefined)
})

afterEach(async () => {
  await act(async () => {
    root?.unmount()
  })
  container?.remove()
  root = null
  container = null
})

describe('session lifecycle hook', () => {
  function Host(): null {
    const [state, dispatch] = useReducer(chatReducer, initialChatState)
    const stateRef = useRef(state)
    stateRef.current = state
    const bookkeeping = useRef(new SessionBookkeeping()).current
    const lifecycle = useSessionLifecycle(dispatch, stateRef, noPrefetch, bookkeeping)
    probe = { state, ...lifecycle }
    return null
  }

  it('bootstraps and creates a session through the bridge', async () => {
    await mount(() => <Host />)

    const bootstrapped = probe.state as ChatState
    expect(bootstrapped.activeSessionId).toBe('session-a')
    expect(api.onPromptEvent).not.toHaveBeenCalled()

    const created = { ...session, id: 'session-b', title: 'Session B' }
    api.createSession.mockResolvedValue(created)
    await act(async () => {
      await (probe.createSession as () => Promise<void>)()
    })
    await flush()

    expect(api.createSession).toHaveBeenCalledTimes(1)
    expect((probe.state as ChatState).activeSessionId).toBe('session-b')
  })
})

describe('model catalog hook', () => {
  function Host(): null {
    const [state, dispatch] = useReducer(
      chatReducer,
      stateWith({ connection: CONNECTED, activeSessionId: 'session-a' }),
    )
    const stateRef = useRef(state)
    stateRef.current = state
    const bookkeeping = useRef(new SessionBookkeeping()).current
    const model = useModelCatalog(
      dispatch,
      stateRef,
      state.activeSessionId,
      state.connection.state,
      bookkeeping,
    )
    probe = { state, ...model }
    return null
  }

  it('loads the active catalog and the picker through the bridge', async () => {
    await mount(() => <Host />)

    expect(api.modelsCatalog).toHaveBeenCalledWith('session-a')
    expect((probe.state as ChatState).modelCatalogs['session-a']).toEqual(catalog)

    await act(async () => {
      await (probe.openModelPicker as (id: string) => Promise<void>)('session-a')
    })
    await flush()

    const after = probe.state as ChatState
    expect(after.modelPicker.sessionId).toBe('session-a')
    expect(after.modelPicker.loading).toBe(false)
    expect(api.modelsCatalog).toHaveBeenCalledTimes(2)
  })
})

describe('downloads hook', () => {
  function Host(): null {
    const [state, dispatch] = useReducer(chatReducer, initialChatState)
    probe = { state, ...useDownloads(dispatch) }
    return null
  }

  const download = {
    id: 'file-1',
    toolCallId: 'serve',
    name: 'backup.tar',
    mime: 'application/x-tar',
    size: 1024,
    bytes: 0,
    status: 'offered' as const,
  }

  it('applies the command result and clears the preview cache on delete', async () => {
    await mount(() => <Host />)

    api.startDownload.mockResolvedValue(download)
    await act(async () => {
      await (probe.startDownload as (id: string) => Promise<void>)('file-1')
    })
    await flush()
    expect((probe.state as ChatState).downloads['file-1']).toEqual(download)

    downloadPreviewCache.set('file-1', 'data:image/jpeg;base64,AA==')
    api.deleteDownload.mockResolvedValue({ ...download, status: 'deleted' })
    await act(async () => {
      await (probe.deleteDownload as (id: string) => Promise<void>)('file-1')
    })
    await flush()

    expect(api.deleteDownload).toHaveBeenCalledWith('file-1')
    expect(downloadPreviewCache.get('file-1')).toBeUndefined()
    expect((probe.state as ChatState).downloads['file-1']?.status).toBe('deleted')
  })
})

describe('notices hook', () => {
  function Host(): null {
    const [state, dispatch] = useReducer(chatReducer, initialChatState)
    probe = { state, ...useNotices(dispatch, state.notices) }
    return null
  }

  it('turns a clipboard failure into a dismissal-proof warning and dismisses it', async () => {
    await mount(() => <Host />)

    api.copyText.mockRejectedValue(new Error('clipboard unavailable'))
    await act(async () => {
      await (probe.copyText as (text: string) => Promise<void>)('answer')
    })
    await flush()

    const notices = (probe.state as ChatState).notices
    expect(notices.map((notice) => notice.message)).toEqual(['clipboard unavailable'])

    act(() => {
      ;(probe.dismissNotice as (id: string) => void)(notices[0]!.id)
    })
    await flush()
    expect((probe.state as ChatState).notices).toEqual([])
  })
})
