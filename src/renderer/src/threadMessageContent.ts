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
  const byLine = new Map<number, IdentifiedToolCall[]>()
  const trailing: IdentifiedToolCall[] = []
  for (const call of identified) {
    if (
      Number.isInteger(call.lineIndex) &&
      call.lineIndex >= 0 &&
      call.lineIndex < lines.length &&
      lines[call.lineIndex]?.trim()
    ) {
      const atLine = byLine.get(call.lineIndex) ?? []
      atLine.push(call)
      byLine.set(call.lineIndex, atLine)
    } else {
      trailing.push(call)
    }
  }

  const parts: ThreadAssistantMessagePart[] = []
  let offset = 0
  let partStart = 0
  lines.forEach((line, index) => {
    offset += line.length + (index < lines.length - 1 ? 1 : 0)
    const atLine = byLine.get(index)
    if (!atLine) return
    if (offset > partStart) {
      parts.push({ type: 'text', text: content.slice(partStart, offset) })
    }
    for (const call of atLine) parts.push(toolPart(call))
    partStart = offset
  })

  if (partStart < content.length) {
    parts.push({ type: 'text', text: content.slice(partStart) })
  }
  for (const call of trailing) parts.push(toolPart(call))
  return parts
}
