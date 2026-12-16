import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AppNotice, ConnectionStatus, ModelCatalog, SessionSnapshot, SessionSummary } from 'hermes-app-common'
import type { ClientConfig } from '@shared/protocol'
import { useChatController, type ChatController } from '@renderer/useChatController'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const sessionA: SessionSummary = {
  id: 'session-a',
  title: 'Session A',
  createdAt: '2026-01-01T00:00:00.000Z',
  updatedAt: '2026-01-01T00:00:01.000Z',
}

const sessionB: SessionSummary = {
  id: 'session-b',
  title: 'Session B',
  createdAt: '2026-01-01T00:00:02.000Z',
  updatedAt: '2026-01-01T00:00:02.000Z',
}

const config: ClientConfig = { serverTicket: null, serverNodeId: null, relayUrl: null }

const catalogA: ModelCatalog = {
  providers: [
    {
      slug: 'openai',
      name: 'OpenAI',
      models: ['gpt-5.1', 'gpt-5.1-mini'],
      totalModels: 2,
      isCurrent: true,
    },
  ],
  currentModel: 'gpt-5.1',
  currentProvider: 'openai',
}

const catalogB: ModelCatalog = {
  providers: [
    {
      slug: 'anthropic',
      name: 'Anthropic',
      models: ['claude-sonnet'],
      totalModels: 1,
      isCurrent: true,
    },
  ],
  currentModel: 'claude-sonnet',
  currentProvider: 'anthropic',
}

interface Deferred<T> {
  promise: Promise<T>
  resolve(value: T): void
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((res) => {
    resolve = res
  })
  return { promise, resolve }
}

async function flush(): Promise<void> {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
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
  getNotices: vi.fn(),
  listDownloads: vi.fn(),
  attachmentSupported: vi.fn(),
  attachmentRead: vi.fn(),
  modelsCatalog: vi.fn(),
  selectModel: vi.fn(),
  pauseDownload: vi.fn(),
  resumeDownload: vi.fn(),
  cancelDownload: vi.fn(),
  deleteDownload: vi.fn(),
  openDownload: vi.fn(),
  saveDownloadAs: vi.fn(),
  copyText: vi.fn(),
  onPromptEvent: vi.fn(),
  onConnectionStatus: vi.fn(),
  onHistoryChanged: vi.fn(),
  onNotice: vi.fn(),
  onDownloadState: vi.fn(),
}))

vi.mock('@renderer/bridge', () => ({ bridge: api }))

const historyHandlers: Array<() => void> = []
const noticeHandlers: Array<(notice: AppNotice) => void> = []
const statusHandlers: Array<(status: ConnectionStatus) => void> = []

function snapshotOf(session: SessionSummary): SessionSnapshot {
  return { session, messages: [] }
}

beforeEach(() => {
  vi.resetAllMocks()
  historyHandlers.length = 0
  noticeHandlers.length = 0
  statusHandlers.length = 0

  api.getIdentity.mockResolvedValue({ nodeId: 'client-node' })
  api.getConfig.mockResolvedValue(config)
  api.getConnectionStatus.mockResolvedValue({ state: 'connected' })
  api.listSessions.mockResolvedValue([sessionA, sessionB])
  api.getActiveSession.mockResolvedValue(snapshotOf(sessionA))
  api.getNotices.mockResolvedValue([])
  api.onPromptEvent.mockReturnValue(() => undefined)
  api.onConnectionStatus.mockImplementation((handler: (status: ConnectionStatus) => void) => {
    statusHandlers.push(handler)
    return () => undefined
  })
  api.onHistoryChanged.mockImplementation((handler: () => void) => {
    historyHandlers.push(handler)
    return () => undefined
  })
  api.onNotice.mockImplementation((handler: (notice: AppNotice) => void) => {
    noticeHandlers.push(handler)
    return () => undefined
  })
  api.listDownloads.mockResolvedValue([])
  api.onDownloadState.mockReturnValue(() => undefined)
  api.modelsCatalog.mockResolvedValue(catalogA)
  api.selectModel.mockResolvedValue('')
})

