import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { StoredMessage, ToolCall } from 'hermes-app-common'
import { MessageItem } from '@renderer/components/MessageItem'
import { createGenerativeToolkit } from '@renderer/generativeUi'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const noop = async (): Promise<void> => undefined
const { toolkit } = createGenerativeToolkit({
  respond: async () => true,
  recordResult: () => undefined,
})

let root: Root | null = null
let container: HTMLDivElement | null = null

function call(overrides: Partial<ToolCall> = {}): ToolCall {
  return {
    id: 'call-1',
    name: 'search',
    arguments: { query: 'find the docs' },
    truncated: false,
    lineIndex: 1,
    ...overrides,
  }
}

function message(overrides: Partial<StoredMessage> = {}): StoredMessage {
  return {
    id: 'message-1',
    role: 'assistant',
    content: 'first line\nsearching the docs\nlast line',
    createdAt: '2026-01-01T00:00:00.000Z',
    status: 'complete',
    toolCalls: [call()],
    ...overrides,
  }
}

function render(value: StoredMessage): void {
  if (!root) {
    container = document.createElement('div')
    document.body.append(container)
    root = createRoot(container)
  }
  act(() => {
    root?.render(
      <div className="transcript-shell">
        <ol className="message-list">
          <MessageItem key={value.id} message={value} toolkit={toolkit} onCopy={noop} />
        </ol>
      </div>,
    )
  })
}

function rows(): HTMLButtonElement[] {
  return [...container!.querySelectorAll<HTMLButtonElement>('.tool-progress__row')]
}

function row(index = 0): HTMLButtonElement {
  const value = rows()[index]
  if (!value) throw new Error(`missing tool row ${index}`)
  return value
}

function tooltip(): HTMLElement | null {
  return container!.querySelector<HTMLElement>('.tool-progress__tooltip')
}

function pointerOver(target: Element, pointerType = 'mouse'): void {
  act(() => {
    target.dispatchEvent(new PointerEvent('pointerover', { bubbles: true, pointerType }))
  })
}

function pointerOut(target: Element, pointerType = 'mouse'): void {
  act(() => {
    target.dispatchEvent(
      new PointerEvent('pointerout', {
        bubbles: true,
        pointerType,
        relatedTarget: document.body,
      }),
    )
  })
}

