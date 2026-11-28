const ANSWER_MARKER = '⟨answer⟩'

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function displayValue(value: unknown): string {
  if (typeof value === 'string') return value
  if (typeof value === 'number' || typeof value === 'boolean') return String(value)
  if (Array.isArray(value)) return value.map(displayValue).join(', ')
  if (isRecord(value)) {
    return Object.entries(value)
      .map(([key, entry]) => `${key}: ${displayValue(entry)}`)
      .join(' · ')
  }
  return value === null ? 'none' : ''
}

export function buildAnswerPrompt(toolCallId: string, value: unknown): string {
  const payload = {
    tool: 'present',
    id: toolCallId,
    value: value === undefined ? null : value,
  }
  return `${ANSWER_MARKER}${JSON.stringify(payload)}`
}

function parseAnswerMessage(content: string): { id: string; value: unknown } | undefined {
  if (!content.startsWith(ANSWER_MARKER)) return undefined
  try {
    const payload: unknown = JSON.parse(content.slice(ANSWER_MARKER.length))
    if (
      !isRecord(payload) ||
      payload.tool !== 'present' ||
      typeof payload.id !== 'string' ||
      !Object.prototype.hasOwnProperty.call(payload, 'value')
    ) {
      return undefined
    }
    return { id: payload.id, value: payload.value }
  } catch {
    return undefined
  }
}

export function answerMessageToolId(content: string): string | undefined {
  return parseAnswerMessage(content)?.id
}

export function answerMessageSummary(content: string): string | undefined {
  const answer = parseAnswerMessage(content)
  return answer ? `Answered: ${displayValue(answer.value)}` : undefined
}