let root: Root | null = null
let container: HTMLDivElement | null = null
let controller: ChatController

function Probe() {
  controller = useChatController()
  return null
}

async function mount(): Promise<void> {
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
  await act(async () => {
    root?.render(<Probe />)
  })
  await flush()
}

afterEach(async () => {
  await act(async () => {
    root?.unmount()
  })
  container?.remove()
  root = null
  container = null
})

describe('useChatController bootstrap', () => {
  it('leaves prompt events to the runtime adapter', async () => {
    await mount()

    // Sidebar previews have no rendering consumer, so the app reducer no longer
    // subscribes to the stream and never re-renders per delta.
    expect(api.onPromptEvent).not.toHaveBeenCalled()
    expect(Object.keys(controller.state.transcripts)).toEqual(['session-a'])
  })

  it('still bootstraps sessions when the notices read fails', async () => {
    api.getNotices.mockRejectedValue(new Error('notices unavailable'))
    await mount()

    expect(controller.state.activeSessionId).toBe('session-a')
    expect(controller.state.sessions.map((session) => session.id)).toEqual([
      'session-a',
      'session-b',
    ])
    expect(controller.state.notices.map((notice) => notice.message)).toEqual([
      'notices unavailable',
    ])
  })

  it('keeps a notice that arrives before bootstrap resolves', async () => {
    const bootstrap = deferred<SessionSnapshot>()
    api.getActiveSession.mockReturnValue(bootstrap.promise)
    await mount()
    expect(controller.state.activeSessionId).toBeNull()

    await act(async () => {
      noticeHandlers[0]?.({ level: 'warning', message: 'live notice' })
    })
    await act(async () => {
      bootstrap.resolve(snapshotOf(sessionA))
    })
    await flush()

    expect(controller.state.notices.map((notice) => notice.message)).toEqual([
      'live notice',
    ])
    expect(controller.state.activeSessionId).toBe('session-a')
  })

  it('merges a startup notice with a live one', async () => {
    api.getNotices.mockResolvedValue([{ level: 'warning', message: 'startup notice' }])
    const bootstrap = deferred<SessionSnapshot>()
    api.getActiveSession.mockReturnValue(bootstrap.promise)
    await mount()

    await act(async () => {
      noticeHandlers[0]?.({ level: 'warning', message: 'live notice' })
    })
    await act(async () => {
      bootstrap.resolve(snapshotOf(sessionA))
    })
    await flush()

    expect(controller.state.notices.map((notice) => notice.message)).toEqual([
      'live notice',
      'startup notice',
    ])
  })

  it('keeps a newer connected status across a slow bootstrap', async () => {
    api.getConnectionStatus.mockResolvedValue({ state: 'disconnected' })
    const bootstrap = deferred<SessionSnapshot>()
    api.getActiveSession.mockReturnValue(bootstrap.promise)
    await mount()
    expect(controller.state.connection.state).toBe('disconnected')

    await act(async () => {
      statusHandlers[0]?.({ state: 'connected' })
    })
    await act(async () => {
      bootstrap.resolve(snapshotOf(sessionA))
    })
    await flush()

    expect(controller.state.connection.state).toBe('connected')
    expect(controller.state.activeSessionId).toBe('session-a')
  })

  it('does not resurrect a session deleted during bootstrap', async () => {
    const bootstrap = deferred<SessionSnapshot>()
    api.getActiveSession.mockReturnValue(bootstrap.promise)
    api.deleteSession.mockResolvedValue({ sessions: [sessionA], activeSession: snapshotOf(sessionA), agentSessionDeleted: true })
    await mount()

    await act(async () => {
      await controller.deleteSession(sessionB.id)
    })
    await act(async () => {
      bootstrap.resolve(snapshotOf(sessionA))
    })
    await flush()

    expect(controller.state.sessions.map((session) => session.id)).not.toContain(
      sessionB.id,
    )
  })

  it('still shows backend recovery notices when no active session loads', async () => {
    api.getActiveSession.mockRejectedValue(new Error('No active session is available.'))
    api.getNotices.mockResolvedValue([
      { level: 'warning', message: 'Chat history could not be loaded: index.json' },
    ])
    await mount()

    expect(controller.state.activeSessionId).toBeNull()
    expect(controller.state.notices.map((notice) => notice.message)).toContain(
      'Chat history could not be loaded: index.json',
    )
  })

  it('keeps a session selected while bootstrap is still loading', async () => {
    const bootstrap = deferred<SessionSnapshot>()
    api.getActiveSession.mockReturnValue(bootstrap.promise)
    api.activateSession.mockResolvedValue(snapshotOf(sessionB))
    await mount()

    await act(async () => {
      await controller.activateSession('session-b')
    })
    await act(async () => {
      bootstrap.resolve(snapshotOf(sessionA))
    })
    await flush()

    expect(controller.state.activeSessionId).toBe('session-b')
    expect(controller.state.transcripts['session-b']).toBeDefined()
  })

  it('fetches the model catalog once per session during startup', async () => {
    await mount()

    expect(api.modelsCatalog.mock.calls.filter(([id]) => id === 'session-a')).toHaveLength(1)
  })

  it('refreshes the catalog for the real session when the connection arrives first', async () => {
    api.getConnectionStatus.mockResolvedValue({ state: 'disconnected' })
    const bootstrap = deferred<SessionSnapshot>()
    api.getActiveSession.mockReturnValue(bootstrap.promise)
    await mount()

    await act(async () => {
      statusHandlers[0]?.({ state: 'connected' })
    })
    await act(async () => {
      bootstrap.resolve(snapshotOf(sessionA))
    })
    await flush()

    expect(api.modelsCatalog).toHaveBeenCalledWith('session-a')
  })
})

