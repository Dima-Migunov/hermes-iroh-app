import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { StoredMessage, ToolCall } from '@shared/protocol'
import { MessageItem } from '@renderer/components/MessageItem'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const noop = async (): Promise<void> => undefined
let root: Root | null = null
let container: HTMLDivElement | null = null

function renderPresent(
  args: Record<string, unknown>,
  options: {
    truncated?: boolean
    content?: string
    lineIndex?: number
    omitLineIndex?: boolean
  } = {},
): void {
  if (!root) {
    container = document.createElement('div')
    document.body.append(container)
    root = createRoot(container)
  }
  const call: ToolCall = {
    id: 'present-1',
    name: 'present',
    arguments: args,
    truncated: options.truncated ?? false,
    lineIndex: options.omitLineIndex ? -1 : (options.lineIndex ?? 0),
  }
  const message: StoredMessage = {
    id: 'assistant-1',
    role: 'assistant',
    content: options.content ?? 'Presenting a block',
    createdAt: '2026-01-01T00:00:00.000Z',
    status: 'complete',
    toolCalls: [call],
  }
  act(() => {
    root?.render(<MessageItem message={message} onCopy={noop} />)
  })
}

beforeEach(() => {
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    },
  )
})

afterEach(async () => {
  await act(async () => {
    root?.unmount()
  })
  container?.remove()
  root = null
  container = null
  vi.unstubAllGlobals()
})

