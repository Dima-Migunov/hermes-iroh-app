import { useCallback, useEffect, useReducer, useRef } from 'react'
import type { ClientConfig, DownloadState, SessionDeletionResult } from '@shared/protocol'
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

    const unsubscribeStatus = api.onConnectionStatus((status) =>
      dispatch({ type: 'connection/set', status }),
    )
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
      const [identity, config, connection, sessions, snapshot, notices, downloads] =
        await Promise.allSettled([
          api.getIdentity(),
          api.getConfig(),
          api.getConnectionStatus(),
          api.listSessions(),
          api.getActiveSession(),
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
  }, [])

  const trackPromptSend = useCallback((sessionId: string, text: string): void => {
    dispatch({ type: 'preview/sent', sessionId, text })
  }, [])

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

  const saveAndConnect = useCallback(async (config: ClientConfig): Promise<ClientConfig> => {
    const api = bridge
    const saved = await api.saveConfig(config)
    dispatch({ type: 'config/saved', config: saved })
    const status = await api.connect()
    dispatch({ type: 'connection/set', status })
    return saved
  }, [])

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
    startDownload,
    pauseDownload,
    resumeDownload,
    cancelDownload,
    deleteDownload,
    openDownload,
    saveDownloadAs,
  }
}
