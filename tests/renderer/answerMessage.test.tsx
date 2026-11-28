import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import type { StoredMessage } from '@shared/protocol'
import { MessageItem } from '@renderer/components/MessageItem'
import { answerMessageSummary, buildAnswerPrompt } from '@renderer/answerMessage'

const noop = async (): Promise<void> => undefined

function renderAnswer(content: string): string {
  const message: StoredMessage = {
    id: 'answer-1',
    role: 'user',
    content,
    createdAt: '2026-01-01T00:00:00.000Z',
    status: 'complete',
  }
  return renderToStaticMarkup(<MessageItem message={message} onCopy={noop} />)
}

describe('answer messages', () => {
  it('builds a compact button answer prompt', () => {
    expect(buildAnswerPrompt('present-1', 'continue')).toBe(
      '⟨answer⟩{"tool":"present","id":"present-1","value":"continue"}',
    )
  })

  it('keeps every field in a form answer prompt', () => {
    const value = { city: 'Paris', seats: 2, updates: true }

    expect(buildAnswerPrompt('present-2', value)).toBe(
      '⟨answer⟩{"tool":"present","id":"present-2","value":{"city":"Paris","seats":2,"updates":true}}',
    )
  })

  it('shows a readable button answer instead of the marker and JSON', () => {
    const html = renderAnswer(buildAnswerPrompt('present-1', 'continue'))

    expect(html).toContain('Answered: continue')
    expect(html).not.toContain('⟨answer⟩')
    expect(html).not.toContain('present-1')
    expect(html).not.toContain('{&quot;tool&quot;')
  })

  it('shows every field in a readable form answer', () => {
    const html = renderAnswer(
      buildAnswerPrompt('present-2', { city: 'Paris', seats: 2, updates: true }),
    )

    expect(html).toContain('Answered: city: Paris · seats: 2 · updates: true')
    expect(html).not.toContain('⟨answer⟩')
    expect(html).not.toContain('present-2')
  })

  it('leaves ordinary user messages unchanged', () => {
    expect(answerMessageSummary('hello')).toBeUndefined()
    expect(answerMessageSummary('⟨answer⟩not-json')).toBeUndefined()
  })
})