describe('useChatController notice timeouts', () => {
  it('removes an auto-dismiss notice at its timeout and keeps warnings', async () => {
    vi.useFakeTimers()
    try {
      await mount()
      await act(async () => {
        noticeHandlers[0]?.({ level: 'info', message: 'Downloaded a.png', autoDismissMs: 7000 })
        noticeHandlers[0]?.({ level: 'warning', message: 'Keep me' })
      })
      expect(controller.state.notices.map((notice) => notice.message)).toEqual([
        'Downloaded a.png',
        'Keep me',
      ])

      await act(async () => {
        vi.advanceTimersByTime(6999)
      })
      expect(controller.state.notices.map((notice) => notice.message)).toEqual([
        'Downloaded a.png',
        'Keep me',
      ])

      await act(async () => {
        vi.advanceTimersByTime(1)
      })
      expect(controller.state.notices.map((notice) => notice.message)).toEqual(['Keep me'])
    } finally {
      vi.useRealTimers()
    }
  })

  it('dismisses a notice immediately without a late removal touching another notice', async () => {
    vi.useFakeTimers()
    try {
      await mount()
      await act(async () => {
        noticeHandlers[0]?.({ level: 'info', message: 'Downloaded b.png', autoDismissMs: 7000 })
        noticeHandlers[0]?.({ level: 'warning', message: 'Keep me' })
      })

      const info = controller.state.notices.find((notice) => notice.level === 'info')
      await act(async () => {
        controller.dismissNotice(info!.id)
      })
      expect(controller.state.notices.map((notice) => notice.message)).toEqual(['Keep me'])

      await act(async () => {
        vi.advanceTimersByTime(7000)
      })
      expect(controller.state.notices.map((notice) => notice.message)).toEqual(['Keep me'])
    } finally {
      vi.useRealTimers()
    }
  })

  it('gives two same-name info notices separate timers', async () => {
    vi.useFakeTimers()
    try {
      await mount()
      await act(async () => {
        noticeHandlers[0]?.({ level: 'info', message: 'Downloaded same.txt', autoDismissMs: 1000 })
        noticeHandlers[0]?.({ level: 'info', message: 'Downloaded same.txt', autoDismissMs: 2000 })
      })
      expect(controller.state.notices).toHaveLength(2)

      await act(async () => {
        vi.advanceTimersByTime(1000)
      })
      expect(controller.state.notices).toHaveLength(1)

      await act(async () => {
        vi.advanceTimersByTime(1000)
      })
      expect(controller.state.notices).toHaveLength(0)
    } finally {
      vi.useRealTimers()
    }
  })

  it('clears pending notice timers on unmount', async () => {
    vi.useFakeTimers()
    try {
      await mount()
      // React's scheduler can leave its own timers pending; only the notice timer
      // this test adds has to disappear on unmount.
      const baseline = vi.getTimerCount()
      await act(async () => {
        noticeHandlers[0]?.({ level: 'info', message: 'Downloaded c.png', autoDismissMs: 7000 })
      })
      expect(vi.getTimerCount()).toBeGreaterThan(baseline)

      await act(async () => {
        root?.unmount()
      })
      root = null
      container?.remove()
      container = null
      expect(vi.getTimerCount()).toBeLessThanOrEqual(baseline)
    } finally {
      vi.useRealTimers()
    }
  })
})

