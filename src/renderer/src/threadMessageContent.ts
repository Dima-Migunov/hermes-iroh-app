import type { ThreadAssistantMessagePart } from '@assistant-ui/react'
import type { ToolCall } from '@shared/protocol'

type ToolPart = Extract<ThreadAssistantMessagePart, { type: 'tool-call' }>
type IdentifiedToolCall = ToolCall & { id: string; idMissing: boolean }

function toolPart(call: IdentifiedToolCall): ToolPart {
  return {
    type: 'tool-call',
    toolCallId: call.id,
    toolName: call.name,
    args: call.arguments as ToolPart['args'],
    argsText: JSON.stringify(call.arguments),
    ...(call.result === undefined ? {} : { result: call.result }),
    ...(call.interactions === undefined
      ? {}
      : { unstable_interactions: call.interactions as ToolPart['unstable_interactions'] }),
    providerMetadata: {
      hermes: {
        lineIndex: call.lineIndex,
        ...(call.contentOffset === undefined ? {} : { contentOffset: call.contentOffset }),
        truncated: call.truncated ?? false,
        ...(call.idMissing ? { idMissing: true } : {}),
        ...(call.mode ? { mode: call.mode } : {}),
        ...(call.title ? { title: call.title } : {}),
        ...(call.display ? { display: call.display } : {}),
        ...(call.uiState === undefined ? {} : { uiState: call.uiState }),
      },
    } as unknown as ToolPart['providerMetadata'],
  }
}

export function buildAssistantContent(
  content: string,
  calls: readonly ToolCall[],
  toolIdPrefix: string,
): ThreadAssistantMessagePart[] {
  if (calls.length === 0) {
    return content ? [{ type: 'text', text: content }] : []
  }

  const seen = new Set<string>()
  const identified = calls.flatMap((call, index): IdentifiedToolCall[] => {
    const id = call.id ?? `tool-${toolIdPrefix}-${index}`
    if (seen.has(id)) return []
    seen.add(id)
    return [{ ...call, id, idMissing: call.id === undefined }]
  })

  const lines = content.split('\n')
  const lineEnds: number[] = []
  let lineEnd = 0
  for (const line of lines) {
    lineEnd += line.length + 1
    lineEnds.push(Math.min(lineEnd, content.length))
  }

  const positioned = identified.map((call, order) => {
    let position: number | undefined
    if (typeof call.contentOffset === 'number' && Number.isFinite(call.contentOffset)) {
      position = Math.min(Math.max(call.contentOffset, 0), content.length)
    } else if (
      Number.isInteger(call.lineIndex) &&
      call.lineIndex >= 0 &&
      call.lineIndex < lines.length &&
      lines[call.lineIndex]?.trim()
    ) {
      position = lineEnds[call.lineIndex]
    }
    return { call, position: position ?? content.length, order }
  })
  positioned.sort((a, b) => a.position - b.position || a.order - b.order)

  const parts: ThreadAssistantMessagePart[] = []
  let cursor = 0
  for (const { call, position } of positioned) {
    if (position > cursor) {
      parts.push({ type: 'text', text: content.slice(cursor, position) })
    }
    parts.push(toolPart(call))
    cursor = Math.max(cursor, position)
  }
  if (cursor < content.length) {
    parts.push({ type: 'text', text: content.slice(cursor) })
  }
  return parts
}
