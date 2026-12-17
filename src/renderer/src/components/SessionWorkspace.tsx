import {
  memo,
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
import type {
  ConnectionState,
  FileActions,
  ModelCatalog,
  PendingAttachment,
  QueuedDraft,
  StoredMessage,
} from 'hermes-app-common'
import type { DownloadMap } from '@shared/protocol'
import {
  Composer,
  PromptQueue,
  fromThreadMessages,
  isCancelKey,
  latestResponseMetadata,
  toThreadMessages,
} from 'hermes-app-common'
import { bridge } from '../bridge'
import { createChatModelAdapter } from '../chatModelAdapter'
import { createGenerativeToolkit } from '../generativeUi'
import { Transcript } from './Transcript'
import { Button } from 'hermes-app-common'

interface SessionWorkspaceProps {
  sessionId: string
  active: boolean
  connection: ConnectionState
  history: StoredMessage[]
  inputRef?: RefObject<HTMLTextAreaElement | null>
  onWorkingChange: (sessionId: string, working: boolean) => void
  downloads?: DownloadMap
  fileActions?: FileActions
  onCopy: (text: string) => Promise<void>
  modelCatalog?: ModelCatalog
  modelUnsupported?: boolean
  onOpenModelPicker?: (sessionId: string) => void
  /** Draft, its pending attachments and the queue preserved on release. */
  preservedDraft?: string
  preservedAttachments?: PendingAttachment[]
  preservedQueue?: QueuedDraft[]
  /** Called on release so the draft, its attachments and the queue survive. */
  onPreserve?: (
    sessionId: string,
    draft: string,
    attachments: PendingAttachment[],
    queued: QueuedDraft[],
  ) => void
}

export const MAX_QUEUED_DRAFTS = 8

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
            id: attachment.id,
            image: attachment.previewUrl,
            filename: attachment.name,
          }
        : {
            type: 'file' as const,
            id: attachment.id,
            data: attachment.data,
            mimeType: attachment.mime,
            filename: attachment.name,
          },
    ),
  ]
}