function rect(top: number, bottom: number, left: number, right: number): DOMRect {
  return {
    top,
    bottom,
    left,
    right,
    width: right - left,
    height: bottom - top,
    x: left,
    y: top,
    toJSON: () => ({}),
  } as DOMRect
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

describe('MessageItem tool progress rows', () => {
  it('renders mixed content as Markdown groups around the exact progress line', () => {
    render(message())

    expect(rows()).toHaveLength(1)
    expect(row().textContent).toBe('searching the docs')
    expect(container!.querySelectorAll('.markdown')).toHaveLength(2)
    expect(container!.textContent).toContain('first line')
    expect(container!.textContent).toContain('last line')
    expect(container!.textContent?.match(/searching the docs/g)).toHaveLength(1)
    expect(tooltip()).toBeNull()
  })

  it('keeps the ordinary Markdown path when no call is usable', () => {
    render(message({ toolCalls: [call({ lineIndex: 8 })] }))

    expect(rows()).toHaveLength(0)
    expect(container!.querySelectorAll('.markdown')).toHaveLength(1)
    expect(container!.textContent).toContain('searching the docs')
  })

  it('keeps the ordinary Markdown path for history without tool calls', () => {
    render(message({ toolCalls: undefined }))

    expect(rows()).toHaveLength(0)
    expect(container!.querySelectorAll('.markdown')).toHaveLength(1)
  })

  it('shows a row only after the line it points at arrives', () => {
    render(message({ content: '', toolCalls: [call({ lineIndex: 0 })] }))
    expect(rows()).toHaveLength(0)

    render(message({ content: 'searching now\n', toolCalls: [call({ lineIndex: 0 })] }))
    expect(rows()).toHaveLength(1)
    expect(row().textContent).toBe('searching now')
  })

  it('does not treat tool calls on user messages as progress rows', () => {
    render(message({ role: 'user' }))

    expect(rows()).toHaveLength(0)
  })

  it('renders present without a progress row while ordinary tools keep their tooltip', () => {
    render(
      message({
        content: 'presenting a block\nsearching the docs',
        toolCalls: [
          call({
            id: 'present-1',
            name: 'present',
            arguments: { _type: 'Text', value: 'Interactive content' },
            lineIndex: 0,
          }),
          call({ id: 'search-1', name: 'search', lineIndex: 1 }),
        ],
      }),
    )

    expect(container!.querySelector('.generative-ui')?.textContent).toContain(
      'Interactive content',
    )
    expect(rows()).toHaveLength(1)
    expect(row().textContent).toBe('searching the docs')
    act(() => {
      row().click()
    })
    expect(tooltip()?.textContent).toContain('search')
    expect(tooltip()?.textContent).not.toContain('present')
  })
})

describe('MessageItem tool tooltip interaction', () => {
  it('shows the tool name and complete arguments on hover and hides on leave', () => {
    render(message())

    pointerOver(row())
    expect(tooltip()).not.toBeNull()
    expect(tooltip()?.textContent).toContain('search')
    expect(tooltip()?.textContent).toContain('find the docs')
    expect(tooltip()?.getAttribute('aria-hidden')).toBe('true')

    pointerOut(row())
    expect(tooltip()).toBeNull()
  })

  it('opens on keyboard focus and closes on blur', () => {
    render(message())

    act(() => {
      row().focus()
    })
    expect(tooltip()).not.toBeNull()

    act(() => {
      row().blur()
    })
    expect(tooltip()).toBeNull()
  })

  it('opens on touch activation without hover', () => {
    render(message())

    pointerOver(row(), 'touch')
    expect(tooltip()).toBeNull()

    act(() => {
      row().click()
    })
    expect(tooltip()).not.toBeNull()
  })

  it('dismisses on Escape and on transcript scroll', () => {
    render(message())

    act(() => {
      row().focus()
    })
    act(() => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    })
    expect(tooltip()).toBeNull()

    act(() => {
      row().focus()
    })
    act(() => {
      container!
        .querySelector('.transcript-shell')!
        .dispatchEvent(new Event('scroll', { bubbles: false }))
    })
    expect(tooltip()).toBeNull()
  })

  it('keeps only one tooltip open across several rows', () => {
    render(
      message({
        content: 'first row\nsecond row',
        toolCalls: [
          call({ id: 'call-1', lineIndex: 0, arguments: { query: 'first query' } }),
          call({ id: 'call-2', lineIndex: 1, arguments: { query: 'second query' } }),
        ],
      }),
    )

    act(() => {
      row(0).click()
    })
    expect(tooltip()?.textContent).toContain('first query')

    act(() => {
      row(1).focus()
    })
    expect(container!.querySelectorAll('.tool-progress__tooltip')).toHaveLength(1)
    expect(tooltip()?.textContent).toContain('second query')
    expect(tooltip()?.textContent).not.toContain('first query')
  })

  it('exposes the tool name and full arguments as the accessible description', () => {
    render(message())

    const describedBy = row().getAttribute('aria-describedby')
    expect(describedBy).toBeTruthy()
    const description = container!.ownerDocument.getElementById(describedBy!)
    expect(description?.textContent).toContain('search')
    expect(description?.textContent).toContain('find the docs')
  })

  it('keeps the tooltip height bound after repeated layout measurements', () => {
    render(message())
    const shell = container!.querySelector<HTMLElement>('.transcript-shell')!
    const viewport = rect(0, 800, 64, 1064)
    vi.spyOn(shell, 'getBoundingClientRect').mockReturnValue(viewport)
    vi.spyOn(row(), 'getBoundingClientRect').mockReturnValue(rect(700, 720, 900, 1000))
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(480)
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(160)

    act(() => {
      row().click()
    })
    expect(tooltip()?.style.maxHeight).toBe('400px')

    act(() => {
      window.dispatchEvent(new Event('resize'))
    })
    expect(tooltip()?.style.maxHeight).toBe('400px')
  })

  it('opens above the row when there is room above', () => {
    render(message())
    const shell = container!.querySelector<HTMLElement>('.transcript-shell')!
    vi.spyOn(shell, 'getBoundingClientRect').mockReturnValue(rect(0, 800, 64, 1064))
    vi.spyOn(row(), 'getBoundingClientRect').mockReturnValue(rect(400, 420, 900, 1000))
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(480)
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(160)

    act(() => {
      row().click()
    })

    expect(tooltip()?.dataset.placement).toBe('above')
    expect(tooltip()?.style.top).toBe('234px')
  })

  it('reclamps an open tooltip when the visible chat becomes narrow and short', () => {
    render(message())
    const shell = container!.querySelector<HTMLElement>('.transcript-shell')!
    let viewport = rect(0, 800, 64, 1064)
    let rowRect = rect(700, 720, 900, 1000)
    vi.spyOn(shell, 'getBoundingClientRect').mockImplementation(() => viewport)
    vi.spyOn(row(), 'getBoundingClientRect').mockImplementation(() => rowRect)
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockImplementation(function (
      this: HTMLElement,
    ) {
      const limit = Number.parseFloat(this.style.maxWidth)
      return Number.isFinite(limit) ? Math.min(480, limit) : 480
    })
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(160)

    act(() => {
      row().click()
    })
    expect(tooltip()?.style.maxWidth).toBe('480px')

    viewport = rect(0, 300, 64, 360)
    rowRect = rect(250, 270, 300, 340)
    act(() => {
      window.dispatchEvent(new Event('resize'))
    })

    expect(tooltip()?.style.maxWidth).toBe('272px')
    expect(tooltip()?.style.left).toBe('76px')
    expect(tooltip()?.style.maxHeight).toBe('150px')
    expect(tooltip()?.style.top).toBe('94px')
    expect(tooltip()?.dataset.placement).toBe('above')
  })

  it('renders argument markup as literal text', () => {
    render(
      message({
        content: 'running\n',
        toolCalls: [
          call({
            lineIndex: 0,
            arguments: { body: '<script>window.__pwned = true</script>' },
          }),
        ],
      }),
    )

    act(() => {
      row().click()
    })

    expect(tooltip()?.textContent).toContain('<script>window.__pwned = true</script>')
    expect(container!.innerHTML).not.toContain('<script')
  })

  it('shows the truncation note only when the call is marked truncated', () => {
    render(message({ content: 'running\n', toolCalls: [call({ lineIndex: 0 })] }))
    act(() => {
      row().click()
    })
    expect(tooltip()?.textContent).not.toContain('truncated')

    render(
      message({
        id: 'message-2',
        content: 'running\n',
        toolCalls: [call({ lineIndex: 0, truncated: true })],
      }),
    )
    expect(tooltip()).toBeNull()
    act(() => {
      row().click()
    })
    expect(tooltip()?.textContent).toContain('The server truncated these arguments.')
  })
})
