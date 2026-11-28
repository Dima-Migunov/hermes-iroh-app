import type { ChatModelRunOptions, ChatModelRunResult } from '@assistant-ui/react'
import type { IpcApi } from '@shared/ipc'
import type { PromptEvent, ToolCall } from '@shared/protocol'
import { buildAssistantContent } from './threadMessageContent'

type PromptBridge = Pick<IpcApi, 'sendPrompt' | 'cancelPrompt' | 'onPromptEvent'>
type RunMetadata = NonNullable<ChatModelRunResult['metadata']>
type StreamingChatModelAdapter = {
  run(options: ChatModelRunOptions): AsyncGenerator<ChatModelRunResult, void>
}

const RUNNING = { type: 'running' } as const
const ABORT = Symbol('abort')
type AdapterEvent = PromptEvent | typeof ABORT

function promptText(options: ChatModelRunOptions): string {
  const message = [...options.messages].reverse().find((item) => item.role === 'user')
  return (
    message?.content
      .map((part) => (part.type === 'text' ? part.text : ''))
      .join('') ?? ''
  )
}

export function createChatModelAdapter(
  api: PromptBridge,
  sessionId: string,
): StreamingChatModelAdapter {
  return {
    async *run(options: ChatModelRunOptions): AsyncGenerator<ChatModelRunResult, void> {
      const text = promptText(options)
      if (!sessionId) throw new Error('No active session is available.')
      if (text.trim().length === 0) throw new Error('The prompt must not be blank.')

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
        const submission = await api.sendPrompt({ sessionId, text })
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
        while (true) {
          const event = await nextEvent()
          if (event === ABORT) {
            await cancelPromise
            if (cancelError) throw cancelError
            yield {
              content: buildAssistantContent(content, toolCalls, runId),
              status: { type: 'incomplete', reason: 'cancelled' },
            }
            return
          }
          switch (event.type) {
            case 'start':
              yield { content: buildAssistantContent(content, toolCalls, runId), status: RUNNING }
              break
            case 'delta':
              content += event.content
              yield { content: buildAssistantContent(content, toolCalls, runId), status: RUNNING }
              break
            case 'tool':
              if (event.id === undefined || !toolCalls.some((call) => call.id === event.id)) {
                toolCalls.push({
                  id: event.id,
                  name: event.name,
                  arguments: event.arguments,
                  truncated: event.truncated,
                  lineIndex: event.lineIndex,
                })
              }
              yield { content: buildAssistantContent(content, toolCalls, runId), status: RUNNING }
              break
            case 'done':
              yield {
                content: buildAssistantContent(content, toolCalls, runId),
                status: { type: 'complete', reason: 'stop' },
                ...(event.metadata
                  ? {
                      metadata: {
                        custom: { ...event.metadata } as RunMetadata['custom'],
                      },
                    }
                  : {}),
              }
              return
            case 'cancelled':
              yield {
                content: buildAssistantContent(content, toolCalls, runId),
                status: { type: 'incomplete', reason: 'cancelled' },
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
      }
    },
  }
}
