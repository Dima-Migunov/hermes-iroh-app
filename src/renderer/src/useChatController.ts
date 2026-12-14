import { useReducer, useRef } from 'react'
import type { SessionDeletionResult } from 'hermes-app-common'
import type { ClientConfig } from '@shared/protocol'
import { chatReducer, initialChatState, type ChatState } from './state/chatReducer'
import { SessionBookkeeping } from './state/sessionBookkeeping'
import { useDownloads, type Downloads } from './hooks/useDownloads'
import { useModelCatalog, type ModelCatalog } from './hooks/useModelCatalog'
import { useNotices, type Notices } from './hooks/useNotices'
import { useSessionLifecycle, type SessionLifecycle } from './hooks/useSessionLifecycle'

export interface ChatController extends SessionLifecycle, ModelCatalog, Downloads, Notices {
  state: ChatState
  createSession(): Promise<void>
  activateSession(id: string): Promise<void>
  renameSession(id: string, title: string): Promise<boolean>
  deleteSession(id: string): Promise<SessionDeletionResult | null>
  saveAndConnect(config: ClientConfig): Promise<ClientConfig>
}

/** One reducer, one hook per concern; each hook owns its own sequencing refs. */
export function useChatController(): ChatController {
  const [state, dispatch] = useReducer(chatReducer, initialChatState)
  const stateRef = useRef(state)
  stateRef.current = state
  // One instance for both hooks: a deleted session must leave no fetch, route, or
  // bootstrap entry behind in either of them.
  const bookkeeping = useRef(new SessionBookkeeping())

  const catalog = useModelCatalog(
    dispatch,
    stateRef,
    state.activeSessionId,
    state.connection.state,
    bookkeeping.current,
  )
  const session = useSessionLifecycle(
    dispatch,
    stateRef,
    catalog.prefetchCatalog,
    bookkeeping.current,
  )
  const downloads = useDownloads(dispatch)
  const notices = useNotices(dispatch, state.notices)

  return { state, ...session, ...catalog, ...downloads, ...notices }
}
