import type { ChatModelRunOptions, ChatModelRunResult } from '@assistant-ui/react'
import type { IpcApi } from '@shared/ipc'
import type { AttachmentPayload, PromptEvent, StoredFileRef, ToolCall } from 'hermes-app-common'
import { buildAssistantContent, runtimeAttachmentPayloads } from 'hermes-app-common'

type PromptBridge = Pick<IpcApi, 'sendPrompt' | 'cancelPrompt' | 'onPromptEvent'>
type RunMetadata = NonNullable<ChatModelRunResult['metadata']>
type StreamingChatModelAdapter = {
  run(options: ChatModelRunOptions): AsyncGenerator<ChatModelRunResult, void>
}

type ToolWaitEvent = Extract<PromptEvent, { type: 'tool_wait' }>
type ToolResultEvent = Extract<PromptEvent, { type: 'tool_result' }>

export interface ChatModelAdapterHooks {
  onToolWait?(event: ToolWaitEvent): void
  onToolResult?(event: ToolResultEvent): void
  onRunEnd?(requestId: string | null): void
}

export interface HermesChatModelAdapter extends StreamingChatModelAdapter {
  recordToolResult(toolCallId: string, result: unknown): void
  clearToolResult(toolCallId: string): void
}

const WAITING_ON_UI = { type: 'requires-action', reason: 'interrupt' } as const

const RUNNING = { type: 'running' } as const
const ABORT = Symbol('abort')
const REFRESH = Symbol('refresh')
type AdapterEvent = PromptEvent | typeof ABORT | typeof REFRESH

function promptContent(options: ChatModelRunOptions): {
  text: string
  attachments: AttachmentPayload[]
} {
  const message = [...options.messages].reverse().find((item) => item.role === 'user')
  if (!message) return { text: '', attachments: [] }
  return {
    text: message.content.map((part) => (part.type === 'text' ? part.text : '')).join(''),
    attachments: runtimeAttachmentPayloads(message),
  }
}

function isBusyError(error: unknown): boolean {
  return (
    typeof error === 'object' &&
    error !== null &&
    'code' in error &&
    (error as { code?: unknown }).code === 'busy'
  )
}

function waitForRetry(signal: AbortSignal): Promise<boolean> {
  if (signal.aborted) return Promise.resolve(false)
  return new Promise((resolve) => {
    let timer: ReturnType<typeof setTimeout>
    const onAbort = (): void => {
      clearTimeout(timer)
      resolve(false)
    }
    timer = setTimeout(() => {
      signal.removeEventListener('abort', onAbort)
      resolve(true)
    }, 200)
    signal.addEventListener('abort', onAbort, { once: true })
  })
}

// A hidden or throttled window may not get animation frames; streaming must not stall.
const FRAME_FALLBACK_MS = 100

/**
 * Resolves on the next animation frame, so streamed content is published at most once
 * per paint instead of once per token frame.
 */
function nextFrame(): Promise<void> {
  if (typeof requestAnimationFrame !== 'function') return Promise.resolve()
  if (typeof document !== 'undefined' && document.hidden) {
    return new Promise((resolve) => setTimeout(resolve, 0))
  }
  return new Promise((resolve) => {
    let settled = false
    const finish = (): void => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      resolve()
    }
    const timer = setTimeout(finish, FRAME_FALLBACK_MS)
    requestAnimationFrame(finish)
  })
}

