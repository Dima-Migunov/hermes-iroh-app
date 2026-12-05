import { useCallback, useEffect, useReducer, useRef } from 'react'
import type {
  ClientConfig,
  DownloadState,
  SessionDeletionResult,
} from '@shared/protocol'
import { bridge } from './bridge'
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
  const pickerSeq = useRef(0)

  const nextModelFetch = (sessionId: string): number => {
    const sequence = (modelFetchSeq.current.get(sessionId) ?? 0) + 1
    modelFetchSeq.current.set(sessionId, sequence)
    return sequence
  }

  const refreshModelCatalog = useCallback(async (sessionId: string): Promise<void> => {
    const sequence = nextModelFetch(sessionId)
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
  }, [])

  useEffect(() => {
    const api = bridge

    let cancelled = false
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
      const wasConnected = stateRef.current.connection.state === 'connected'
      dispatch({ type: 'connection/set', status })
      if (status.state === 'connected' && !wasConnected) {
        const sessionId = stateRef.current.activeSessionId
        if (sessionId) void refreshModelCatalog(sessionId)
      }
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
      // Start the model catalog as soon as the active session is known, in
      // parallel with the rest of startup, so the composer can name the model.
      void activeSession
        .then((snapshot) => {
          if (!cancelled) void refreshModelCatalog(snapshot.session.id)
        })
        .catch(() => undefined)

      const [identity, config, connection, sessions, snapshot, notices, downloads] =
        await Promise.allSettled([
          api.getIdentity(),
          api.getConfig(),
          api.getConnectionStatus(),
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

      if (snapshot.status === 'rejected') return

      if (downloads.status === 'fulfilled') {
        dispatch({ type: 'downloads/set', downloads: downloads.value })
      }
      dispatch({
        type: 'bootstrap',
        identityNodeId: identity.status === 'fulfilled' ? identity.value.nodeId : null,
        config: config.status === 'fulfilled' ? config.value : null,
        connection:
          connection.status === 'fulfilled'
            ? connection.value
            : initialChatState.connection,
        sessions: sessions.status === 'fulfilled' ? sessions.value : [],
        snapshot: snapshot.value,
        notices: notices.status === 'fulfilled' ? notices.value : [],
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

  const trackPromptSend = useCallback((sessionId: string, text: string): void => {
    dispatch({ type: 'preview/sent', sessionId, text })
  }, [])

  const openModelPicker = useCallback(async (sessionId: string): Promise<void> => {
    const sequence = ++pickerSeq.current
    dispatch({ type: 'model/picker-open', sessionId })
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
      const sequence = pickerSeq.current
      dispatch({ type: 'model/selecting', selecting: true })
      try {
        const reply = await bridge.selectModel(sessionId, model, provider)
        if (sequence !== pickerSeq.current) return
        const catalog = await bridge.modelsCatalog(sessionId)
        if (sequence !== pickerSeq.current) return
        const providerMatches =
          provider.length === 0 ||
          catalog.currentProvider.length === 0 ||
          catalog.currentProvider === provider
        if (catalog.currentModel !== model || !providerMatches) {
          dispatch({
            type: 'model/picker-error',
            sessionId,
            message: reply.trim() || 'The gateway did not switch models.',
          })
          return
        }
        dispatch({ type: 'model/selected', sessionId, catalog })
      } catch (error) {
        if (sequence !== pickerSeq.current) return
        dispatch({
          type: 'model/picker-error',
          sessionId,
          message: messageOf(error),
        })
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
      dispatch({ type: 'session/created', session })
      void refreshModelCatalog(session.id)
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
      dispatch({ type: 'session/activated', snapshot })
      void refreshModelCatalog(id)
    } catch (error) {
      dispatch({ type: 'notice/add', notice: { level: 'warning', message: messageOf(error) } })
    }
  }, [])

  const renameSession = useCallback(async (id: string, title: string): Promise<boolean> => {
    const api = bridge
    listSeq.current += 1
    try {
      const session = await api.renameSession(id, title)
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
        dispatch({ type: 'session/deleted', result })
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
    (fileId: string) => applyDownloadState(bridge.deleteDownload(fileId)),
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
