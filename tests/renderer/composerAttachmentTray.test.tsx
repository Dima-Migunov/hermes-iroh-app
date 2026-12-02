import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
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

beforeEach(mount)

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

async function selectFiles(files: File[]): Promise<void> {
  const input = container!.querySelector('input[type="file"]') as HTMLInputElement
  Object.defineProperty(input, 'files', { configurable: true, value: files })
  await act(async () => {
    input.dispatchEvent(new Event('change', { bubbles: true }))
    // The FileReader behind the tray resolves asynchronously; wait for the
    // render instead of a fixed delay that flakes under load.
    for (let waited = 0; waited < 500; waited += 10) {
      if (container!.querySelector('.composer-attachments')) break
      await new Promise((resolve) => setTimeout(resolve, 10))
    }
  })
}

function rows(): HTMLLIElement[] {
  return Array.from(container!.querySelectorAll('.pending-attachment'))
}

function names(): string[] {
  return Array.from(container!.querySelectorAll('.pending-attachment-name')).map(
    (name) => name.textContent ?? '',
  )
}

describe('Composer pending attachment tray', () => {
  it('renders an image thumbnail with its name and size', async () => {
    await selectFiles([new File(['abcd'], 'photo.png', { type: 'image/png' })])

    const row = rows()[0]
    const image = row.querySelector('img') as HTMLImageElement

    expect(image.getAttribute('src')).toBe('data:image/png;base64,YWJjZA==')
    expect(image.getAttribute('alt')).toBe('')
    expect(image.getAttribute('width')).toBe('48')
    expect(image.getAttribute('height')).toBe('48')
    expect(row.querySelector('.pending-attachment-chip')).toBeNull()
    expect(names()).toEqual(['photo.png'])
    expect(row.querySelector('.pending-attachment-size')?.textContent).toBe('4 B')
  })

  it('renders a file chip with its name and size', async () => {
    await selectFiles([new File(['hello'], 'notes.txt', { type: 'text/plain' })])

    const row = rows()[0]

    expect(row.querySelector('img')).toBeNull()
    expect(row.querySelector('.pending-attachment-chip')?.textContent).toBe('File')
    expect(names()).toEqual(['notes.txt'])
    expect(row.querySelector('.pending-attachment-size')?.textContent).toBe('5 B')
  })

  it('places the tray above the composer field', async () => {
    await selectFiles([new File(['hello'], 'notes.txt', { type: 'text/plain' })])

    const tray = container!.querySelector('.composer-attachments') as HTMLElement
    const field = container!.querySelector('.composer-field') as HTMLElement

    expect(
      tray.compareDocumentPosition(field) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy()
  })

  it('removes only the focused attachment and keeps the draft', async () => {
    await selectFiles([
      new File(['one'], 'one.txt', { type: 'text/plain' }),
      new File(['two'], 'two.txt', { type: 'text/plain' }),
    ])
    type('keep this draft')

    const remove = rows()[0].querySelector(
      '.pending-attachment-remove',
    ) as HTMLButtonElement
    expect(remove.getAttribute('aria-label')).toBe('Remove one.txt')

    act(() => {
      remove.focus()
      expect(document.activeElement).toBe(remove)
      remove.click()
    })

    expect(names()).toEqual(['two.txt'])
    expect(textarea().value).toBe('keep this draft')
  })

  it('shows an inline error beside the tray for a rejected file', async () => {
    await selectFiles([new File([], 'empty.txt', { type: 'text/plain' })])

    const alert = container!.querySelector('.composer-attachment-error')

    expect(alert?.getAttribute('role')).toBe('alert')
    expect(alert?.textContent).toMatch(/empty/i)
    expect(names()).toEqual([])
  })
})