export function createChatModelAdapter(
  api: PromptBridge,
  sessionId: string,
  hooks: ChatModelAdapterHooks = {},
): HermesChatModelAdapter {
  const adapter: HermesChatModelAdapter = {
    recordToolResult(toolCallId, result) {
      const call = adapterCalls?.find((entry) => entry.id === toolCallId)
      if (!call) return
      call.result = result
      refreshRun?.()
    },
    clearToolResult(toolCallId) {
      const call = adapterCalls?.find((entry) => entry.id === toolCallId)
      if (call) delete call.result
    },
    async *run(options: ChatModelRunOptions): AsyncGenerator<ChatModelRunResult, void> {
      const { text, attachments } = promptContent(options)
      if (!sessionId) throw new Error('No active session is available.')
      if (text.trim().length === 0 && attachments.length === 0) {
        throw new Error('The prompt must not be blank.')
      }

      let requestId: string | null = null
      let wake: (() => void) | null = null
      let cancelPromise: Promise<void> | null = null
      let cancelError: unknown
      let aborted = false
      const pending: PromptEvent[] = []
      const queue: AdapterEvent[] = []

      const belongsToRun = (event: PromptEvent): boolean =>
        event.requestId === requestId &&
        (event.type === 'delta' || event.sessionId === sessionId)

      const enqueue = (event: AdapterEvent): void => {
        queue.push(event)
        wake?.()
        wake = null
      }

      const cancel = (): void => {
        if (cancelPromise || cancelError) return
        try {
          cancelPromise = api
            .cancelPrompt({ sessionId })
            .then(() => undefined)
            .catch((error: unknown) => {
              cancelError = error
            })
        } catch (error) {
          cancelError = error
        }
      }

      const abort = (): void => {
        aborted = true
        if (requestId === null) return
        cancel()
        enqueue(ABORT)
      }

      const unsubscribe = api.onPromptEvent((event) => {
        if (requestId === null) pending.push(event)
        else if (belongsToRun(event)) enqueue(event)
      })
      options.abortSignal.addEventListener('abort', abort, { once: true })

      const nextEvent = (): Promise<AdapterEvent> => {
        const queued = queue.shift()
        if (queued) return Promise.resolve(queued)
        return new Promise((resolve) => {
          wake = () => {
            const next = queue.shift()
            if (next) resolve(next)
          }
        })
      }

      try {
        if (options.abortSignal.aborted) {
          yield {
            content: [],
            status: { type: 'incomplete', reason: 'cancelled' },
          }
          return
        }
        let submission: Awaited<ReturnType<PromptBridge['sendPrompt']>> | null = null
        // Cover the server's ~5 s cancellation-settlement window after Stop.
        const maxBusyRetries = 30
        for (let attempt = 0; attempt <= maxBusyRetries; attempt += 1) {
          if (options.abortSignal.aborted) {
            yield {
              content: [],
              status: { type: 'incomplete', reason: 'cancelled' },
            }
            return
          }

          try {
            submission = await api.sendPrompt({
              sessionId,
              text,
              ...(attachments.length > 0 ? { attachments } : {}),
            })
            break
          } catch (error) {
            if (options.abortSignal.aborted) {
              yield {
                content: [],
                status: { type: 'incomplete', reason: 'cancelled' },
              }
              return
            }
            if (!isBusyError(error) || attempt === maxBusyRetries) throw error
            const retry = await waitForRetry(options.abortSignal)
            if (!retry) {
              yield {
                content: [],
                status: { type: 'incomplete', reason: 'cancelled' },
              }
              return
            }
          }
        }

        if (!submission) {
          yield {
            content: [],
            status: { type: 'incomplete', reason: 'cancelled' },
          }
          return
        }

        const runId = submission.requestId
        requestId = runId
        if (aborted) {
          cancel()
          enqueue(ABORT)
        } else {
          for (const event of pending.splice(0)) {
            if (belongsToRun(event)) enqueue(event)
          }
        }

        let content = ''
        const toolCalls: ToolCall[] = []
        const files: StoredFileRef[] = []
        adapterCalls = toolCalls
        refreshRun = () => enqueue(REFRESH)
        let waitingOnUi = false
        // The runtime replaces message metadata on every yield; keep the served
        // files on later updates or the card disappears after the next token.
        const servedFilesMetadata = (
          extra?: RunMetadata['custom'],
        ): { metadata?: { custom: RunMetadata['custom'] } } => {
          const custom: Record<string, unknown> = { ...(extra ?? {}) }
          if (files.length > 0) custom.hermesFiles = [...files]
          return Object.keys(custom).length > 0
            ? { metadata: { custom: custom as RunMetadata['custom'] } }
            : {}
        }
        while (true) {
          const event = await nextEvent()
          if (event === ABORT) {
            await cancelPromise
            if (cancelError) throw cancelError
            yield {
              content: buildAssistantContent(content, toolCalls, runId),
              status: { type: 'incomplete', reason: 'cancelled' },
              ...servedFilesMetadata(),
            }
            return
          }
          if (event === REFRESH) {
            // The user answered a prompt; show it now, not after the server's next frame.
            waitingOnUi = false
            yield { content: buildAssistantContent(content, toolCalls, runId), status: RUNNING, ...servedFilesMetadata() }
            continue
          }
          switch (event.type) {
            case 'start':
              yield { content: buildAssistantContent(content, toolCalls, runId), status: RUNNING, ...servedFilesMetadata() }
              break
            case 'delta':
              content += event.content
              // Publish at most once per frame: fold in every delta already queued for
              // this run, then let the paint decide. Order is preserved because only
              // adjacent delta events are folded.
              for (let queued = queue[0]; ; queued = queue[0]) {
                if (!queued || typeof queued === 'symbol' || queued.type !== 'delta') break
                queue.shift()
                content += queued.content
              }
              await nextFrame()
              yield {
                content: buildAssistantContent(content, toolCalls, runId),
                status: waitingOnUi ? WAITING_ON_UI : RUNNING,
                ...servedFilesMetadata(),
              }
              break
            case 'tool':
              if (event.id === undefined || !toolCalls.some((call) => call.id === event.id)) {
                toolCalls.push({
                  id: event.id,
                  name: event.name,
                  arguments: event.arguments,
                  truncated: event.truncated,
                  lineIndex: event.lineIndex,
                  ...(event.contentOffset === undefined
                    ? {}
                    : { contentOffset: event.contentOffset }),
                  ...(event.mode ? { mode: event.mode } : {}),
                  ...(event.title ? { title: event.title } : {}),
                  ...(event.display ? { display: event.display } : {}),
                })
              }
              yield { content: buildAssistantContent(content, toolCalls, runId), status: RUNNING, ...servedFilesMetadata() }
              break
            case 'file_ref':
              if (!files.some((file) => file.id === event.id)) {
                files.push({
                  id: event.id,
                  toolCallId: event.toolCallId,
                  name: event.name,
                  mime: event.mime,
                  size: event.size,
                  ...(event.preview !== undefined ? { preview: event.preview } : {}),
                })
              }
              yield {
                content: buildAssistantContent(content, toolCalls, runId),
                status: RUNNING,
                ...servedFilesMetadata(),
              }
              break
            case 'tool_wait':
              hooks.onToolWait?.(event)
              waitingOnUi = true
              yield {
                content: buildAssistantContent(content, toolCalls, runId),
                status: WAITING_ON_UI,
                ...servedFilesMetadata(),
              }
              break
            case 'tool_result': {
              hooks.onToolResult?.(event)
              const call = toolCalls.find((entry) => entry.id === event.toolCallId)
              if (call && event.result !== undefined) call.result = event.result
              waitingOnUi = false
              yield { content: buildAssistantContent(content, toolCalls, runId), status: RUNNING, ...servedFilesMetadata() }
              break
            }
            case 'done': {
              const custom = {
                ...(event.metadata ?? {}),
                ...(files.length > 0 ? { hermesFiles: [...files] } : {}),
              } as RunMetadata['custom']
              yield {
                content: buildAssistantContent(content, toolCalls, runId),
                status: { type: 'complete', reason: 'stop' },
                ...(Object.keys(custom as object).length > 0
                  ? { metadata: { custom } }
                  : {}),
              }
              return
            }
            case 'cancelled':
              yield {
                content: buildAssistantContent(content, toolCalls, runId),
                status: { type: 'incomplete', reason: 'cancelled' },
                ...servedFilesMetadata(),
              }
              return
            case 'error':
              throw Object.assign(new Error(event.message), { code: event.code })
            default:
              break
          }
        }
      } finally {
        options.abortSignal.removeEventListener('abort', abort)
        unsubscribe()
        adapterCalls = null
        refreshRun = null
        hooks.onRunEnd?.(requestId)
      }
    },
  }
  let adapterCalls: ToolCall[] | null = null
  let refreshRun: (() => void) | null = null
  return adapter
}
