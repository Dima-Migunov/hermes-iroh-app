import type { MessageStatus, ThreadMessageLike } from '@assistant-ui/react'
import type {
  AttachmentPayload,
  ErrorCode,
  ResponseMetadata,
  StoredAttachment,
  StoredFileRef,
  StoredMessage,
  ToolCall,
} from '@shared/protocol'
import { buildAssistantContent } from './threadMessageContent'
import {
  isSafeAttachmentName,
  isValidAttachmentCount,
  isValidAttachmentId,
  isValidAttachmentMime,
  isValidAttachmentSize,
  isValidTotalAttachmentSize,
} from './attachments'

const convertedMessages = new WeakMap<ThreadMessageLike, StoredMessage>()

function threadMetadata(message: StoredMessage): ThreadMessageLike['metadata'] | undefined {
  const attachments =
    message.role === 'user' && message.attachments && message.attachments.length > 0
      ? message.attachments
      : undefined
  const files =
    message.role === 'assistant' && message.files && message.files.length > 0
      ? message.files
      : undefined
  if (!message.metadata && !attachments && !files) return undefined
  return {
    custom: {
      ...(message.metadata ?? {}),
      ...(attachments ? { hermesAttachments: attachments } : {}),
      ...(files ? { hermesFiles: files } : {}),
    },
  }
}

