import { useCallback, useEffect, useRef, type Dispatch } from 'react'
import type { ConnectionState } from 'hermes-app-common'
import { bridge } from '../bridge'
import { messageOf } from 'hermes-app-common'
import type { ChatAction, ChatState } from '../state/chatReducer'
import type { SessionBookkeeping } from '../state/sessionBookkeeping'

type StateRef = { readonly current: ChatState }
type ChatDispatch = Dispatch<ChatAction>

export interface ModelCatalog {
  /** Prefetch the catalog once startup knows the active session is connected. */
  prefetchCatalog(sessionId: string): Promise<void>
  openModelPicker(sessionId: string): Promise<void>
  closeModelPicker(): void
  selectModel(sessionId: string, model: string, provider: string, mode?: string): Promise<void>
}

/**
 * Model-catalog fetching and the picker. A fetch opens two gateway streams, so concurrent
 * callers join the request already in flight.
 */
export function useModelCatalog(
  dispatch: ChatDispatch,
  stateRef: StateRef,
  activeSessionId: string | null,
  connection: ConnectionState,
  bookkeeping: SessionBookkeeping,
): ModelCatalog {
  const pickerSeq = useRef(0)
  const modelSwitchSeq = useRef(0)

  const refreshModelCatalog = useCallback(async (sessionId: string): Promise<void> => {
    // Only called after the connection is live; a request before that can wedge the Android
    // IPC path.
    if (stateRef.current.modelCatalogs[sessionId]) return
    const pending = bookkeeping.requestFor(sessionId)
    if (pending) return pending
    const sequence = bookkeeping.nextFetch(sessionId)
    const request = (async () => {
      try {
        const catalog = await bridge.modelsCatalog(sessionId)
        if (sequence !== bookkeeping.fetchSequence(sessionId)) return
        dispatch({ type: 'model/catalog-loaded', sessionId, catalog })
      } catch (error) {
        if (sequence !== bookkeeping.fetchSequence(sessionId)) return
        if (
          error instanceof Error &&
          (error as Error & { code?: string }).code === 'not-found'
        ) {
          dispatch({ type: 'model/catalog-unsupported', sessionId })
        }
      }
    })()
    bookkeeping.trackRequest(sessionId, request)
    try {
      await request
    } finally {
      bookkeeping.releaseRequest(sessionId, request)
    }
  }, [bookkeeping, dispatch, stateRef])

  useEffect(() => {
    if (connection !== 'connected' || !activeSessionId) return
    void refreshModelCatalog(activeSessionId)
  }, [activeSessionId, connection, refreshModelCatalog])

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
  }, [bookkeeping, dispatch, stateRef])

  const closeModelPicker = useCallback((): void => {
    pickerSeq.current += 1
    dispatch({ type: 'model/picker-close' })
  }, [dispatch])

  const selectModel = useCallback(
    async (sessionId: string, model: string, provider: string, mode?: string): Promise<void> => {
      const picker = stateRef.current.modelPicker
      if (picker.sessionId !== sessionId || picker.selecting) return
      // A picker close must not cancel a confirmed switch. Only a newer switch
      // for the same gesture supersedes this one.
      const sequence = ++modelSwitchSeq.current
      dispatch({ type: 'model/selecting', selecting: true })
      try {
        const reply =
          mode === undefined
            ? await bridge.selectModel(sessionId, model, provider)
            : await bridge.selectModel(sessionId, model, provider, mode)
        if (sequence !== modelSwitchSeq.current) return
        const catalog = await bridge.modelsCatalog(sessionId)
        if (sequence !== modelSwitchSeq.current) return
        const providerMatches =
          provider.length === 0 ||
          catalog.currentProvider.length === 0 ||
          catalog.currentProvider === provider
        const modeMatches =
          mode === undefined ||
          catalog.currentMode === undefined ||
          catalog.currentMode === mode
        if (catalog.currentModel !== model || !providerMatches || !modeMatches) {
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
    [dispatch, stateRef],
  )

  return { prefetchCatalog: refreshModelCatalog, openModelPicker, closeModelPicker, selectModel }
}
