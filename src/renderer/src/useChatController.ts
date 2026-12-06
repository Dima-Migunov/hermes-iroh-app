import { useCallback, useEffect, useReducer, useRef } from 'react'
import type {
  ClientConfig,
  DownloadState,
  SessionDeletionResult,
} from '@shared/protocol'
import { bridge } from './bridge'
import { clearAttachmentPreviewCache, clearDownloadPreviewCache } from './components/MessageItem'
import { chatReducer, initialChatState, type ChatState } from './state/chatReducer'

function messageOf(error: unknown): string {
  if (error instanceof Error) return error.message
  return typeof error === 'string' ? error : 'An unexpected error occurred.'
}

export interface ChatController {
  state: ChatState
  createSession(): Promise<void>
  activateSession(id: string): Promise<void>
  renameSession(id: string, title: string): Promise<boolean>
  deleteSession(id: string): Promise<SessionDeletionResult | null>
  saveAndConnect(config: ClientConfig): Promise<ClientConfig>
  copyText(text: string): Promise<void>
  dismissNotice(id: string): void
  trackPromptSend(sessionId: string, text: string): void
  openModelPicker(sessionId: string): Promise<void>
  closeModelPicker(): void
  selectModel(sessionId: string, model: string, provider: string): Promise<void>
  startDownload(fileId: string): Promise<void>
  pauseDownload(fileId: string): Promise<void>
  resumeDownload(fileId: string): Promise<void>
  cancelDownload(fileId: string): Promise<void>
  deleteDownload(fileId: string): Promise<void>
  openDownload(fileId: string): Promise<void>
  saveDownloadAs(fileId: string): Promise<void>
}