describe('useChatController session selection', () => {
  it('drops a stale activation when a newer selection resolves first', async () => {
    await mount()
    expect(controller.state.activeSessionId).toBe('session-a')

    const older = deferred<SessionSnapshot>()
    const newer = deferred<SessionSnapshot>()
    api.activateSession.mockImplementation((id: string) =>
      id === 'session-b' ? older.promise : newer.promise,
    )

    let olderCall: Promise<void> | undefined
    let newerCall: Promise<void> | undefined
    await act(async () => {
      olderCall = controller.activateSession('session-b')
      newerCall = controller.activateSession('session-c')
    })

    await act(async () => {
      newer.resolve(snapshotOf({ ...sessionB, id: 'session-c', title: 'Session C' }))
    })
    await flush()
    await newerCall
    expect(controller.state.activeSessionId).toBe('session-c')

    await act(async () => {
      older.resolve(snapshotOf(sessionB))
    })
    await flush()
    await olderCall

    expect(controller.state.activeSessionId).toBe('session-c')
  })

  it('ignores a stale history refresh', async () => {
    await mount()

    const first = deferred<SessionSummary[]>()
    const second = deferred<SessionSummary[]>()
    api.listSessions
      .mockImplementationOnce(() => first.promise)
      .mockImplementationOnce(() => second.promise)

    await act(async () => {
      historyHandlers[0]?.()
      historyHandlers[0]?.()
    })

    await act(async () => {
      second.resolve([sessionB])
    })
    await flush()

    await act(async () => {
      first.resolve([sessionA])
    })
    await flush()

    expect(controller.state.sessions.map((session) => session.id)).toEqual(['session-b'])
  })

  it('keeps the active session when the refreshed list no longer contains it', async () => {
    await mount()
    api.listSessions.mockResolvedValue([sessionB])

    await act(async () => {
      historyHandlers[0]?.()
    })
    await flush()

    expect(controller.state.activeSessionId).toBe('session-a')
  })
})