function storedFiles(value: unknown): StoredFileRef[] {
  if (!Array.isArray(value)) return []
  const files: StoredFileRef[] = []
  const ids = new Set<string>()
  for (const item of value) {
    if (!isRecord(item)) continue
    const { id, toolCallId, name, mime, size } = item
    if (typeof id !== 'string' || !/^[A-Za-z0-9_-]{1,64}$/.test(id) || ids.has(id)) continue
    if (typeof toolCallId !== 'string' || toolCallId.length === 0) continue
    if (typeof name !== 'string' || !isSafeAttachmentName(name)) continue
    if (typeof mime !== 'string' || !isValidAttachmentMime(mime)) continue
    if (typeof size !== 'number' || !Number.isSafeInteger(size) || size <= 0) continue
    files.push({ id, toolCallId, name, mime, size })
    ids.add(id)
  }
  return files
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function storedAttachments(value: unknown): StoredAttachment[] {
  if (!Array.isArray(value)) return []
  const attachments: StoredAttachment[] = []
  const ids = new Set<string>()
  let total = 0

  for (const item of value) {
    if (!isRecord(item)) continue
    const { id, kind, name, mime, size } = item
    if (typeof id !== 'string' || !isValidAttachmentId(id) || ids.has(id)) continue
    if (kind !== 'image' && kind !== 'file') continue
    if (typeof name !== 'string' || !isSafeAttachmentName(name)) continue
    if (typeof mime !== 'string' || !isValidAttachmentMime(mime)) continue
    if (typeof size !== 'number' || !Number.isSafeInteger(size) || !isValidAttachmentSize(size)) {
      continue
    }
    const nextTotal = total + size
    if (
      !isValidAttachmentCount(attachments.length + 1) ||
      !isValidTotalAttachmentSize(nextTotal)
    ) {
      continue
    }
    attachments.push({ id, kind, name, mime, size })
    ids.add(id)
    total = nextTotal
  }

  return attachments
}

function base64ByteLength(data: string): number | undefined {
  if (
    data.length === 0 ||
    data.length % 4 !== 0 ||
    !/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(data)
  ) {
    return undefined
  }
  try {
    return atob(data).length
  } catch {
    return undefined
  }
}

export function runtimeAttachmentPayloads(
  message: ThreadMessageLike,
): AttachmentPayload[] {
  if (message.role !== 'user' || typeof message.content === 'string') return []
  const attachments: AttachmentPayload[] = []
  const ids = new Set<string>()
  let total = 0

  for (const part of message.content) {
    let attachment: AttachmentPayload | undefined
    const fallbackId = () =>
      `attachment-${message.id ?? 'runtime'}-${attachments.length + 1}`.slice(0, 64)
    if (part.type === 'image') {
      const match = /^data:(image\/[^;,]+);base64,(.*)$/i.exec(part.image)
      if (match) {
        const mime = match[1]
        const size = base64ByteLength(match[2])
        if (size !== undefined && isValidAttachmentMime(mime) && isValidAttachmentSize(size)) {
          attachment = {
            id:
              typeof part.id === 'string' && isValidAttachmentId(part.id)
                ? part.id
                : fallbackId(),
            kind: 'image',
            name:
              typeof part.filename === 'string' && isSafeAttachmentName(part.filename)
                ? part.filename
                : 'image',
            mime,
            size,
            data: match[2],
          }
        }
      }
    } else if (part.type === 'file' && part.sourceType === undefined) {
      const size =
        typeof part.data === 'string' ? base64ByteLength(part.data) : undefined
      if (
        size !== undefined &&
        typeof part.mimeType === 'string' &&
        isValidAttachmentMime(part.mimeType) &&
        isValidAttachmentSize(size)
      ) {
        attachment = {
          id:
            typeof part.id === 'string' && isValidAttachmentId(part.id)
              ? part.id
              : fallbackId(),
          kind: 'file',
          name:
            typeof part.filename === 'string' && isSafeAttachmentName(part.filename)
              ? part.filename
              : 'file',
          mime: part.mimeType,
          size,
          data: part.data,
        }
      }
    }

    if (!attachment || ids.has(attachment.id)) continue
    const nextTotal = total + attachment.size
    if (
      !isValidAttachmentCount(attachments.length + 1) ||
      !isValidTotalAttachmentSize(nextTotal)
    ) {
      continue
    }
    attachments.push(attachment)
    ids.add(attachment.id)
    total = nextTotal
  }

  return attachments
}

function runtimeAttachments(message: ThreadMessageLike): StoredAttachment[] {
  return runtimeAttachmentPayloads(message).map(({ id, kind, name, mime, size }) => ({
    id,
    kind,
    name,
    mime,
    size,
  }))
}

function attachmentsForMessage(message: ThreadMessageLike): StoredAttachment[] {
  if (message.role !== 'user') return []
  const attachments = storedAttachments(message.metadata?.custom?.hermesAttachments)
  const ids = new Set(attachments.map((attachment) => attachment.id))
  let total = attachments.reduce((sum, attachment) => sum + attachment.size, 0)

  for (const attachment of runtimeAttachments(message)) {
    if (ids.has(attachment.id)) continue
    const nextTotal = total + attachment.size
    if (
      !isValidAttachmentCount(attachments.length + 1) ||
      !isValidTotalAttachmentSize(nextTotal)
    ) {
      continue
    }
    attachments.push(attachment)
    ids.add(attachment.id)
    total = nextTotal
  }

  return attachments
}

export function toAssistantStatus(message: StoredMessage): MessageStatus {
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
  return messages.map((message) => {
    const metadata = threadMetadata(message)
    const userAttachments =
      message.role === 'user' ? (message.attachments ?? []) : []
    return {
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
            status: toAssistantStatus(message),
          }
        : {
            content:
              userAttachments.length > 0
                ? [
                    ...(message.content.length > 0
                      ? [{ type: 'text' as const, text: message.content }]
                      : []),
                    ...userAttachments.map((attachment) => ({
                      type: 'file' as const,
                      id: attachment.id,
                      filename: attachment.name,
                      mimeType: attachment.mime,
                      data: attachment.id,
                      sourceType: 'id' as const,
                    })),
                  ]
                : message.content,
          }),
      ...(metadata ? { metadata } : {}),
    }
  })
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
  const metadata = { ...value }
  delete metadata.hermesAttachments
  return metadata as unknown as ResponseMetadata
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
    ...(typeof hermes?.contentOffset === 'number'
      ? { contentOffset: hermes.contentOffset }
      : {}),
    ...(typeof hermes?.mode === 'string' ? { mode: hermes.mode as ToolCall['mode'] } : {}),
    ...(typeof hermes?.title === 'string' ? { title: hermes.title } : {}),
    ...(typeof hermes?.display === 'string' ? { display: hermes.display as ToolCall['display'] } : {}),
    ...(part.result === undefined ? {} : { result: part.result }),
    ...(part.unstable_interactions === undefined
      ? {}
      : { interactions: part.unstable_interactions }),
    ...(hermes?.uiState === undefined ? {} : { uiState: hermes.uiState }),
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
        if (part.type === 'tool-call') {
          // A progress row's source line was split out of the text parts; put it
          // back so the reconstructed content still matches the stored message.
          const sourceLine = part.providerMetadata?.hermes?.text
          if (typeof sourceLine === 'string') text.push(sourceLine)
          toolCalls.push(toolCall(part))
        }
      }
    }

    const status = storedStatus(message)
    const metadata = responseMetadata(message.metadata?.custom)
    const attachments = attachmentsForMessage(message)
    const files = storedFiles(message.metadata?.custom?.hermesFiles)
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
      ...(attachments.length > 0 ? { attachments } : {}),
      ...(files.length > 0 ? { files } : {}),
    }
    convertedMessages.set(message, converted)
    return [converted]
  })
}
