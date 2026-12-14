import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import type { StoredMessage } from 'hermes-app-common'
import { MessageItem } from '@renderer/components/MessageItem'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const noop = async (): Promise<void> => undefined

function render(
  content: string,
  overrides: Partial<StoredMessage> = {},
): string {
  const message: StoredMessage = {
    id: 'message-1',
    role: 'assistant',
    content,
    createdAt: '2026-01-01T00:00:00.000Z',
    status: 'complete',
    ...overrides,
  }
  return renderToStaticMarkup(<MessageItem message={message} onCopy={noop} />)
}

describe('MessageItem markdown rendering', () => {
  it('renders fenced code with syntax highlighting classes', () => {
    const html = render('```ts\nconst value: number = 1\n```')
    const text = html.replace(/<[^>]+>/g, '')

    expect(html).toContain('<pre class="markdown-code-block">')
    expect(html).toContain('<code')
    expect(html).toMatch(/hljs/)
    expect(html).toContain('language-ts')
    expect(text).toContain('const value: number = 1')
  })

  it.each(['assistant', 'user'] as const)(
    'does not emit executable markup for embedded HTML in %s messages',
    (role) => {
      const html = render(
        'before\n\n<script>window.__pwned = true</script>\n\n[link](javascript:alert(1))\n\nafter',
        { role },
      )

      expect(html).not.toContain('<script')
      expect(html.toLowerCase()).not.toContain('javascript:')
      expect(html).toContain('before')
      expect(html).toContain('after')
    },
  )

  it('renders Markdown in user messages', () => {
    const html = render('**bold** and `code`', { role: 'user' })

    expect(html).toContain('<strong>bold</strong>')
    expect(html).toContain('<code>code</code>')
    expect(html).not.toContain('**bold**')
  })

  it.each(['user', 'assistant'] as const)(
    'preserves single line breaks in %s messages',
    (role) => {
      const html = render('first line\nsecond line', { role })

      expect(html).toMatch(/first line<br\/?>\s*second line/)
    },
  )

  it('offers answer copying only for completed assistant messages', () => {
    expect(render('done')).toContain('Copy answer')
    expect(render('partial', { status: 'streaming' })).not.toContain('Copy answer')
    expect(render('failed', { status: 'failed' })).not.toContain('Copy answer')
  })
})

describe('MessageItem narrow content', () => {
  it('preserves long unbroken content for local wrapping instead of truncating it', () => {
    const token = `unbroken-${'x'.repeat(512)}`
    const html = render(token, { role: 'user' })

    expect(html).toContain(token)
    expect(html).not.toContain('…')
  })

  it('renders fenced code inside a bounded code block', () => {
    const code = `const path = "${'x'.repeat(256)}"`
    const host = document.createElement('div')
    host.innerHTML = render(`\`\`\`ts\n${code}\n\`\`\``)

    const block = host.querySelector('.markdown-code-block')
    expect(block?.tagName).toBe('PRE')
    expect(block?.querySelector('code')?.textContent).toContain(code)
    expect(block?.querySelector('code')?.className).toContain('language-ts')
  })

  it('wraps Markdown tables in a dedicated horizontal overflow container', () => {
    const host = document.createElement('div')
    host.innerHTML = render('| Name | Value |\n| --- | --- |\n| row | data |')

    const table = host.querySelector('.markdown-table-wrap > table')
    expect(table).not.toBeNull()
    expect(table?.textContent).toContain('Name')
    expect(table?.textContent).toContain('row')
  })

  it('copies the original Markdown rather than rendered or truncated text', async () => {
    const content = `**bold** and \`inline\`\n\n| Name | Value |\n| --- | --- |\n| row | ${'x'.repeat(128)} |`
    const onCopy = vi.fn(async (_text: string): Promise<void> => undefined)
    const container = document.createElement('div')
    document.body.append(container)
    const root = createRoot(container)

    try {
      await act(async () => {
        root.render(<MessageItem message={{
          id: 'message-raw-copy',
          role: 'assistant',
          content,
          createdAt: '2026-01-01T00:00:00.000Z',
          status: 'complete',
        }} onCopy={onCopy} />)
      })
      const button = container.querySelector<HTMLButtonElement>('.copy-button')
      expect(button?.textContent).toBe('Copy answer')
      await act(async () => {
        button?.dispatchEvent(new MouseEvent('click', { bubbles: true }))
        await Promise.resolve()
      })

      expect(onCopy).toHaveBeenCalledExactlyOnceWith(content)
      expect(button?.textContent).toBe('Copied')
    } finally {
      await act(async () => root.unmount())
      container.remove()
    }
  })
})