describe('useChatController session mutations', () => {
  it('applies a successful rename without changing the active session', async () => {
    await mount()
    const renamed: SessionSummary = {
      ...sessionA,
      title: 'Renamed session',
      customTitle: true,
    }
    api.renameSession.mockResolvedValue(renamed)

    let succeeded = false
    await act(async () => {
      succeeded = await controller.renameSession('session-a', 'Renamed session')
    })

    expect(succeeded).toBe(true)
    expect(api.renameSession).toHaveBeenCalledWith('session-a', 'Renamed session')
    expect(controller.state.sessions[0]).toEqual(renamed)
    expect(controller.state.activeSessionId).toBe('session-a')
  })

  it('surfaces a rename failure and leaves the previous title in place', async () => {
    await mount()
    api.renameSession.mockRejectedValue(new Error('rename failed'))

    let succeeded = true
    await act(async () => {
      succeeded = await controller.renameSession('session-a', 'Renamed session')
    })

    expect(succeeded).toBe(false)
    expect(controller.state.sessions[0]?.title).toBe('Session A')
    expect(controller.state.notices.map((notice) => notice.message)).toEqual([
      'rename failed',
    ])
  })

  it('applies a deletion result and discards a pending activation', async () => {
    await mount()
    const pending = deferred<SessionSnapshot>()
    api.activateSession.mockReturnValue(pending.promise)

    let activation: Promise<void> | undefined
    await act(async () => {
      activation = controller.activateSession('session-b')
    })

    api.deleteSession.mockResolvedValue({
      sessions: [sessionB],
      activeSession: snapshotOf(sessionB),
      agentSessionDeleted: true,
    })

    let deleted = false
    await act(async () => {
      deleted = (await controller.deleteSession('session-a')) !== null
    })

    expect(deleted).toBe(true)
    expect(controller.state.sessions.map((session) => session.id)).toEqual(['session-b'])
    expect(controller.state.activeSessionId).toBe('session-b')

    await act(async () => {
      pending.resolve(snapshotOf(sessionB))
    })
    await flush()
    await activation

    expect(controller.state.activeSessionId).toBe('session-b')
    expect(controller.state.sessions.map((session) => session.id)).toEqual(['session-b'])
  })

  it('warns when the Hermes Agent copy was not removed', async () => {
    await mount()
    api.deleteSession.mockResolvedValue({
      sessions: [sessionB],
      activeSession: snapshotOf(sessionB),
      agentSessionDeleted: false,
    })

    await act(async () => {
      await controller.deleteSession('session-a')
    })

    expect(controller.state.sessions.map((session) => session.id)).toEqual(['session-b'])
    expect(controller.state.notices.map((notice) => notice.message)).toEqual([
      'Session deleted locally. Its Hermes Agent copy was not removed.',
    ])
  })

  it('does not warn when the Hermes Agent copy was deleted', async () => {
    await mount()
    api.deleteSession.mockResolvedValue({
      sessions: [sessionB],
      activeSession: snapshotOf(sessionB),
      agentSessionDeleted: true,
    })

    await act(async () => {
      await controller.deleteSession('session-a')
    })

    expect(controller.state.notices).toEqual([])
  })

  it('keeps the session list when a deletion fails', async () => {
    await mount()
    api.deleteSession.mockRejectedValue(new Error('delete failed'))

    let deleted = true
    await act(async () => {
      deleted = (await controller.deleteSession('session-a')) !== null
    })

    expect(deleted).toBe(false)
    expect(controller.state.sessions.map((session) => session.id)).toEqual([
      'session-a',
      'session-b',
    ])
    expect(controller.state.activeSessionId).toBe('session-a')
    expect(controller.state.notices.map((notice) => notice.message)).toEqual([
      'delete failed',
    ])
  })
})