describe('present generative UI', () => {
  it('renders a card with nested text', () => {
    renderPresent({
      _type: 'Card',
      title: 'Status',
      children: [{ _type: 'Text', value: 'Ready' }],
    })

    const card = container!.querySelector('[data-aui="card"]')
    expect(card?.textContent).toContain('Status')
    expect(card?.textContent).toContain('Ready')
  })

  it('renders the server present wrapper with surrounding content and components', () => {
    renderPresent({
      content: 'Choose an option',
      components: [{ _type: 'Button', label: 'Continue', _action: { type: 'answer' } }],
    })

    expect(container!.querySelector('.generative-ui__fallback')).toBeNull()
    expect(container!.querySelector('.generative-ui')?.textContent).toContain(
      'Choose an option',
    )
    expect(container!.querySelector('.generative-ui button')?.textContent).toBe('Continue')
  })

  it('renders a server wrapper whose components arrive as a JSON string', () => {
    renderPresent({
      components: JSON.stringify([
        {
          _action: { type: 'answer' },
          _type: 'Form',
          children: [
            {
              _type: 'RadioGroup',
              label: 'Идея',
              name: 'idea',
              options: [
                { description: 'Первый вариант', label: 'Первая', value: 'one' },
                { description: 'Второй вариант', label: 'Вторая', value: 'two' },
              ],
              required: true,
            },
            { _type: 'Button', label: 'Показать', submit: true },
          ],
        },
      ]),
    })

    expect(container!.querySelector('.generative-ui__fallback')).toBeNull()
    expect(container!.querySelector('[data-aui="radiogroup"]')).not.toBeNull()
    expect(container!.querySelector('.generative-ui button')?.textContent).toBe('Показать')
  })

  it('renders the plugin lowercase type and props dialect', () => {
    renderPresent({
      content: 'Choose a result',
      components: [
        {
          type: 'card',
          children: [
            {
              type: 'chart',
              props: {
                content: 'Scores',
                data: [{ label: 'A', value: 2 }],
                patch: { series: [1, 2] },
              },
            },
          ],
        },
      ],
    })

    expect(container!.querySelector('.generative-ui__fallback')).toBeNull()
    expect(container!.querySelector('.generative-ui')?.textContent).toContain('Choose a result')
    expect(container!.querySelector('[data-aui="card"]')).not.toBeNull()
    expect(container!.querySelector('svg[data-aui="chart"]')).not.toBeNull()
  })

  it.each([
    ['empty content', { content: '', lineIndex: 0 }],
    ['blank line', { content: '\n', lineIndex: 0 }],
    ['stale line', { content: 'answer', lineIndex: 9 }],
    ['missing line index', { content: 'answer', omitLineIndex: true }],
  ] as const)('renders an unmatched present block for %s', (_label, options) => {
    renderPresent(
      { _type: 'Card', title: 'Still available', children: [{ _type: 'Text', value: 'Yes' }] },
      options,
    )

    expect(container!.querySelector('.generative-ui__fallback')).toBeNull()
    expect(container!.querySelector('[data-aui="card"]')?.textContent).toContain('Still available')
    expect(container!.querySelector('.tool-progress')).toBeNull()
  })

  it('renders a table with columns and rows', () => {
    renderPresent({
      _type: 'Table',
      columns: [{ label: 'Name' }, { label: 'Count' }],
      rows: [['Alpha', 2]],
    })

    const table = container!.querySelector('table[data-aui="table"]')
    expect(table?.querySelector('th')?.textContent).toBe('Name')
    expect(table?.querySelector('td')?.textContent).toBe('Alpha')
  })

  it('renders a chart as an inline SVG', () => {
    renderPresent({
      _type: 'Chart',
      variant: 'bar',
      data: [{ label: 'Monday', value: 4 }],
    })

    expect(container!.querySelector('svg[data-aui="chart"]')).not.toBeNull()
  })

  it('renders a form with named controls and a submit button', () => {
    renderPresent({
      _type: 'Form',
      _action: { type: 'answer' },
      children: [
        { _type: 'Input', name: 'city', label: 'City', placeholder: 'Where?' },
        { _type: 'Button', label: 'Send', submit: true },
      ],
    })

    const form = container!.querySelector('form[data-aui="form"]')
    expect(form?.querySelector('input[name="city"]')).not.toBeNull()
    expect(form?.querySelector('button')?.textContent).toBe('Send')
  })

  it('shows a fallback instead of partial controls for a truncated payload', () => {
    renderPresent(
      { _type: 'Form', children: [{ _type: 'Input', name: 'city' }] },
      { truncated: true },
    )

    expect(container!.querySelector('.generative-ui__fallback')?.textContent).toContain(
      'Interactive block unavailable',
    )
    expect(container!.querySelector('input[name="city"]')).toBeNull()
  })

  it('contains an invalid payload and keeps surrounding text readable', () => {
    renderPresent(
      { _type: 42 },
      { content: 'before\npresenting\nafter', lineIndex: 1 },
    )

    expect(container!.querySelector('.generative-ui__fallback')?.textContent).toContain(
      'Interactive block unavailable',
    )
    expect(container!.textContent).toContain('before')
    expect(container!.textContent).toContain('after')
  })

  it('replaces an unsupported component while rendering its siblings', () => {
    renderPresent({
      _type: 'Card',
      children: [
        { _type: 'Text', value: 'before' },
        { _type: 'Map', center: { lat: 1, lng: 2 } },
        { _type: 'Text', value: 'after' },
      ],
    })

    expect(container!.querySelector('[data-aui="card"]')?.textContent).toContain('before')
    expect(container!.querySelector('[data-aui="card"]')?.textContent).toContain('after')
    expect(container!.querySelector('[data-aui="map"]')).toBeNull()
    expect(container!.querySelector('.generative-ui__fallback')?.textContent).toContain(
      'unsupported component',
    )
  })

  it('does not render an oversized payload', () => {
    renderPresent({ _type: 'Text', value: 'x'.repeat(300_000) })

    expect(container!.querySelector('.generative-ui__fallback')?.textContent).toContain(
      'size or nesting limit',
    )
    expect(container!.querySelector('[data-aui="text"]')).toBeNull()
  })

  it('does not render an excessively nested payload', () => {
    let node: Record<string, unknown> = { _type: 'Text', value: 'too deep' }
    for (let depth = 0; depth < 40; depth += 1) {
      node = { _type: 'Card', children: [node] }
    }
    renderPresent(node)

    expect(container!.querySelector('.generative-ui__fallback')?.textContent).toContain(
      'size or nesting limit',
    )
    expect(container!.querySelector('[data-aui="text"]')).toBeNull()
  })
})
