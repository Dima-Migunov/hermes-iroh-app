import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type RefObject,
} from 'react'
import { AssistantRuntimeProvider, useLocalRuntime } from '@assistant-ui/react'
import type { StoredMessage } from '@shared/protocol'
import { answerMessageToolId, buildAnswerPrompt } from '../answerMessage'
import { bridge } from '../bridge'
import { createChatModelAdapter } from '../chatModelAdapter'
import { isCancelKey } from '../composer'
import { fromThreadMessages, toThreadMessages } from '../threadMessages'
import { Composer } from './Composer'
import { Transcript } from './Transcript'

interface SessionWorkspaceProps {
  sessionId: string
  active: boolean
  history: StoredMessage[]
  inputRef?: RefObject<HTMLTextAreaElement | null>
  onWorkingChange: (sessionId: string, working: boolean) => void
  onCopy: (text: string) => Promise<void>
}

export function SessionWorkspace({
  sessionId,
  active,
  history,
  inputRef,
  onWorkingChange,
  onCopy,
}: SessionWorkspaceProps) {
  const chatModel = useMemo(() => createChatModelAdapter(bridge, sessionId), [sessionId])
  const runtime = useLocalRuntime(chatModel)
  const threadState = useSyncExternalStore(runtime.thread.subscribe, runtime.thread.getState)
  const messages = useMemo(() => fromThreadMessages(threadState.messages), [threadState.messages])
  const generating = threadState.isRunning

  const answeredPresentIdsRef = useRef<ReadonlySet<string>>(new Set())
  const answeredPresentIds = useMemo(() => {
    const ids = new Set<string>()
    for (const message of messages) {
      if (message.role !== 'user') continue
      const toolCallId = answerMessageToolId(message.content)
      if (toolCallId) ids.add(toolCallId)
    }
    const previous = answeredPresentIdsRef.current
    if (previous.size === ids.size && [...ids].every((id) => previous.has(id))) return previous
    answeredPresentIdsRef.current = ids
    return ids
  }, [messages])

  const latestMetadata = useMemo(() => {
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      const message = messages[index]
      if (message?.role === 'assistant' && message.status === 'complete' && message.metadata) {
        return message.metadata
      }
    }
    return undefined
  }, [messages])

  const failedMessage = useMemo(
    () => [...messages].reverse().find((message) => message.status === 'failed'),
    [messages],
  )
  const [dismissedErrorId, setDismissedErrorId] = useState<string | null>(null)
  const errorMessage =
    failedMessage && failedMessage.id !== dismissedErrorId
      ? failedMessage.error?.message ?? 'The request failed.'
      : null

  const appliedHistoryRef = useRef<StoredMessage[] | null>(null)
  useLayoutEffect(() => {
    if (appliedHistoryRef.current === history) return
    // History that lands mid-run is consumed without touching the live thread.
    appliedHistoryRef.current = history
    if (generating) return
    runtime.thread.reset(toThreadMessages(history))
  }, [generating, history, runtime])

  useEffect(() => {
    onWorkingChange(sessionId, generating)
  }, [generating, onWorkingChange, sessionId])

  useEffect(
    () => () => {
      onWorkingChange(sessionId, false)
    },
    [onWorkingChange, sessionId],
  )

  useEffect(() => {
    if (!active || !generating) return
    const handleKeyDown = (event: KeyboardEvent): void => {
      if (!isCancelKey({ key: event.key, isComposing: event.isComposing })) return
      event.preventDefault()
      runtime.thread.cancelRun()
    }
    window.addEventListener('keydown', handleKeyDown)
    return () => window.removeEventListener('keydown', handleKeyDown)
  }, [active, generating, runtime])

  const sendMessage = useCallback(
    (text: string): boolean => {
      if (runtime.thread.getState().isRunning || text.trim().length === 0) {
        return false
      }
      runtime.thread.append({
        role: 'user',
        content: [{ type: 'text', text }],
        createdAt: new Date(),
        startRun: false,
      })
      const parentId = runtime.thread.getState().messages.at(-1)?.id ?? null
      if (!parentId) return false
      // The runtime records the failed assistant message before rejecting the run.
      void Promise.resolve(runtime.thread.startRun({ parentId })).catch(() => {})
      return true
    },
    [runtime],
  )

  const sendPrompt = useCallback(async (text: string) => sendMessage(text), [sendMessage])
  const answerPresent = useCallback(
    (toolCallId: string, value: unknown) =>
      !answeredPresentIds.has(toolCallId) && sendMessage(buildAnswerPrompt(toolCallId, value)),
    [answeredPresentIds, sendMessage],
  )
  const dismissError = useCallback(() => {
    if (failedMessage) setDismissedErrorId(failedMessage.id)
  }, [failedMessage])

  return (
    <AssistantRuntimeProvider runtime={runtime}>
      <div className="chat-view" hidden={!active} data-session-id={sessionId}>
        {errorMessage ? (
          <div className="error-banner" role="alert">
            <span>{errorMessage}</span>
            <button type="button" className="secondary-button" onClick={dismissError}>
              Dismiss
            </button>
          </div>
        ) : null}

        <Transcript
          messages={messages}
          generating={generating}
          answeredPresentIds={answeredPresentIds}
          sessionId={sessionId}
          onCopy={onCopy}
          onAnswer={answerPresent}
        />

        <Composer
          disabled={false}
          generating={generating}
          metadata={latestMetadata}
          onSend={sendPrompt}
          onStop={() => runtime.thread.cancelRun()}
          inputRef={inputRef}
          inputId={active ? 'composer-input' : `composer-input-${sessionId}`}
        />
      </div>
    </AssistantRuntimeProvider>
  )
}
