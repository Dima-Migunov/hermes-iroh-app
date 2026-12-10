import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ModelCatalog } from '@shared/protocol'
import { ModelPicker } from '@renderer/components/ModelPicker'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const catalog: ModelCatalog = {
  providers: [
    {
      slug: 'openai',
      name: 'OpenAI',
      models: ['gpt-5.1', 'gpt-5.1-mini'],
      totalModels: 2,
      isCurrent: true,
    },
    {
      slug: 'anthropic',
      name: 'Anthropic',
      models: ['claude-sonnet', 'claude-opus'],
      totalModels: 2,
      isCurrent: false,
    },
  ],
  currentModel: 'gpt-5.1',
  currentProvider: 'openai',
}

interface PickerOptions {
  open?: boolean
  catalog?: ModelCatalog | null
  loading?: boolean
  error?: string | null
  selecting?: boolean
  compact?: boolean
}

let root: Root | null = null
let container: HTMLDivElement | null = null
let scrollIntoView: ReturnType<typeof vi.fn>

async function flush(): Promise<void> {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
    await new Promise((resolve) => setTimeout(resolve, 0))
  })
}

async function mount(options: PickerOptions = {}) {
  const onClose = vi.fn()
  const onSelect = vi.fn()
  container = document.createElement('div')
  if (options.compact) container.className = 'app app--compact'
  document.body.append(container)
  root = createRoot(container)
  await act(async () => {
    root?.render(
      <ModelPicker
        open={options.open ?? true}
        catalog={options.catalog === undefined ? catalog : options.catalog}
        loading={options.loading ?? false}
        error={options.error ?? null}
        selecting={options.selecting ?? false}
        onClose={onClose}
        onSelect={onSelect}
      />,
    )
  })
  await flush()
  return { onClose, onSelect }
}

function dialog(): HTMLElement | null {
  return document.body.querySelector<HTMLElement>('[data-slot="dialog-content"]')
}

function input(): HTMLInputElement {
  return document.body.querySelector<HTMLInputElement>('[data-slot="command-input"]')!
}

function items(): HTMLElement[] {
  return [...document.body.querySelectorAll<HTMLElement>('[cmdk-item]')]
}

function headings(): string[] {
  return [...document.body.querySelectorAll<HTMLElement>('[cmdk-group-heading]')].map(
    (heading) => heading.textContent ?? '',
  )
}

async function type(query: string): Promise<void> {
  const field = input()
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  await act(async () => {
    setter?.call(field, query)
    field.dispatchEvent(new Event('input', { bubbles: true }))
    await Promise.resolve()
  })
  await flush()
}

async function press(key: string): Promise<void> {
  await act(async () => {
    input().dispatchEvent(
      new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }),
    )
    await Promise.resolve()
  })
  await flush()
}

function selected(): HTMLElement | null {
  return document.body.querySelector<HTMLElement>('[cmdk-item][aria-selected="true"]')
}

beforeEach(() => {
  scrollIntoView = vi.fn()
  Element.prototype.scrollIntoView =
    scrollIntoView as unknown as typeof Element.prototype.scrollIntoView
  vi.stubGlobal('matchMedia', () => ({
    media: '(max-width: 720px)',
    matches: false,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
  }))
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) =>
    window.setTimeout(() => callback(0), 0),
  )
  vi.stubGlobal('cancelAnimationFrame', (id: number) => window.clearTimeout(id))
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    },
  )
})

afterEach(() => {
  act(() => root?.unmount())
  container?.remove()
  root = null
  container = null
  delete (Element.prototype as { scrollIntoView?: unknown }).scrollIntoView
  vi.unstubAllGlobals()
})

