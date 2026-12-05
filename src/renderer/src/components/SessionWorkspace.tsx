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
import { AssistantRuntimeProvider, AuiConfig, Tools, useLocalRuntime } from '@assistant-ui/react'
import type { ConnectionState, ModelCatalog, StoredMessage } from '@shared/protocol'
import type { PendingAttachment } from '../attachments'
import type { DownloadMap, FileActions } from '../fileDownloads'
import { bridge } from '../bridge'
import { createChatModelAdapter } from '../chatModelAdapter'
import { createGenerativeToolkit } from '../generativeUi'
import { isCancelKey } from '../composer'
import { fromThreadMessages, toThreadMessages } from '../threadMessages'
import { Composer } from './Composer'
import { PromptQueue, type QueuedDraft } from './PromptQueue'
import { Transcript } from './Transcript'
import { Button } from '@/components/ui/button'

interface SessionWorkspaceProps {
  sessionId: string
  active: boolean
  connection: ConnectionState
  history: StoredMessage[]
  inputRef?: RefObject<HTMLTextAreaElement | null>
  onWorkingChange: (sessionId: string, working: boolean) => void
  onPromptSend?: (sessionId: string, text: string) => void
  downloads?: DownloadMap
  fileActions?: FileActions
  onCopy: (text: string) => Promise<void>
  modelCatalog?: ModelCatalog
  modelUnsupported?: boolean
  onOpenModelPicker?: (sessionId: string) => void
}

function addPendingUiId(ids: ReadonlySet<string>, id: string): ReadonlySet<string> {
  if (ids.has(id)) return ids
  return new Set(ids).add(id)
}

function removePendingUiId(ids: ReadonlySet<string>, id: string): ReadonlySet<string> {
  if (!ids.has(id)) return ids
  const next = new Set(ids)
  next.delete(id)
  return next
}

function draftContent(text: string, attachments: PendingAttachment[]) {
  return [
    ...(text.trim().length > 0 ? [{ type: 'text' as const, text }] : []),
    ...attachments.map((attachment) =>
      attachment.kind === 'image' && attachment.previewUrl
        ? {
            type: 'image' as const,
            image: attachment.previewUrl,
            filename: attachment.name,
          }
        : {
            type: 'file' as const,
            data: attachment.data,
            mimeType: attachment.mime,
            filename: attachment.name,
          },
    ),
  ]
}

