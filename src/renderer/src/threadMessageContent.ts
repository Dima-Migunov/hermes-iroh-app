import type { ThreadAssistantMessagePart } from '@assistant-ui/react'
import type { ToolCall, UiToolMode } from 'hermes-app-common'

type ToolPart = Extract<ThreadAssistantMessagePart, { type: 'tool-call' }>
type IdentifiedToolCall = ToolCall & { id: string; idMissing: boolean }

/** Tool names the toolkit renders as blocks instead of progress rows. */
const INTERACTIVE_TOOL_NAMES: ReadonlySet<string> = new Set<UiToolMode>([
  'present',
  'prompt_user',
  'render_spec',
])

function isInteractiveCall(call: ToolCall): boolean {
  return call.mode !== undefined || INTERACTIVE_TOOL_NAMES.has(call.name)
}

function toolPart(call: IdentifiedToolCall, sourceLine?: string): ToolPart {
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
        ...(sourceLine === undefined ? {} : { text: sourceLine }),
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
  const lineStarts: number[] = []
  const lineEnds: number[] = []
  let lineEnd = 0
  for (const line of lines) {
    lineStarts.push(lineEnd)
    lineEnd = Math.min(lineEnd + line.length + 1, content.length)
    lineEnds.push(lineEnd)
  }

  // A progress row shows its source line itself, so that line leaves the
  // Markdown text. Interactive blocks keep their line as ordinary text.
  const replacedLines = new Set<number>()
  const positioned = identified.map((call, order) => {
    const hasLine =
      Number.isInteger(call.lineIndex) &&
      call.lineIndex >= 0 &&
      call.lineIndex < lines.length &&
      Boolean(lines[call.lineIndex]?.trim())

    if (typeof call.contentOffset === 'number' && Number.isFinite(call.contentOffset)) {
      const position = Math.min(Math.max(call.contentOffset, 0), content.length)
      return { call, position, end: position, order, sourceLine: undefined }
    }
    if (hasLine && !isInteractiveCall(call) && !replacedLines.has(call.lineIndex)) {
      const sourceLine = lines[call.lineIndex]
      replacedLines.add(call.lineIndex)
      return {
        call,
        position: lineStarts[call.lineIndex],
        end: lineStarts[call.lineIndex] + sourceLine.length,
        order,
        sourceLine,
      }
    }
    const position = hasLine ? lineEnds[call.lineIndex] : content.length
    return { call, position, end: position, order, sourceLine: undefined }
  })
  positioned.sort((a, b) => a.position - b.position || a.order - b.order)

  const parts: ThreadAssistantMessagePart[] = []
  let cursor = 0
  for (const { call, position, end, sourceLine } of positioned) {
    if (position > cursor) {
      parts.push({ type: 'text', text: content.slice(cursor, position) })
    }
    parts.push(toolPart(call, sourceLine))
    cursor = Math.max(cursor, end)
  }
  if (cursor < content.length) {
    parts.push({ type: 'text', text: content.slice(cursor) })
  }
  return parts
}