// Memoized so a parent re-render (for example a sidebar preview update) does not
// re-render a mounted workspace whose props are unchanged.
export const SessionWorkspace = memo(function SessionWorkspace({
  sessionId,
  active,
  connection,
  history,
  inputRef,
  onWorkingChange,
  downloads,
  fileActions,
  onCopy,
  modelCatalog,
  modelUnsupported,
  onOpenModelPicker,
  preservedDraft,
  preservedAttachments,
  preservedQueue,
  onPreserve,
}: SessionWorkspaceProps) {
  const pendingUiRef = useRef(new Map<string, { requestId: string; runId: string }>())
  const [pendingUiIds, setPendingUiIds] = useState<ReadonlySet<string>>(() => new Set())
  const [uiRespondError, setUiRespondError] = useState<string | null>(null)
  const dismissUiRespondError = useCallback(() => setUiRespondError(null), [])
  const handleUiRespondError = useCallback((_toolCallId: string, message: string) => {
    setUiRespondError(message)
  }, [])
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
          const pending = pendingUiRef.current.get(event.toolCallId)
          if (!pending || pending.runId !== event.requestId) return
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
          const ok = await bridge.respondToPrompt({
            requestId: pending.requestId,
            toolCallId,
            responseType,
            payload,
          })
          // A resolved answer is definitive: success, or an inactive/duplicate call
          // that must become read-only. A transport failure throws and keeps the
          // pending entry so the user can retry.
          const current = pendingUiRef.current.get(toolCallId)
          if (current?.requestId === pending.requestId && current.runId === pending.runId) {
            pendingUiRef.current.delete(toolCallId)
            setPendingUiIds((ids) => removePendingUiId(ids, toolCallId))
          }
          if (ok) setUiRespondError(null)
          return ok
        },
        recordResult: (toolCallId, result) => chatModel.recordToolResult(toolCallId, result),
        onRespondError: handleUiRespondError,
      }),
    [chatModel, handleUiRespondError],
  )
  useEffect(() => dispose, [dispose])
  const runtimeConfig = useMemo(() => AuiConfig({ tools: Tools({ toolkit }) }), [toolkit])
  const runtime = useLocalRuntime(chatModel)
  const threadState = useSyncExternalStore(runtime.thread.subscribe, runtime.thread.getState)
  const messages = useMemo(() => fromThreadMessages(threadState.messages), [threadState.messages])
  const generating = threadState.isRunning
  const [queued, setQueued] = useState<QueuedDraft[]>(() => preservedQueue ?? [])
  const queuedRef = useRef<QueuedDraft[]>(preservedQueue ?? [])
  const updateQueued = useCallback(
    (updater: (current: QueuedDraft[]) => QueuedDraft[]) => {
      const next = updater(queuedRef.current)
      queuedRef.current = next
      setQueued(next)
    },
    [],
  )

  // The release path reads these refs in its cleanup, so they always hold the
  // newest draft and queue without re-registering the effect.
  const draftRef = useRef(preservedDraft ?? '')
  const pendingAttachmentsRef = useRef<PendingAttachment[]>(preservedAttachments ?? [])
  const preserveRef = useRef(onPreserve)
  preserveRef.current = onPreserve
  useEffect(
    () => () => {
      preserveRef.current?.(
        sessionId,
        draftRef.current,
        pendingAttachmentsRef.current,
        queuedRef.current,
      )
    },
    [],
  )
  const handleDraftChange = useCallback((text: string): void => {
    draftRef.current = text
  }, [])
  const handleAttachmentsChange = useCallback((next: PendingAttachment[]): void => {
    pendingAttachmentsRef.current = next
  }, [])

  const latestMetadata = useMemo(() => latestResponseMetadata(messages), [messages])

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
    [runtime, sessionId],
  )

  const sendMessage = useCallback(
    (text: string, attachments: PendingAttachment[] = []): boolean => {
      if (text.trim().length === 0 && attachments.length === 0) return false
      if (runtime.thread.getState().isRunning) {
        if (queuedRef.current.length >= MAX_QUEUED_DRAFTS) {
          throw new Error(
            `The prompt queue is full. Wait for a response to finish before adding more than ${MAX_QUEUED_DRAFTS} drafts.`,
          )
        }
        updateQueued((current) => [...current, { id: crypto.randomUUID(), text, attachments }])
        return true
      }
      return startDraft(text, attachments)
    },
    [runtime, startDraft, updateQueued],
  )

  const drainedIdRef = useRef<string | null>(null)
  // A queue restored on remount must not send itself: drain only after a run of this
  // workspace finished, which is the same moment the queue was filled.
  const ranSinceMount = useRef(false)
  useEffect(() => {
    if (generating) ranSinceMount.current = true
  }, [generating])
  useEffect(() => {
    if (generating || queued.length === 0 || !ranSinceMount.current) return
    if (runtime.thread.getState().isRunning) return
    const next = queued[0]
    if (!next || drainedIdRef.current === next.id) return
    // The id guard makes the drain StrictMode-safe; the running check prevents a
    // second draft from starting while the first startRun is settling.
    drainedIdRef.current = next.id
    updateQueued((current) => current.filter((draft) => draft.id !== next.id))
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
    updateQueued((current) => current.filter((draft) => draft.id !== id))
  }, [updateQueued])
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
        {uiRespondError ? (
          <div className="error-banner" role="alert">
            <span>{uiRespondError}</span>
            <Button type="button" className="secondary-button" onClick={dismissUiRespondError}>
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
          modelMode={modelCatalog?.currentMode}
          modelSupported={!modelUnsupported}
          modelDisabled={generating || connection !== 'connected'}
          onOpenModelPicker={
            onOpenModelPicker ? () => onOpenModelPicker(sessionId) : undefined
          }
          inputRef={inputRef}
          inputId={active ? 'composer-input' : `composer-input-${sessionId}`}
          draftFill={draftFill}
          promptHistory={bridge.promptHistory}
          initialDraft={preservedDraft}
          onDraftChange={handleDraftChange}
          initialAttachments={preservedAttachments}
          onAttachmentsChange={handleAttachmentsChange}
        />
      </div>
    </AssistantRuntimeProvider>
  )
})