export function SessionWorkspace({
  sessionId,
  active,
  connection,
  history,
  inputRef,
  onWorkingChange,
  onPromptSend,
  downloads,
  fileActions,
  onCopy,
  modelCatalog,
  modelUnsupported,
  onOpenModelPicker,
}: SessionWorkspaceProps) {
  const pendingUiRef = useRef(new Map<string, { requestId: string; runId: string }>())
  const [pendingUiIds, setPendingUiIds] = useState<ReadonlySet<string>>(() => new Set())
  const chatModel = useMemo(
    () =>
      createChatModelAdapter(bridge, sessionId, {
        onToolWait(event) {
          pendingUiRef.current.set(event.toolCallId, {
            requestId: event.uiRequestId,
            runId: event.requestId,
          })
          setPendingUiIds((ids) => addPendingUiId(ids, event.toolCallId))
        },
        onToolResult(event) {
          pendingUiRef.current.delete(event.toolCallId)
          setPendingUiIds((ids) => removePendingUiId(ids, event.toolCallId))
        },
        onRunEnd(runId) {
          if (runId === null) return
          const finished = [...pendingUiRef.current].flatMap(([toolCallId, pending]) =>
            pending.runId === runId ? [toolCallId] : [],
          )
          for (const toolCallId of finished) pendingUiRef.current.delete(toolCallId)
          if (finished.length === 0) return
          setPendingUiIds((ids) => finished.reduce(removePendingUiId, ids))
        },
      }),
    [sessionId],
  )
  const { toolkit, dispose } = useMemo(
    () =>
      createGenerativeToolkit({
        respond: async (toolCallId, responseType, payload) => {
          const pending = pendingUiRef.current.get(toolCallId)
          if (!pending) return false
          try {
            const ok = await bridge.respondToPrompt({
              requestId: pending.requestId,
              toolCallId,
              responseType,
              payload,
            })
            return ok
          } finally {
            pendingUiRef.current.delete(toolCallId)
            setPendingUiIds((ids) => removePendingUiId(ids, toolCallId))
          }
        },
        recordResult: (toolCallId, result) => chatModel.recordToolResult(toolCallId, result),
      }),
    [chatModel],
  )
  useEffect(() => dispose, [dispose])
  const runtimeConfig = useMemo(() => AuiConfig({ tools: Tools({ toolkit }) }), [toolkit])
  const runtime = useLocalRuntime(chatModel)
  const threadState = useSyncExternalStore(runtime.thread.subscribe, runtime.thread.getState)
  const messages = useMemo(() => fromThreadMessages(threadState.messages), [threadState.messages])
  const generating = threadState.isRunning
  const [queued, setQueued] = useState<QueuedDraft[]>([])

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
    failedMessage && connection !== 'connected' && failedMessage.id !== dismissedErrorId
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
      // An open dialog (command palette) owns Escape; never cancel the run.
      if (document.querySelector('[data-slot="dialog-content"]')) return
      event.preventDefault()
      runtime.thread.cancelRun()
    }
    window.addEventListener('keydown', handleKeyDown)
    return () => window.removeEventListener('keydown', handleKeyDown)
  }, [active, generating, runtime])

  const startDraft = useCallback(
    (text: string, attachments: PendingAttachment[]): boolean => {
      onPromptSend?.(sessionId, text)
      runtime.thread.append({
        role: 'user',
        content: draftContent(text, attachments),
        createdAt: new Date(),
        startRun: false,
      })
      const parentId = runtime.thread.getState().messages.at(-1)?.id ?? null
      if (!parentId) return false
      // The runtime records the failed assistant message before rejecting the run.
      void Promise.resolve(runtime.thread.startRun({ parentId })).catch(() => {})
      return true
    },
    [onPromptSend, runtime, sessionId],
  )

  const sendMessage = useCallback(
    (text: string, attachments: PendingAttachment[] = []): boolean => {
      if (text.trim().length === 0 && attachments.length === 0) return false
      if (runtime.thread.getState().isRunning) {
        setQueued((current) => [...current, { id: crypto.randomUUID(), text, attachments }])
        return true
      }
      return startDraft(text, attachments)
    },
    [runtime, startDraft],
  )

  const drainedIdRef = useRef<string | null>(null)
  useEffect(() => {
    if (generating || queued.length === 0) return
    if (runtime.thread.getState().isRunning) return
    const next = queued[0]
    if (!next || drainedIdRef.current === next.id) return
    // The id guard makes the drain StrictMode-safe; the running check prevents a
    // second draft from starting while the first startRun is settling.
    drainedIdRef.current = next.id
    setQueued((current) => current.filter((draft) => draft.id !== next.id))
    startDraft(next.text, next.attachments)
  }, [generating, queued, runtime, startDraft])

  const sendPrompt = useCallback(
    async (text: string, attachments: PendingAttachment[]) => sendMessage(text, attachments),
    [sendMessage],
  )

  const [draftFill, setDraftFill] = useState<{ text: string; nonce: number } | null>(null)
  const fillDraft = useCallback(
    (text: string): void => {
      setDraftFill((current) => ({ text, nonce: (current?.nonce ?? 0) + 1 }))
      inputRef?.current?.focus()
    },
    [inputRef],
  )
  const removeQueued = useCallback((id: string) => {
    setQueued((current) => current.filter((draft) => draft.id !== id))
  }, [])
  const dismissError = useCallback(() => {
    if (failedMessage) setDismissedErrorId(failedMessage.id)
  }, [failedMessage])

  return (
    <AssistantRuntimeProvider runtime={runtime} config={runtimeConfig}>
      <div className="chat-view" hidden={!active} data-session-id={sessionId}>
        {errorMessage ? (
          <div className="error-banner" role="alert">
            <span>{errorMessage}</span>
            <Button type="button" className="secondary-button" onClick={dismissError}>
              Dismiss
            </Button>
          </div>
        ) : null}

        <Transcript
          messages={messages}
          generating={generating}
          pendingUiIds={pendingUiIds}
          sessionId={sessionId}
          attachmentRead={bridge.attachmentRead}
          toolkit={toolkit}
          registerTools={false}
          downloads={downloads}
          fileActions={fileActions}
          onCopy={onCopy}
          onSuggestion={fillDraft}
        />

        <PromptQueue queued={queued} onRemove={removeQueued} />

        <Composer
          disabled={false}
          generating={generating}
          metadata={latestMetadata}
          onSend={sendPrompt}
          onStop={() => runtime.thread.cancelRun()}
          attachmentSupported={bridge.attachmentSupported}
          serverCommands={bridge.serverCommands}
          readClipboardImage={bridge.clipboardReadImage}
          model={modelCatalog?.currentModel}
          modelProvider={modelCatalog?.currentProvider}
          modelSupported={!modelUnsupported}
          modelDisabled={generating || connection !== 'connected'}
          onOpenModelPicker={
            onOpenModelPicker ? () => onOpenModelPicker(sessionId) : undefined
          }
          inputRef={inputRef}
          inputId={active ? 'composer-input' : `composer-input-${sessionId}`}
          draftFill={draftFill}
        />
      </div>
    </AssistantRuntimeProvider>
  )
}