export function useChatController(): ChatController {
  const [state, dispatch] = useReducer(chatReducer, initialChatState)
  const stateRef = useRef(state)
  stateRef.current = state

  const selectionSeq = useRef(0)
  const listSeq = useRef(0)
  const noticeTimers = useRef(new Map<string, ReturnType<typeof setTimeout>>())
  const modelFetchSeq = useRef(new Map<string, number>())
  const modelCatalogRequests = useRef(new Map<string, Promise<void>>())
  const pickerSeq = useRef(0)
  const modelSwitchSeq = useRef(0)
  const bootstrapSeq = useRef(0)
  const deletedDuringBootstrap = useRef(new Set<string>())

  const nextModelFetch = (sessionId: string): number => {
    const sequence = (modelFetchSeq.current.get(sessionId) ?? 0) + 1
    modelFetchSeq.current.set(sessionId, sequence)
    return sequence
  }

  const refreshModelCatalog = useCallback(async (sessionId: string): Promise<void> => {
    // Only called after the connection is live; a request before that can wedge the Android
    // IPC path. Each fetch opens two gateway streams, so join one already in flight.
    if (stateRef.current.modelCatalogs[sessionId]) return
    const pending = modelCatalogRequests.current.get(sessionId)
    if (pending) return pending
    const sequence = nextModelFetch(sessionId)
    const request = (async () => {
      try {
        const catalog = await bridge.modelsCatalog(sessionId)
        if (sequence !== modelFetchSeq.current.get(sessionId)) return
        dispatch({ type: 'model/catalog-loaded', sessionId, catalog })
      } catch (error) {
        if (sequence !== modelFetchSeq.current.get(sessionId)) return
        if (
          error instanceof Error &&
          (error as Error & { code?: string }).code === 'not-found'
        ) {
          dispatch({ type: 'model/catalog-unsupported', sessionId })
        }
      }
    })()
    modelCatalogRequests.current.set(sessionId, request)
    try {
      await request
    } finally {
      if (modelCatalogRequests.current.get(sessionId) === request) {
        modelCatalogRequests.current.delete(sessionId)
      }
    }
  }, [])

  useEffect(() => {
    const api = bridge

    let cancelled = false
    const bootstrapGeneration = ++bootstrapSeq.current
    const refreshSessions = (): void => {
      const sequence = ++listSeq.current
      void api
        .listSessions()
        .then((sessions) => {
          if (cancelled || sequence !== listSeq.current) return
          dispatch({ type: 'sessions/set', sessions })
        })
        .catch(() => undefined)
    }

    const unsubscribeStatus = api.onConnectionStatus((status) => {
      bootstrapSeq.current += 1
      dispatch({ type: 'connection/set', status })
    })
    const unsubscribeHistory = api.onHistoryChanged(refreshSessions)
    const unsubscribeNotice = api.onNotice((notice) =>
      dispatch({ type: 'notice/add', notice }),
    )
    const unsubscribePrompt = api.onPromptEvent((event) =>
      dispatch({ type: 'preview/prompt-event', event }),
    )
    const unsubscribeDownloads = api.onDownloadState((download) =>
      dispatch({ type: 'download/state', download }),
    )

    void (async () => {
      const activeSession = api.getActiveSession()
      const connectionStatus = api.getConnectionStatus()
      void Promise.all([activeSession, connectionStatus])
        .then(([snapshot, status]) => {
          if (!cancelled && status.state === 'connected') {
            void refreshModelCatalog(snapshot.session.id)
          }
        })
        .catch(() => undefined)
      const [identity, config, connection, sessions, snapshot, notices, downloads] =
        await Promise.allSettled([
          api.getIdentity(),
          api.getConfig(),
          connectionStatus,
          api.listSessions(),
          activeSession,
          api.getNotices(),
          api.listDownloads(),
        ])
      if (cancelled) return

      const failures = [identity, config, connection, sessions, snapshot, notices]
        .filter((result) => result.status === 'rejected')
        .map((result) => messageOf((result as PromiseRejectedResult).reason))

      for (const message of failures) {
        dispatch({ type: 'notice/add', notice: { level: 'warning', message } })
      }

      if (downloads.status === 'fulfilled') {
        dispatch({ type: 'downloads/set', downloads: downloads.value })
      }
      const fetchedConnection =
        connection.status === 'fulfilled' ? connection.value : initialChatState.connection
      const fetchedSessions = (sessions.status === 'fulfilled' ? sessions.value : []).filter(
        (session) => !deletedDuringBootstrap.current.has(session.id),
      )
      const fetchedNotices = notices.status === 'fulfilled' ? notices.value : []
      const identityNodeId =
        identity.status === 'fulfilled' ? identity.value.nodeId : null
      const fetchedConfig = config.status === 'fulfilled' ? config.value : null
      if (snapshot.status === 'rejected') {
        // Read-only startup (for example an unreadable index) has no active session,
        // but its recovery notice must still reach the UI.
        dispatch({
          type: 'bootstrap/deferred',
          identityNodeId,
          config: fetchedConfig,
          sessions: fetchedSessions,
          notices: fetchedNotices,
        })
        return
      }
      const current = stateRef.current
      const superseded = bootstrapGeneration !== bootstrapSeq.current
      if (superseded && current.activeSessionId !== null) {
        // A session was selected while startup was loading; keep it and merge only
        // the startup metadata that does not override newer UI state.
        dispatch({
          type: 'bootstrap/deferred',
          identityNodeId,
          config: fetchedConfig,
          sessions: fetchedSessions,
          notices: fetchedNotices,
        })
        return
      }
      const confirmedConnection = superseded ? current.connection : fetchedConnection
      dispatch({
        type: 'bootstrap',
        identityNodeId,
        config: fetchedConfig,
        connection: confirmedConnection,
        sessions: fetchedSessions,
        snapshot: snapshot.value,
        notices: fetchedNotices,
      })
    })()

    return () => {
      cancelled = true
      unsubscribeStatus()
      unsubscribeHistory()
      unsubscribeNotice()
      unsubscribePrompt()
      unsubscribeDownloads()
    }
  }, [refreshModelCatalog])

  useEffect(() => {
    if (state.connection.state !== 'connected') return
    const sessionId = state.activeSessionId
    if (!sessionId) return
    void refreshModelCatalog(sessionId)
  }, [refreshModelCatalog, state.activeSessionId, state.connection.state])

  const trackPromptSend = useCallback((sessionId: string, text: string): void => {
    dispatch({ type: 'preview/sent', sessionId, text })
  }, [])

  const openModelPicker = useCallback(async (sessionId: string): Promise<void> => {
    const sequence = ++pickerSeq.current
    dispatch({ type: 'model/picker-open', sessionId })
    if (stateRef.current.connection.state !== 'connected') {
      dispatch({
        type: 'model/picker-error',
        sessionId,
        message: 'Connect to the server to choose a model.',
      })
      return
    }
    try {
      const catalog = await bridge.modelsCatalog(sessionId)
      if (sequence !== pickerSeq.current) return
      dispatch({ type: 'model/picker-loaded', sessionId, catalog })
    } catch (error) {
      if (sequence !== pickerSeq.current) return
      if (
        error instanceof Error &&
        (error as Error & { code?: string }).code === 'not-found'
      ) {
        dispatch({ type: 'model/catalog-unsupported', sessionId })
        return
      }
      dispatch({
        type: 'model/picker-error',
        sessionId,
        message: messageOf(error),
      })
    }
  }, [])

  const closeModelPicker = useCallback((): void => {
    pickerSeq.current += 1
    dispatch({ type: 'model/picker-close' })
  }, [])

  const selectModel = useCallback(
    async (sessionId: string, model: string, provider: string): Promise<void> => {
      const picker = stateRef.current.modelPicker
      if (picker.sessionId !== sessionId || picker.selecting) return
      // A picker close must not cancel a confirmed switch. Only a newer switch
      // for the same gesture supersedes this one.
      const sequence = ++modelSwitchSeq.current
      dispatch({ type: 'model/selecting', selecting: true })
      try {
        const reply = await bridge.selectModel(sessionId, model, provider)
        if (sequence !== modelSwitchSeq.current) return
        const catalog = await bridge.modelsCatalog(sessionId)
        if (sequence !== modelSwitchSeq.current) return
        const providerMatches =
          provider.length === 0 ||
          catalog.currentProvider.length === 0 ||
          catalog.currentProvider === provider
        if (catalog.currentModel !== model || !providerMatches) {
          const message = reply.trim() || 'The gateway did not switch models.'
          dispatch({ type: 'model/picker-error', sessionId, message })
          dispatch({ type: 'notice/add', notice: { level: 'warning', message } })
          return
        }
        dispatch({ type: 'model/selected', sessionId, catalog })
      } catch (error) {
        if (sequence !== modelSwitchSeq.current) return
        const message = messageOf(error)
        dispatch({
          type: 'model/picker-error',
          sessionId,
          message,
        })
        dispatch({ type: 'notice/add', notice: { level: 'warning', message } })
      }
    },
    [],
  )

  useEffect(() => {
    const timers = noticeTimers.current
    const live = new Set(state.notices.map((notice) => notice.id))
    for (const [id, timer] of timers) {
      if (live.has(id)) continue
      clearTimeout(timer)
      timers.delete(id)
    }
    for (const notice of state.notices) {
      if (notice.autoDismissMs === undefined || timers.has(notice.id)) continue
      timers.set(
        notice.id,
        setTimeout(() => {
          timers.delete(notice.id)
          dispatch({ type: 'notice/dismiss', id: notice.id })
        }, notice.autoDismissMs),
      )
    }
  }, [state.notices])

  useEffect(() => {
    const timers = noticeTimers.current
    return () => {
      for (const timer of timers.values()) clearTimeout(timer)
      timers.clear()
    }
  }, [])

  const createSession = useCallback(async (): Promise<void> => {
    const api = bridge
    const sequence = ++selectionSeq.current
    try {
      const session = await api.createSession()
      if (sequence !== selectionSeq.current) return
      bootstrapSeq.current += 1
      dispatch({ type: 'session/created', session })
    } catch (error) {
      dispatch({ type: 'notice/add', notice: { level: 'warning', message: messageOf(error) } })
    }
  }, [])

  const activateSession = useCallback(async (id: string): Promise<void> => {
    const api = bridge
    if (stateRef.current.activeSessionId === id) return
    const sequence = ++selectionSeq.current
    try {
      const snapshot = await api.activateSession(id)
      if (sequence !== selectionSeq.current) return
      bootstrapSeq.current += 1
      dispatch({ type: 'session/activated', snapshot })
    } catch (error) {
      dispatch({ type: 'notice/add', notice: { level: 'warning', message: messageOf(error) } })
    }
  }, [])

  const renameSession = useCallback(async (id: string, title: string): Promise<boolean> => {
    const api = bridge
    listSeq.current += 1
    try {
      const session = await api.renameSession(id, title)
      bootstrapSeq.current += 1
      dispatch({ type: 'session/renamed', session })
      return true
    } catch (error) {
      dispatch({ type: 'notice/add', notice: { level: 'warning', message: messageOf(error) } })
      return false
    }
  }, [])

  const deleteSession = useCallback(
    async (id: string): Promise<SessionDeletionResult | null> => {
      const api = bridge
      selectionSeq.current += 1
      listSeq.current += 1
      try {
        const result = await api.deleteSession(id)
        bootstrapSeq.current += 1
        deletedDuringBootstrap.current.add(id)
        clearAttachmentPreviewCache(id)
        dispatch({ type: 'session/deleted', result })
        if (!result.agentSessionDeleted) {
          dispatch({
            type: 'notice/add',
            notice: {
              level: 'warning',
              message: 'Session deleted locally. Its Hermes Agent copy was not removed.',
            },
          })
        }
        return result
      } catch (error) {
        dispatch({ type: 'notice/add', notice: { level: 'warning', message: messageOf(error) } })
        return null
      }
    },
    [],
  )

  const saveAndConnect = useCallback(
    async (config: ClientConfig): Promise<ClientConfig> => {
      const api = bridge
      const saved = await api.saveConfig(config)
      bootstrapSeq.current += 1
      dispatch({ type: 'config/saved', config: saved })
      const status = await api.connect()
      dispatch({ type: 'connection/set', status })
      return saved
    },
    [],
  )

  const copyText = useCallback(async (text: string): Promise<void> => {
    const api = bridge
    try {
      await api.copyText(text)
    } catch (error) {
      dispatch({ type: 'notice/add', notice: { level: 'warning', message: messageOf(error) } })
    }
  }, [])

  const dismissNotice = useCallback(
    (id: string) => dispatch({ type: 'notice/dismiss', id }),
    [],
  )

  const applyDownloadState = useCallback(async (work: Promise<DownloadState>): Promise<void> => {
    try {
      const download = await work
      dispatch({ type: 'download/state', download })
    } catch (error) {
      dispatch({ type: 'notice/add', notice: { level: 'warning', message: messageOf(error) } })
    }
  }, [])

  const startDownload = useCallback(
    (fileId: string) => applyDownloadState(bridge.startDownload(fileId)),
    [applyDownloadState],
  )
  const pauseDownload = useCallback(
    (fileId: string) => applyDownloadState(bridge.pauseDownload(fileId)),
    [applyDownloadState],
  )
  const resumeDownload = useCallback(
    (fileId: string) => applyDownloadState(bridge.resumeDownload(fileId)),
    [applyDownloadState],
  )
  const cancelDownload = useCallback(
    (fileId: string) => applyDownloadState(bridge.cancelDownload(fileId)),
    [applyDownloadState],
  )
  const deleteDownload = useCallback(
    (fileId: string) => {
      clearDownloadPreviewCache(fileId)
      return applyDownloadState(bridge.deleteDownload(fileId))
    },
    [applyDownloadState],
  )
  const openDownload = useCallback(async (fileId: string): Promise<void> => {
    try {
      await bridge.openDownload(fileId)
    } catch (error) {
      dispatch({ type: 'notice/add', notice: { level: 'warning', message: messageOf(error) } })
    }
  }, [])
  const saveDownloadAs = useCallback(async (fileId: string): Promise<void> => {
    try {
      await bridge.saveDownloadAs(fileId)
    } catch (error) {
      dispatch({ type: 'notice/add', notice: { level: 'warning', message: messageOf(error) } })
    }
  }, [])

  return {
    state,
    createSession,
    activateSession,
    renameSession,
    deleteSession,
    saveAndConnect,
    copyText,
    dismissNotice,
    trackPromptSend,
    openModelPicker,
    closeModelPicker,
    selectModel,
    startDownload,
    pauseDownload,
    resumeDownload,
    cancelDownload,
    deleteDownload,
    openDownload,
    saveDownloadAs,
  }
}
