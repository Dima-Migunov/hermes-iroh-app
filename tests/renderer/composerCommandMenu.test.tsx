import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { SlashCommand } from 'hermes-app-common'
import { Composer } from '@renderer/components/Composer'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const COMMANDS: SlashCommand[] = [
  {
    name: 'model',
    description: 'Switch the active model',
    category: 'core',
    argumentMode: 'options',
    argsHint: '<model>',
    aliases: ['m', 'mdl'],
    subcommands: [],
  },
  {
    name: 'new',
    description: 'Start a new session',
    category: 'core',
    argumentMode: null,
    argsHint: '',
    aliases: [],
    subcommands: [],
  },
]

let root: Root | null = null
let container: HTMLDivElement | null = null

function mount(element: React.ReactElement): void {
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
  act(() => root?.render(element))
}

function textarea(): HTMLTextAreaElement {
  return container!.querySelector('textarea') as HTMLTextAreaElement
}

function menu(): HTMLElement | null {
  return container!.querySelector('[role="listbox"]')
}

function options(): HTMLElement[] {
  return Array.from(container!.querySelectorAll('[role="option"]'))
}

function setValue(value: string): void {
  const field = textarea()
  const setter = Object.getOwnPropertyDescriptor(
    HTMLTextAreaElement.prototype,
    'value',
  )?.set
  setter?.call(field, value)
  field.dispatchEvent(new Event('input', { bubbles: true }))
}

async function type(value: string): Promise<void> {
  await act(async () => {
    setValue(value)
    await Promise.resolve()
    await Promise.resolve()
  })
}

async function press(key: string, init: KeyboardEventInit = {}): Promise<void> {
  await act(async () => {
    textarea().dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, ...init }))
    await Promise.resolve()
  })
}

function mountComposer(
  serverCommands: () => Promise<SlashCommand[]>,
  onSend = vi.fn(async () => true),
) {
  mount(
    <Composer
      disabled={false}
      generating={false}
      onSend={onSend}
      onStop={() => undefined}
      serverCommands={serverCommands}
    />,
  )
  return onSend
}

beforeEach(() => {
  // jsdom has no scrollIntoView; the menu calls it whenever the selection changes.
  HTMLElement.prototype.scrollIntoView = vi.fn()
})

afterEach(() => {
  act(() => root?.unmount())
  container?.remove()
  root = null
  container = null
  delete (HTMLElement.prototype as { scrollIntoView?: unknown }).scrollIntoView
})

describe('Composer slash-command menu', () => {
  it('opens on a leading slash with every command and its details', async () => {
    const serverCommands = vi.fn(async () => COMMANDS)
    mountComposer(serverCommands)
    textarea().focus()

    await type('/')

    expect(serverCommands).toHaveBeenCalledTimes(1)
    expect(options().map((option) => option.textContent)).toEqual([
      '/model<model>Switch the active model',
      '/newStart a new session',
    ])
    const first = options()[0]!
    expect(first.getAttribute('aria-selected')).toBe('true')
    expect(textarea().getAttribute('role')).toBe('combobox')
    expect(textarea().getAttribute('aria-autocomplete')).toBe('list')
    expect(textarea().getAttribute('aria-expanded')).toBe('true')
    expect(textarea().getAttribute('aria-controls')).toBe(menu()!.id)
    expect(textarea().getAttribute('aria-activedescendant')).toBe(first.id)
    expect(document.activeElement).toBe(textarea())
  })

  it('renders a long description in full on the command row', async () => {
    const description =
      'Switch the active model to a configured provider without starting a new session'
    mountComposer(async () => [{ ...COMMANDS[0]!, description }])

    await type('/')

    expect(options()[0]!.textContent).toBe(`/model<model>${description}`)
  })

  it('scrolls the active option into view on arrow moves', async () => {
    const scrolled: Element[] = []
    HTMLElement.prototype.scrollIntoView = vi.fn(function (this: HTMLElement) {
      scrolled.push(this)
    })

    mountComposer(async () => COMMANDS)
    await type('/')
    scrolled.length = 0

    await press('ArrowDown')
    expect(scrolled.at(-1)).toBe(options()[1])
    expect(scrolled).toHaveLength(1)

    await press('ArrowUp')
    expect(scrolled.at(-1)).toBe(options()[0])
  })

  it('filters by name without repeating the probe', async () => {
    const serverCommands = vi.fn(async () => COMMANDS)
    mountComposer(serverCommands)

    await type('/')
    await type('/mo')

    expect(options()).toHaveLength(1)
    expect(options()[0]!.textContent).toContain('/model')
    expect(serverCommands).toHaveBeenCalledTimes(1)
  })

  it('matches an alias to the canonical command', async () => {
    mountComposer(async () => COMMANDS)

    await type('/mdl')

    expect(options().map((option) => option.textContent)).toEqual([
      '/model<model>Switch the active model',
    ])
  })

  it('inserts the selected command on Enter without sending', async () => {
    const onSend = mountComposer(async () => COMMANDS)

    await type('/')
    await press('Enter')

    expect(textarea().value).toBe('/model ')
    expect(menu()).toBeNull()
    expect(onSend).not.toHaveBeenCalled()
    expect(document.activeElement).toBe(textarea())
  })

  it('wraps the selection with the arrow keys and inserts with Tab', async () => {
    mountComposer(async () => COMMANDS)

    await type('/')
    await press('ArrowUp')
    expect(options()[1]!.getAttribute('aria-selected')).toBe('true')

    await press('ArrowDown')
    await press('ArrowDown')
    expect(options()[1]!.getAttribute('aria-selected')).toBe('true')

    await press('Tab')
    expect(textarea().value).toBe('/new ')
  })

  it('closes on Escape without cancelling the response', async () => {
    mountComposer(async () => COMMANDS)
    const globalCancel = vi.fn()
    window.addEventListener('keydown', globalCancel)

    await type('/')
    await press('Escape')

    expect(menu()).toBeNull()
    expect(textarea().value).toBe('/')
    expect(textarea().getAttribute('aria-expanded')).toBe('false')
    expect(globalCancel).not.toHaveBeenCalled()

    window.removeEventListener('keydown', globalCancel)
  })

  it('sends normally when the typed command has no match', async () => {
    const onSend = mountComposer(async () => COMMANDS)

    await type('/zzz')

    expect(menu()).toBeNull()
    await press('Enter')

    expect(onSend).toHaveBeenCalledWith('/zzz', [])
  })

  it('inserts a clicked command', async () => {
    mountComposer(async () => COMMANDS)
    await type('/')

    await act(async () => {
      options()[1]!.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      await Promise.resolve()
    })

    expect(textarea().value).toBe('/new ')
    expect(menu()).toBeNull()
  })

  it('keeps slash text ordinary when the catalog is empty or fails', async () => {
    mountComposer(async () => [])
    await type('/')
    expect(menu()).toBeNull()
    expect(textarea().getAttribute('aria-expanded')).toBe('false')

    act(() => root?.unmount())
    container?.remove()

    const onSend = mountComposer(async () => {
      throw new Error('probe failed')
    })
    await type('/')
    expect(menu()).toBeNull()
    await press('Enter')
    expect(onSend).toHaveBeenCalledWith('/', [])
  })
})