describe('useChatController model picker', () => {
  it('forgets an in-flight catalog request when its session is deleted', async () => {
    // The prefetch for session-a never resolves, so its request is still tracked.
    api.modelsCatalog.mockImplementationOnce(() => new Promise<ModelCatalog>(() => undefined))
    await mount()
    expect(api.modelsCatalog.mock.calls.filter(([id]) => id === 'session-a')).toHaveLength(1)

    api.deleteSession.mockResolvedValue({
      sessions: [sessionB],
      activeSession: snapshotOf(sessionB),
      agentSessionDeleted: true,
    })
    await act(async () => {
      await controller.deleteSession('session-a')
    })
    await flush()

    // The id comes back as a fresh session. It must start its own catalog read instead
    // of joining the request the deleted session left behind.
    api.createSession.mockResolvedValue(sessionA)
    await act(async () => {
      await controller.createSession()
    })
    await flush()

    expect(api.modelsCatalog.mock.calls.filter(([id]) => id === 'session-a')).toHaveLength(2)
    expect(controller.state.modelCatalogs['session-a']).toEqual(catalogA)
  })

  it('starts the catalog read as soon as the active session resolves', async () => {
    const bootstrap = deferred<SessionSnapshot>()
    api.getActiveSession.mockReturnValue(bootstrap.promise)
    api.getNotices.mockReturnValue(new Promise<AppNotice[]>(() => undefined))
    await mount()

    expect(api.modelsCatalog).not.toHaveBeenCalled()

    await act(async () => {
      bootstrap.resolve(snapshotOf(sessionA))
    })
    await flush()

    expect(api.modelsCatalog).toHaveBeenCalledWith('session-a')
  })

  it('applies a confirmed switch even when the picker closes mid-flight', async () => {
    await mount()
    await act(async () => {
      await controller.openModelPicker('session-a')
    })
    const switchReply = deferred<string>()
    api.selectModel.mockReturnValue(switchReply.promise)
    api.modelsCatalog.mockResolvedValue(catalogB)

    let switching: Promise<void> = Promise.resolve()
    await act(async () => {
      switching = controller.selectModel('session-a', 'claude-sonnet', 'anthropic')
      await Promise.resolve()
    })
    await act(async () => {
      controller.closeModelPicker()
    })
    await act(async () => {
      switchReply.resolve('')
      await switching
    })
    await flush()

    expect(controller.state.modelCatalogs['session-a']?.currentModel).toBe('claude-sonnet')
    expect(controller.state.modelPicker.sessionId).toBeNull()
  })

  it('loads the active catalog and keeps catalogs isolated per session', async () => {
    await mount()
    expect(api.modelsCatalog).toHaveBeenCalledWith('session-a')
    expect(controller.state.modelCatalogs['session-a']).toEqual(catalogA)

    api.modelsCatalog.mockResolvedValue(catalogB)
    api.activateSession.mockResolvedValue(snapshotOf(sessionB))
    await act(async () => {
      await controller.activateSession('session-b')
    })
    await flush()

    expect(controller.state.modelCatalogs['session-b']).toEqual(catalogB)
    expect(controller.state.modelCatalogs['session-a']).toEqual(catalogA)
  })

  it('hides the control when the gateway does not advertise a catalog', async () => {
    api.modelsCatalog.mockRejectedValue(
      Object.assign(new Error('old server'), { code: 'not-found' }),
    )
    await mount()

    expect(controller.state.modelCatalogUnsupported['session-a']).toBe(true)
    expect(controller.state.modelCatalogs['session-a']).toBeUndefined()
  })

  it('fetches when the picker opens and applies a successful selection', async () => {
    await mount()
    await act(async () => {
      await controller.openModelPicker('session-a')
    })
    expect(controller.state.modelPicker.sessionId).toBe('session-a')
    expect(controller.state.modelPicker.loading).toBe(false)
    expect(controller.state.modelPicker.error).toBeNull()

    const switched: ModelCatalog = {
      ...catalogA,
      currentModel: 'claude-sonnet',
      currentProvider: 'anthropic',
    }
    api.modelsCatalog.mockResolvedValue(switched)
    api.selectModel.mockResolvedValue('Model switched to claude-sonnet.')
    await act(async () => {
      await controller.selectModel('session-a', 'claude-sonnet', 'anthropic')
    })

    expect(api.selectModel).toHaveBeenCalledWith(
      'session-a',
      'claude-sonnet',
      'anthropic',
    )
    expect(controller.state.modelPicker.sessionId).toBeNull()
    expect(controller.state.modelCatalogs['session-a'].currentModel).toBe(
      'claude-sonnet',
    )
    expect(controller.state.transcripts['session-a']).toEqual([])
  })

  it('keeps the previous model and shows the reply when the gateway rejects a switch', async () => {
    await mount()
    await act(async () => {
      await controller.openModelPicker('session-a')
    })

    api.selectModel.mockResolvedValue('Unknown model.')
    await act(async () => {
      await controller.selectModel('session-a', 'unknown', 'openai')
    })

    expect(controller.state.modelPicker.sessionId).toBe('session-a')
    expect(controller.state.modelPicker.error).toBe('Unknown model.')
    expect(controller.state.modelCatalogs['session-a'].currentModel).toBe('gpt-5.1')
    expect(controller.state.transcripts['session-a']).toEqual([])
  })

  it('keeps the previous model when the catalog still reports the old model', async () => {
    await mount()
    await act(async () => {
      await controller.openModelPicker('session-a')
    })

    api.selectModel.mockResolvedValue('')
    api.modelsCatalog.mockResolvedValue(catalogA)
    await act(async () => {
      await controller.selectModel('session-a', 'claude-sonnet', 'anthropic')
    })

    expect(controller.state.modelPicker.sessionId).toBe('session-a')
    expect(controller.state.modelPicker.error).toBe(
      'The gateway did not switch models.',
    )
    expect(controller.state.modelCatalogs['session-a']).toEqual(catalogA)
  })

  it('shows a failed selection without changing another session catalog', async () => {
    await mount()
    api.modelsCatalog.mockResolvedValue(catalogB)
    api.activateSession.mockResolvedValue(snapshotOf(sessionB))
    await act(async () => {
      await controller.activateSession('session-b')
    })
    await flush()

    await act(async () => {
      await controller.openModelPicker('session-b')
    })
    api.selectModel.mockRejectedValue(new Error('switch failed'))
    await act(async () => {
      await controller.selectModel('session-b', 'claude-opus', 'anthropic')
    })

    expect(controller.state.modelPicker.error).toBe('switch failed')
    expect(controller.state.modelCatalogs['session-a']).toEqual(catalogA)
    expect(controller.state.modelCatalogs['session-b']).toEqual(catalogB)
  })

  it('closes the picker without changing state', async () => {
    await mount()
    await act(async () => {
      await controller.openModelPicker('session-a')
    })
    await act(async () => {
      controller.closeModelPicker()
    })

    expect(controller.state.modelPicker.sessionId).toBeNull()
    expect(controller.state.modelCatalogs['session-a']).toEqual(catalogA)
  })

  it('submits a chosen mode and records the mode the catalog reports', async () => {
    const withModes: ModelCatalog = {
      ...catalogA,
      providers: [
        {
          slug: 'openai',
          name: 'OpenAI',
          models: ['gpt-5.1'],
          modes: { 'gpt-5.1': ['instant', 'thinking'] },
          totalModels: 1,
          isCurrent: true,
        },
      ],
      currentMode: 'thinking',
    }
    await mount()
    await act(async () => {
      await controller.openModelPicker('session-a')
    })
    api.selectModel.mockResolvedValue('Model switched to gpt-5.1.')
    api.modelsCatalog.mockResolvedValue(withModes)
    await act(async () => {
      await controller.selectModel('session-a', 'gpt-5.1', 'openai', 'thinking')
    })

    expect(api.selectModel).toHaveBeenCalledWith(
      'session-a',
      'gpt-5.1',
      'openai',
      'thinking',
    )
    expect(controller.state.modelPicker.sessionId).toBeNull()
    expect(controller.state.modelCatalogs['session-a'].currentMode).toBe('thinking')
  })

  it('keeps the picker open when the catalog reports a different mode', async () => {
    await mount()
    await act(async () => {
      await controller.openModelPicker('session-a')
    })
    api.selectModel.mockResolvedValue('')
    api.modelsCatalog.mockResolvedValue({ ...catalogA, currentMode: 'instant' })
    await act(async () => {
      await controller.selectModel('session-a', 'gpt-5.1', 'openai', 'thinking')
    })

    expect(controller.state.modelPicker.sessionId).toBe('session-a')
    expect(controller.state.modelPicker.error).toBe('The gateway did not switch models.')
    expect(controller.state.modelCatalogs['session-a']).toEqual(catalogA)
  })
})
