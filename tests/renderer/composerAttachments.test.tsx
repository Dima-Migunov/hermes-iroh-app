import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Composer } from '@renderer/components/Composer'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

let root: Root | null = null
let container: HTMLDivElement | null = null

function mount(): void {
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
  act(() =>
    root?.render(
      <Composer
        disabled={false}
        generating={false}
        onSend={async () => true}
        onStop={() => undefined}
      />,
    ),
  )
}

afterEach(() => {
  act(() => root?.unmount())
  container?.remove()
  root = null
  container = null
})

function textarea(): HTMLTextAreaElement {
  return container!.querySelector('textarea') as HTMLTextAreaElement
}

function fileInput(): HTMLInputElement {
  return container!.querySelector('input[type="file"]') as HTMLInputElement
}

function pendingNames(): string[] {
  return Array.from(container!.querySelectorAll('.pending-attachment-name')).map(
    (name) => name.textContent ?? '',
  )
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

async function selectFiles(files: File[], expectedCount = files.length): Promise<void> {
  const input = fileInput()
  Object.defineProperty(input, 'files', { configurable: true, value: files })
  act(() => {
    input.dispatchEvent(new Event('change', { bubbles: true }))
  })
  // Files are read one-by-one through async FileReader events, so poll for the
  // final state instead of assuming a fixed delay is enough on slow CI runners.
  const deadline = Date.now() + 5000
  while (pendingNames().length !== expectedCount && Date.now() < deadline) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 10))
    })
  }
}

describe('Composer attach control', () => {
  it('renders a hidden multiple file input and an attach button', () => {
    mount()

    const input = fileInput()
    expect(input.multiple).toBe(true)
    expect(input.hidden).toBe(true)

    const button = container!.querySelector(
      'button[aria-label="Attach files"]',
    ) as HTMLButtonElement
    expect(button.title).toBe('Attach files')
    expect(container!.querySelector('.composer-field .composer-attach-button')).toBe(button)
    expect(button.textContent?.trim()).toBe('')
    expect(button.querySelector('svg')).not.toBeNull()

    const click = vi.spyOn(input, 'click').mockImplementation(() => undefined)
    act(() => button.click())
    expect(click).toHaveBeenCalledTimes(1)
  })

  it('appends a selected file without changing the text draft', async () => {
    mount()
    type('keep this draft')

    await selectFiles([new File(['hello'], 'notes.txt', { type: 'text/plain' })])

    expect(pendingNames()).toEqual(['notes.txt'])
    expect(textarea().value).toBe('keep this draft')
  })

  it('appends multiple selected files in order', async () => {
    mount()

    await selectFiles([
      new File(['one'], 'one.txt', { type: 'text/plain' }),
      new File(['two'], 'two.txt', { type: 'text/plain' }),
    ])

    expect(pendingNames()).toEqual(['one.txt', 'two.txt'])
  })

  it('keeps valid files, reports a rejected empty file, and preserves the draft', async () => {
    mount()
    type('draft stays')

    await selectFiles(
      [
        new File(['ok'], 'ok.txt', { type: 'text/plain' }),
        new File([], 'empty.txt', { type: 'text/plain' }),
      ],
      1,
    )

    expect(pendingNames()).toEqual(['ok.txt'])
    expect(container!.querySelector('[role="alert"]')?.textContent).toMatch(/empty/i)
    expect(textarea().value).toBe('draft stays')
  })

  it('rejects an eleventh file and keeps the first ten', async () => {
    mount()

    await selectFiles(
      Array.from(
        { length: 11 },
        (_, index) => new File(['x'], `file-${index}.txt`, { type: 'text/plain' }),
      ),
      10,
    )

    expect(pendingNames()).toHaveLength(10)
    expect(container!.querySelector('[role="alert"]')?.textContent).toMatch(/10 files/i)
  })
})
