import { useCallback, useEffect, useRef } from 'react'
import type { Dispatch } from 'react'
import type { SessionDeletionResult } from 'hermes-app-common'
import type { ClientConfig } from '@shared/protocol'
import { bridge } from '../bridge'
import { messageOf } from 'hermes-app-common'
import { clearAttachmentPreviewCache } from '../previewCache'
import type { ChatAction, ChatState } from '../state/chatReducer'
import { initialChatState } from '../state/chatReducer'
import type { SessionBookkeeping } from '../state/sessionBookkeeping'

type StateRef = { readonly current: ChatState }
type ChatDispatch = Dispatch<ChatAction>

export interface SessionLifecycle {
  createSession(): Promise<void>
  activateSession(id: string): Promise<void>
  renameSession(id: string, title: string): Promise<boolean>
  deleteSession(id: string): Promise<SessionDeletionResult | null>
  saveAndConnect(config: ClientConfig): Promise<ClientConfig>
}

/**
 * Startup, session switching, and the session commands. Owns the sequencing refs that keep
 * a slow request from overriding a newer user action.
 */
export function useSessionLifecycle(
  dispatch: ChatDispatch,
  stateRef: StateRef,
  prefetchCatalog: (sessionId: string) => Promise<void>,
  bookkeeping: SessionBookkeeping,
): SessionLifecycle {
  const selectionSeq = useRef(0)
  const listSeq = useRef(0)
  const bootstrapSeq = useRef(0)
  const bootstrapSettled = useRef(false)

  useEffect(() => {
    const api = bridge

    let cancelled = false
    const bootstrapGeneration = ++bootstrapSeq.current
    // Startup has merged its session list; the delete guard has done its job.
    const settleBootstrap = (): void => {
      bootstrapSettled.current = true
      bookkeeping.finishBootstrap()
    }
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
    const unsubscribeDownloads = api.onDownloadState((download) =>
      dispatch({ type: 'download/state', download }),
    )

    void (async () => {
      // Started before the other reads so the catalog can load without waiting for them.
      const activeSession = api.getActiveSession()
      const connectionStatus = api.getConnectionStatus()
      void Promise.all([activeSession, connectionStatus])
        .then(([snapshot, status]) => {
          if (!cancelled && status.state === 'connected') {
            void prefetchCatalog(snapshot.session.id)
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
      if (cancelled) {
        settleBootstrap()
        return
      }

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
        (session) => !bookkeeping.wasDeletedDuringBootstrap(session.id),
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
        settleBootstrap()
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
        settleBootstrap()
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
      settleBootstrap()
    })()

    return () => {
      cancelled = true
      unsubscribeStatus()
      unsubscribeHistory()
      unsubscribeNotice()
      unsubscribeDownloads()
    }
  }, [bookkeeping, dispatch, prefetchCatalog, stateRef])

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
  }, [dispatch])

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
  }, [bookkeeping, dispatch, prefetchCatalog, stateRef])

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
  }, [dispatch])

  const deleteSession = useCallback(
    async (id: string): Promise<SessionDeletionResult | null> => {
      const api = bridge
      selectionSeq.current += 1
      listSeq.current += 1
      try {
        const result = await api.deleteSession(id)
        bootstrapSeq.current += 1
        bookkeeping.forget(id)
        if (!bootstrapSettled.current) bookkeeping.markDeletedDuringBootstrap(id)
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
    [dispatch],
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
    [dispatch],
  )

  return { createSession, activateSession, renameSession, deleteSession, saveAndConnect }
}
