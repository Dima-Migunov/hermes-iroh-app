import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Composer } from '@renderer/components/Composer'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

let root: Root | null = null
let container: HTMLDivElement | null = null

function mount(element: React.ReactElement): void {
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
  act(() => root?.render(element))
}

function composer(
  props: Partial<React.ComponentProps<typeof Composer>> = {},
): React.ReactElement {
  return (
    <Composer
      disabled={false}
      generating={false}
      onSend={async () => true}
      onStop={() => undefined}
      {...props}
    />
  )
}

function textarea(): HTMLTextAreaElement {
  return container!.querySelector('textarea') as HTMLTextAreaElement
}

function type(value: string): void {
  const field = textarea()
  const setter = Object.getOwnPropertyDescriptor(
    HTMLTextAreaElement.prototype,
    'value',
  )?.set
  act(() => {
    setter?.call(field, value)
    field.dispatchEvent(new Event('input', { bubbles: true }))
  })
}

async function press(key: string, init: KeyboardEventInit = {}): Promise<void> {
  await act(async () => {
    textarea().dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, ...init }))
    await Promise.resolve()
    await Promise.resolve()
  })
}

async function selectFile(name: string): Promise<void> {
  const input = container!.querySelector('input[type="file"]') as HTMLInputElement
  Object.defineProperty(input, 'files', {
    configurable: true,
    value: [new File(['hello'], name, { type: 'text/plain' })],
  })
  await act(async () => {
    input.dispatchEvent(new Event('change', { bubbles: true }))
    for (let waited = 0; waited < 500; waited += 10) {
      if (container!.querySelector('.pending-attachment-name')) break
      await new Promise((resolve) => setTimeout(resolve, 10))
    }
  })
}

afterEach(() => {
  act(() => root?.unmount())
  container?.remove()
  root = null
  container = null
})

describe('Composer prompt history', () => {
  it('walks older and newer and clears past the newest', async () => {
    const history = vi.fn(async () => ['newest', 'older', 'oldest'])
    mount(composer({ promptHistory: history }))

    await press('ArrowUp')
    expect(history).toHaveBeenCalledTimes(1)
    expect(textarea().value).toBe('newest')

    await press('ArrowUp')
    expect(textarea().value).toBe('older')

    await press('ArrowUp')
    expect(textarea().value).toBe('oldest')

    await press('ArrowUp')
    expect(textarea().value).toBe('oldest')

    await press('ArrowDown')
    expect(textarea().value).toBe('older')

    await press('ArrowDown')
    expect(textarea().value).toBe('newest')

    await press('ArrowDown')
    expect(textarea().value).toBe('')

    await press('ArrowDown')
    expect(textarea().value).toBe('')
    expect(history).toHaveBeenCalledTimes(1)

    await press('ArrowUp')
    expect(history).toHaveBeenCalledTimes(2)
    expect(textarea().value).toBe('newest')
  })

  it('ignores repeated presses while the first read is in flight', async () => {
    let release!: (entries: string[]) => void
    const history = vi.fn(
      () =>
        new Promise<string[]>((resolve) => {
          release = resolve
        }),
    )
    mount(composer({ promptHistory: history }))

    await press('ArrowUp')
    await press('ArrowUp')
    await press('ArrowUp')

    expect(history).toHaveBeenCalledTimes(1)

    await act(async () => {
      release(['recalled'])
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(textarea().value).toBe('recalled')
  })

  it('discards a read that resolves after the draft was edited', async () => {
    let release!: (entries: string[]) => void
    const history = vi.fn(
      () =>
        new Promise<string[]>((resolve) => {
          release = resolve
        }),
    )
    mount(composer({ promptHistory: history }))

    await press('ArrowUp')
    type('edited while loading')

    await act(async () => {
      release(['stale prompt'])
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(textarea().value).toBe('edited while loading')
  })

  it('starts only from an empty draft and leaves existing text alone', async () => {
    const history = vi.fn(async () => ['recalled'])
    mount(composer({ promptHistory: history }))

    type('my draft')
    await press('ArrowUp')
    await press('ArrowDown')

    expect(history).not.toHaveBeenCalled()
    expect(textarea().value).toBe('my draft')
  })

  it('starts only without pending attachments and keeps them', async () => {
    const history = vi.fn(async () => ['recalled'])
    mount(composer({ promptHistory: history }))
    await selectFile('notes.txt')

    await press('ArrowUp')

    expect(history).not.toHaveBeenCalled()
    expect(textarea().value).toBe('')
    expect(container!.querySelector('.pending-attachment-name')?.textContent).toBe(
      'notes.txt',
    )
  })

  it('ends navigation when a recalled prompt is edited', async () => {
    const history = vi.fn(async () => ['recalled', 'older'])
    mount(composer({ promptHistory: history }))

    await press('ArrowUp')
    expect(textarea().value).toBe('recalled')

    type('recalled, edited')
    await press('ArrowUp')
    await press('ArrowDown')

    expect(history).toHaveBeenCalledTimes(1)
    expect(textarea().value).toBe('recalled, edited')
  })

  it('sends a recalled prompt through the normal composer path', async () => {
    const onSend = vi.fn(async () => true)
    const history = vi.fn(async () => ['send me again', 'older'])
    mount(composer({ onSend, promptHistory: history }))

    await press('ArrowUp')
    await press('Enter')

    expect(onSend).toHaveBeenCalledWith('send me again', [])
    expect(textarea().value).toBe('')

    await press('ArrowUp')
    expect(history).toHaveBeenCalledTimes(2)
  })

  it('leaves the composer empty and editable when history is empty', async () => {
    const history = vi.fn(async () => [])
    mount(composer({ promptHistory: history }))

    await press('ArrowUp')

    expect(textarea().value).toBe('')
    type('still editable')
    expect(textarea().value).toBe('still editable')
  })

  it('leaves the composer empty and editable when history is unavailable', async () => {
    const history = vi.fn(async () => {
      throw new Error('history unavailable')
    })
    mount(composer({ promptHistory: history }))

    await press('ArrowUp')

    expect(textarea().value).toBe('')
    type('still editable')
    expect(textarea().value).toBe('still editable')
  })

  it('ignores modifier and IME arrow presses', async () => {
    const history = vi.fn(async () => ['recalled'])
    mount(composer({ promptHistory: history }))

    await press('ArrowUp', { shiftKey: true })
    await press('ArrowUp', { altKey: true })
    await press('ArrowUp', { ctrlKey: true })
    await press('ArrowUp', { metaKey: true })
    await press('ArrowUp', { isComposing: true })

    expect(history).not.toHaveBeenCalled()
    expect(textarea().value).toBe('')
  })

  it('ignores arrows for a disabled composer', async () => {
    const history = vi.fn(async () => ['recalled'])
    mount(composer({ disabled: true, promptHistory: history }))

    await press('ArrowUp')

    expect(history).not.toHaveBeenCalled()
    expect(textarea().value).toBe('')
  })

  it('ignores arrows while a send is in flight', async () => {
    let finish!: (value: boolean) => void
    const onSend = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          finish = resolve
        }),
    )
    const history = vi.fn(async () => ['recalled'])
    mount(composer({ onSend, promptHistory: history }))

    type('send me')
    await press('Enter')
    await press('ArrowUp')

    expect(history).not.toHaveBeenCalled()

    await act(async () => {
      finish(true)
      await Promise.resolve()
      await Promise.resolve()
    })
  })
})
