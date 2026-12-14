import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { StoredMessage, ToolCall } from 'hermes-app-common'
import { MessageItem } from '@renderer/components/MessageItem'
import { createGenerativeLibrary, createGenerativeToolkit } from '@renderer/generativeUi'
import { z } from 'zod'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const noop = async (): Promise<void> => undefined
const { toolkit } = createGenerativeToolkit({
  respond: async () => true,
  recordResult: () => undefined,
})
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
    root?.render(<MessageItem message={message} toolkit={toolkit} onCopy={noop} />)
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
    expect(container!.querySelector('.generative-ui__field-label')?.textContent).toBe('City')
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
        { _type: 'UnknownThing', title: 'nope' },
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

  it('renders a prompt_user card as static text after an answer', () => {
    const call: ToolCall = {
      id: 'prompt-1',
      name: 'prompt_user',
      mode: 'prompt_user',
      arguments: {
        question: 'Continue?',
        components: [
          { _type: 'Button', label: 'Yes', _action: { type: 'answer', value: 'Yes' } },
        ],
      },
      lineIndex: -1,
      result: { value: 'Yes' },
    }
    const message: StoredMessage = {
      id: 'assistant-1',
      role: 'assistant',
      content: '',
      createdAt: '2026-01-01T00:00:00.000Z',
      status: 'complete',
      toolCalls: [call],
    }
    if (!root) {
      container = document.createElement('div')
      document.body.append(container)
      root = createRoot(container)
    }
    act(() => {
      root?.render(<MessageItem message={message} toolkit={toolkit} onCopy={noop} />)
    })

    expect(container!.querySelector('.generative-ui')?.textContent).toContain('Continue?')
    expect(container!.querySelector('[data-aui="static-prompt"]')).not.toBeNull()
    expect(container!.textContent).toContain('Answered: Yes')
    expect(container!.querySelector('button[data-aui="button"]')).toBeNull()
  })

  it('answers a live prompt form that uses the resume action', async () => {
    const respond = vi.fn(async () => true)
    const { toolkit: liveToolkit } = createGenerativeToolkit({
      respond,
      recordResult: () => undefined,
    })
    const message: StoredMessage = {
      id: 'assistant-1',
      role: 'assistant',
      content: '',
      createdAt: '2026-01-01T00:00:00.000Z',
      status: 'streaming',
      toolCalls: [
        {
          id: 'prompt-1',
          name: 'prompt_user',
          mode: 'prompt_user',
          arguments: {
            question: 'Which update?',
            components: [
              {
                _type: 'Form',
                _action: { type: 'resume' },
                children: [
                  {
                    _type: 'RadioGroup',
                    label: 'Scope',
                    name: 'scope',
                    defaultValue: 'os',
                    options: [
                      { label: 'OS', value: 'os' },
                      { label: 'Hermes', value: 'hermes' },
                    ],
                  },
                  {
                    _type: 'RadioGroup',
                    label: 'Reboot',
                    name: 'reboot',
                    defaultValue: 'report',
                    options: [
                      { label: 'Report only', value: 'report' },
                      { label: 'Reboot now', value: 'now' },
                    ],
                  },
                  { _type: 'Button', label: 'Go', submit: true },
                ],
              },
            ],
          },
          lineIndex: -1,
        },
      ],
    }
    if (!root) {
      container = document.createElement('div')
      document.body.append(container)
      root = createRoot(container)
    }
    act(() => {
      root?.render(
        <MessageItem message={message} pendingUiIds={new Set(['prompt-1'])} toolkit={liveToolkit} onCopy={noop} />,
      )
    })

    expect(container!.textContent).not.toContain('no longer available')
    const form = container!.querySelector('form[data-aui="form"]')!
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })

    expect(respond).toHaveBeenCalledWith('prompt-1', 'answer', {
      value: { scope: 'os', reboot: 'report' },
    })
  })

  it('answers two pending prompts independently and resets a reused id in a later run', async () => {
    const respond = vi.fn(async () => true)
    const { toolkit: liveToolkit } = createGenerativeToolkit({
      respond,
      recordResult: () => undefined,
    })
    const prompt = (id: string, question: string): ToolCall => ({
      id,
      name: 'prompt_user',
      mode: 'prompt_user',
      arguments: {
        question,
        components: [
          {
            _type: 'Form',
            _action: { type: 'answer' },
            children: [{ _type: 'Button', label: 'Send', submit: true }],
          },
        ],
      },
      lineIndex: -1,
    })
    const message: StoredMessage = {
      id: 'assistant-1',
      role: 'assistant',
      content: '',
      createdAt: '2026-01-01T00:00:00.000Z',
      status: 'streaming',
      toolCalls: [prompt('prompt-1', 'First?'), prompt('prompt-2', 'Second?')],
    }
    if (!root) {
      container = document.createElement('div')
      document.body.append(container)
      root = createRoot(container)
    }
    const render = (pending: string[]): void => {
      act(() => {
        root?.render(
          <MessageItem
            message={message}
            pendingUiIds={new Set(pending)}
            toolkit={liveToolkit}
            onCopy={noop}
          />,
        )
      })
    }
    render(['prompt-1', 'prompt-2'])

    const first = container!.querySelectorAll('form[data-aui="form"]')[0]!
    await act(async () => {
      first.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })
    expect(respond).toHaveBeenCalledWith('prompt-1', 'answer', { value: {} })

    const second = container!.querySelectorAll('form[data-aui="form"]')[1]!
    await act(async () => {
      second.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })
    expect(respond).toHaveBeenCalledWith('prompt-2', 'answer', { value: {} })

    // The run ended and a later run reuses the first id: it is answerable again.
    render([])
    render(['prompt-1'])
    const reused = container!.querySelector('form[data-aui="form"]')!
    await act(async () => {
      reused.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })
    expect(respond).toHaveBeenCalledTimes(3)
    expect(respond).toHaveBeenLastCalledWith('prompt-1', 'answer', { value: {} })
  })

  it('keeps a failed send pending and retries the same correlation ids', async () => {
    const respond = vi
      .fn<(toolCallId: string, type: string, payload: Record<string, unknown>) => Promise<boolean>>()
      .mockRejectedValueOnce(new Error('connection dropped'))
      .mockResolvedValueOnce(true)
    const onRespondError = vi.fn()
    const { toolkit: retryToolkit } = createGenerativeToolkit({
      respond,
      recordResult: () => undefined,
      onRespondError,
    })
    const message: StoredMessage = {
      id: 'assistant-1',
      role: 'assistant',
      content: '',
      createdAt: '2026-01-01T00:00:00.000Z',
      status: 'streaming',
      toolCalls: [
        {
          id: 'prompt-1',
          name: 'prompt_user',
          mode: 'prompt_user',
          arguments: {
            question: 'Retry?',
            components: [
              {
                _type: 'Form',
                _action: { type: 'answer' },
                children: [{ _type: 'Button', label: 'Send', submit: true }],
              },
            ],
          },
          lineIndex: -1,
        },
      ],
    }
    if (!root) {
      container = document.createElement('div')
      document.body.append(container)
      root = createRoot(container)
    }
    act(() => {
      root?.render(
        <MessageItem
          message={message}
          pendingUiIds={new Set(['prompt-1'])}
          toolkit={retryToolkit}
          onCopy={noop}
        />,
      )
    })

    const form = container!.querySelector('form[data-aui="form"]')!
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })
    expect(respond).toHaveBeenCalledTimes(1)
    expect(onRespondError).toHaveBeenCalledWith('prompt-1', 'connection dropped')
    expect(container!.querySelector('form[data-aui="form"]')).not.toBeNull()

    await act(async () => {
      container!
        .querySelector('form[data-aui="form"]')!
        .dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })
    expect(respond).toHaveBeenCalledTimes(2)
    expect(respond).toHaveBeenNthCalledWith(2, 'prompt-1', 'answer', { value: {} })
  })

  it('renders a registered custom component and contains an unregistered one', () => {
    const library = createGenerativeLibrary({
      Rating: {
        description: 'A rating value.',
        properties: z.object({ score: z.number() }),
        render: ({ score }) => <strong data-aui="rating">{score}</strong>,
      },
    })
    const { toolkit: customToolkit } = createGenerativeToolkit({
      library,
      respond: async () => true,
      recordResult: () => undefined,
    })
    const message: StoredMessage = {
      id: 'assistant-1',
      role: 'assistant',
      content: '',
      createdAt: '2026-01-01T00:00:00.000Z',
      status: 'complete',
      toolCalls: [
        {
          id: 'present-1',
          name: 'present',
          arguments: {
            components: [
              { _type: 'Rating', score: 5 },
              { _type: 'Unregistered', label: 'gone' },
            ],
          },
          lineIndex: -1,
        },
      ],
    }
    if (!root) {
      container = document.createElement('div')
      document.body.append(container)
      root = createRoot(container)
    }
    act(() => {
      root?.render(
        <MessageItem message={message} toolkit={customToolkit} onCopy={noop} />,
      )
    })

    expect(container!.querySelector('[data-aui="rating"]')?.textContent).toBe('5')
    expect(container!.querySelector('.generative-ui__fallback')?.textContent).toContain(
      'unsupported component',
    )
    expect(container!.textContent).not.toContain('gone')
  })

  it('does not leave an unanswered restored prompt interactive', () => {
    const message: StoredMessage = {
      id: 'assistant-1',
      role: 'assistant',
      content: '',
      createdAt: '2026-01-01T00:00:00.000Z',
      status: 'complete',
      toolCalls: [
        {
          id: 'prompt-1',
          name: 'prompt_user',
          mode: 'prompt_user',
          arguments: {
            question: 'Continue?',
            components: [
              { _type: 'Button', label: 'Yes', _action: { type: 'answer', value: 'Yes' } },
            ],
          },
          lineIndex: -1,
        },
      ],
    }
    if (!root) {
      container = document.createElement('div')
      document.body.append(container)
      root = createRoot(container)
    }
    act(() => {
      root?.render(<MessageItem message={message} toolkit={toolkit} onCopy={noop} />)
    })

    const button = container!.querySelector<HTMLButtonElement>('button[data-aui="button"]')
    expect(button).toBeNull()
    expect(container!.querySelector('[data-aui="static-prompt"]')).not.toBeNull()
    expect(container!.textContent).toContain('Continue?')
    expect(container!.textContent).toContain('Not answered')
  })
})
