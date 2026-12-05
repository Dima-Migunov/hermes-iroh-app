import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import { Composer } from '@renderer/components/Composer'

const send = async (): Promise<boolean> => true
const stop = (): void => undefined

function render(generating = false, disabled = false): string {
  return renderToStaticMarkup(
    <Composer disabled={disabled} generating={generating} onSend={send} onStop={stop} />,
  )
}

function fieldContainsButton(html: string): boolean {
  const fieldStart = html.indexOf('class="composer-field"')
  const actionsStart = html.indexOf('class="composer-actions"', fieldStart)
  const buttonStart = html.indexOf('composer-send-button')
  return fieldStart !== -1 && actionsStart !== -1 && buttonStart > fieldStart && buttonStart < actionsStart
}

function buttonMarkup(html: string): string {
  const start = html.indexOf('composer-send-button')
  const buttonStart = html.lastIndexOf('<button', start)
  const buttonEnd = html.indexOf('</button>', start)
  return html.slice(buttonStart, buttonEnd)
}

function textareaMarkup(html: string): string {
  const textareaStart = html.indexOf('<textarea')
  const textareaEnd = html.indexOf('</textarea>', textareaStart)
  return html.slice(textareaStart, textareaEnd)
}

describe('Composer send action', () => {
  it('renders an arrow button inside the message field', () => {
    const html = render()

    expect(html).toContain('>↑</button>')
    expect(html).toContain('aria-label="Send"')
    expect(html).toContain('title="Send"')
    expect(html).not.toContain('>Send</button>')
    expect(fieldContainsButton(html)).toBe(true)
  })

  it('replaces the arrow with a stop icon inside the field while generating', () => {
    const html = render(true)

    expect(html).toContain('composer-stop-icon')
    expect(html).toContain('<rect')
    expect(html).not.toContain('>■</button>')
    expect(html).not.toContain('>Stop</button>')
    expect(html).toContain('aria-label="Stop"')
    expect(html).toContain('title="Stop"')
    expect(fieldContainsButton(html)).toBe(true)
  })
})

describe('Composer primary action availability', () => {
  it('stays enabled with the same submit type when the field is empty', () => {
    const html = render()

    expect(buttonMarkup(html)).not.toContain('disabled')
    expect(buttonMarkup(html)).toContain('type="submit"')
  })

  it('stays enabled while the composer is otherwise unavailable', () => {
    const html = render(false, true)

    expect(buttonMarkup(html)).not.toContain('disabled')
  })
})

describe('Composer message field', () => {
  it('stays enabled and focusable while a prompt is generating', () => {
    const html = render(true)

    expect(textareaMarkup(html)).not.toContain('disabled')
    expect(html).toContain('placeholder="Ask the agent…"')
  })

  it('is disabled only when there is no active session', () => {
    const html = render(false, true)

    expect(textareaMarkup(html)).toContain('disabled')
    expect(html).toContain('placeholder="Waiting for a session…"')
  })
})

describe('Composer generation glow', () => {
  it('marks the composer while a prompt is in flight', () => {
    const html = render(true)

    expect(html).toContain('composer composer--generating')
  })

  it('leaves the composer unlit when idle', () => {
    const html = render(false)

    expect(html).not.toContain('composer--generating')
  })
})
