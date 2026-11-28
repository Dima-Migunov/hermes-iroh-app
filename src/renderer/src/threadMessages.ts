import type { MessageStatus, ThreadMessageLike } from '@assistant-ui/react'
import type { ErrorCode, ResponseMetadata, StoredMessage, ToolCall } from '@shared/protocol'
import { buildAssistantContent } from './threadMessageContent'

const convertedMessages = new WeakMap<ThreadMessageLike, StoredMessage>()

function assistantStatus(message: StoredMessage): MessageStatus {
  switch (message.status) {
    case 'complete':
      return { type: 'complete', reason: 'unknown' }
    case 'streaming':
      return { type: 'running' }
    case 'interrupted':
      return { type: 'incomplete', reason: 'cancelled' }
    case 'failed':
      return {
        type: 'incomplete',
        reason: 'error',
        ...(message.error
          ? { error: { code: message.error.code, message: message.error.message } }
          : {}),
      }
  }
}

export function toThreadMessages(
  messages: readonly StoredMessage[],
): ThreadMessageLike[] {
  return messages.map((message) => ({
    id: message.id,
    role: message.role,
    createdAt: new Date(message.createdAt),
    ...(message.role === 'assistant'
      ? {
          content: buildAssistantContent(
            message.content,
            message.toolCalls ?? [],
            message.id,
          ),
          status: assistantStatus(message),
        }
      : { content: message.content }),
    ...(message.metadata
      ? { metadata: { custom: { ...message.metadata } } }
      : {}),
  }))
}

function responseMetadata(value: Record<string, unknown> | undefined): ResponseMetadata | undefined {
  if (
    !value ||
    typeof value.schema !== 'number' ||
    typeof value.generated_at !== 'string' ||
    typeof value.latency_ms !== 'number'
  ) {
    return undefined
  }
  return value as unknown as ResponseMetadata
}

function messageError(value: unknown): NonNullable<StoredMessage['error']> {
  if (value && typeof value === 'object') {
    const error = value as Record<string, unknown>
    if (typeof error.message === 'string') {
      return {
        code: (typeof error.code === 'string' ? error.code : 'internal') as ErrorCode,
        message: error.message,
      }
    }
  }
  return {
    code: 'internal',
    message: typeof value === 'string' ? value : 'The assistant response failed.',
  }
}

function storedStatus(message: ThreadMessageLike): StoredMessage['status'] {
  if (message.role !== 'assistant') return 'complete'
  const status = message.status
  if (!status || status.type === 'complete') return 'complete'
  if (status.type === 'running' || status.type === 'requires-action') return 'streaming'
  if (status.reason === 'cancelled') return 'interrupted'
  return 'failed'
}

function toolCall(part: Extract<ThreadMessageLike['content'], readonly unknown[]>[number]): ToolCall {
  if (part.type !== 'tool-call') throw new Error('Expected a tool-call part.')
  const hermes = part.providerMetadata?.hermes
  return {
    ...(hermes?.idMissing === true ? {} : { id: part.toolCallId }),
    name: part.toolName,
    arguments: { ...part.args },
    truncated: hermes?.truncated === true,
    lineIndex: typeof hermes?.lineIndex === 'number' ? hermes.lineIndex : -1,
  }
}

export function fromThreadMessages(
  messages: readonly ThreadMessageLike[],
): StoredMessage[] {
  return messages.flatMap((message, index): StoredMessage[] => {
    if (message.role === 'system') return []
    const cached = convertedMessages.get(message)
    if (cached) return [cached]

    const text: string[] = []
    const toolCalls: ToolCall[] = []
    if (typeof message.content === 'string') {
      text.push(message.content)
    } else {
      for (const part of message.content) {
        if (part.type === 'text') text.push(part.text)
        if (part.type === 'tool-call') toolCalls.push(toolCall(part))
      }
    }

    const status = storedStatus(message)
    const metadata = responseMetadata(message.metadata?.custom)
    const converted: StoredMessage = {
      id: message.id ?? `runtime-${index}`,
      role: message.role,
      content: text.join(''),
      createdAt: message.createdAt?.toISOString() ?? new Date().toISOString(),
      status,
      ...(toolCalls.length > 0 ? { toolCalls } : {}),
      ...(status === 'failed' && message.status?.type === 'incomplete'
        ? { error: messageError(message.status.error) }
        : {}),
      ...(metadata ? { metadata } : {}),
    }
    convertedMessages.set(message, converted)
    return [converted]
  })
}