describe('ModelPicker', () => {
  it('opens with the search field focused', async () => {
    await mount()

    expect(dialog()).not.toBeNull()
    expect(document.activeElement).toBe(input())
  })

  it('does not draw a focus ring around the search field', async () => {
    await mount()

    const group = document.body.querySelector<HTMLElement>('[data-slot="input-group"]')
    expect(group?.className).not.toMatch(/focus-visible\]:border-ring|focus-visible\]:ring-3/)
  })

  it('shows the in-field clear button only while the search has text', async () => {
    await mount()

    const clear = () => document.body.querySelector<HTMLButtonElement>('[aria-label="Clear search"]')
    expect(clear()).toBeNull()

    await type('gpt')
    expect(clear()).not.toBeNull()
    expect(clear()?.closest('.model-picker-search')).not.toBeNull()

    await act(async () => {
      clear()?.click()
      await Promise.resolve()
    })
    await flush()

    expect(input().value).toBe('')
    expect(clear()).toBeNull()
    expect(document.activeElement).toBe(input())
  })

  it('closes from the compact header cancel button', async () => {
    const { onClose } = await mount()

    const cancel = document.body.querySelector<HTMLButtonElement>('.model-picker-cancel')
    expect(cancel?.textContent).toBe('Cancel')

    await act(async () => {
      cancel?.click()
      await Promise.resolve()
    })

    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('groups models by provider and marks the current model', async () => {
    await mount()

    expect(headings()).toEqual(['OpenAI', 'Anthropic'])
    expect(items().map((item) => item.textContent)).toEqual([
      'gpt-5.1',
      'gpt-5.1-mini',
      'claude-sonnet',
      'claude-opus',
    ])
    expect(
      document.body.querySelector<HTMLElement>('[cmdk-item][data-checked="true"]')
        ?.textContent,
    ).toBe('gpt-5.1')
  })

  it('shows loading, error, empty, and no-results states', async () => {
    await mount({ catalog: null, loading: true })
    expect(document.body.textContent).toContain('Loading models…')
    act(() => root?.unmount())
    container?.remove()

    await mount({ error: 'Unknown model.' })
    expect(document.body.querySelector('[role="alert"]')?.textContent).toBe(
      'Unknown model.',
    )
    act(() => root?.unmount())
    container?.remove()

    await mount({ catalog: { providers: [], currentModel: '', currentProvider: '' } })
    expect(document.body.textContent).toContain('No models available')
    act(() => root?.unmount())
    container?.remove()

    await mount()
    await type('zzz')
    expect(document.body.textContent).toContain('No matching models')
    expect(items()).toHaveLength(0)
  })

  it('filters by model id, provider name, and punctuation-insensitive input', async () => {
    await mount()

    await type('gpt51')
    expect(items().map((item) => item.textContent)).toEqual([
      'gpt-5.1',
      'gpt-5.1-mini',
    ])

    await type('anthropic')
    expect(headings()).toEqual(['Anthropic'])
    expect(items().map((item) => item.textContent)).toEqual([
      'claude-sonnet',
      'claude-opus',
    ])
  })

  it('moves the active row with arrow keys and keeps focus in the search field', async () => {
    await mount()
    expect(selected()?.textContent).toBe('gpt-5.1')

    await press('ArrowDown')
    expect(selected()?.textContent).toBe('gpt-5.1-mini')
    expect(document.activeElement).toBe(input())
    expect(scrollIntoView).toHaveBeenCalled()

    await press('ArrowUp')
    expect(selected()?.textContent).toBe('gpt-5.1')
    expect(document.activeElement).toBe(input())
  })

  it('selects the active row with Enter and closes with Escape', async () => {
    const { onSelect, onClose } = await mount()

    await press('Enter')
    expect(onSelect).toHaveBeenCalledWith('gpt-5.1', 'openai')

    await press('Escape')
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('disables rows while a switch is in flight', async () => {
    await mount({ selecting: true })

    expect(document.body.textContent).toContain('Switching…')
    for (const item of items()) {
      expect(item.getAttribute('aria-disabled')).toBe('true')
    }
  })

  it('keeps the same behavior in the compact layout', async () => {
    await mount({ compact: true })

    expect(dialog()).not.toBeNull()
    expect(document.activeElement).toBe(input())

    await press('ArrowDown')
    expect(selected()?.textContent).toBe('gpt-5.1-mini')

    await type('claude')
    expect(items().map((item) => item.textContent)).toEqual([
      'claude-sonnet',
      'claude-opus',
    ])
  })
})
