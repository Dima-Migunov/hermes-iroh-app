import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it } from 'vitest'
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

function form(): HTMLFormElement {
  return container!.querySelector('form.composer') as HTMLFormElement
}

function textarea(): HTMLTextAreaElement {
  return container!.querySelector('textarea') as HTMLTextAreaElement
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

interface DragData {
  files?: File[]
  types?: string[]
}

async function drag(type: string, data: DragData): Promise<Event> {
  const event = new Event(type, { bubbles: true, cancelable: true })
  Object.defineProperty(event, 'dataTransfer', {
    value: {
      files: data.files ?? [],
      types: data.types ?? ['Files'],
      dropEffect: 'none',
    },
  })
  await act(async () => {
    form().dispatchEvent(event)
    await new Promise((resolve) => setTimeout(resolve, 10))
  })
  return event
}

async function waitFor(check: () => boolean): Promise<void> {
  for (let attempt = 0; attempt < 200; attempt += 1) {
    if (check()) return
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 10))
    })
  }
  throw new Error('Timed out waiting for the composer to update.')
}

describe('Composer drag-and-drop', () => {
  it('shows the drop state for files and prevents navigation on dragover', async () => {
    mount()

    await drag('dragenter', { types: ['Files'] })
    expect(form().className).toContain('composer--dragging')
    expect(container!.textContent).toContain('Drop files to attach')

    const over = await drag('dragover', { types: ['Files'] })
    expect(over.defaultPrevented).toBe(true)
  })

  it('hides the drop state on drag leave', async () => {
    mount()

    await drag('dragenter', { types: ['Files'] })
    await drag('dragleave', { types: ['Files'] })

    expect(form().className).not.toContain('composer--dragging')
    expect(container!.textContent).not.toContain('Drop files to attach')
  })

  it('adds dropped files, prevents the drop, and preserves the draft', async () => {
    mount()
    type('draft text')

    const drop = await drag('drop', {
      files: [
        new File(['one'], 'one.txt', { type: 'text/plain' }),
        new File(['two'], 'two.txt', { type: 'text/plain' }),
      ],
      types: ['Files'],
    })

    expect(drop.defaultPrevented).toBe(true)
    await waitFor(() => pendingNames().length === 2)
    expect(pendingNames()).toEqual(['one.txt', 'two.txt'])
    expect(textarea().value).toBe('draft text')
    expect(form().className).not.toContain('composer--dragging')
  })

  it('adds only files from a mixed text and files drop', async () => {
    mount()
    type('keep me')

    await drag('drop', {
      files: [new File(['pdf'], 'report.pdf', { type: 'application/pdf' })],
      types: ['Files', 'text/plain'],
    })

    await waitFor(() => pendingNames().length === 1)
    expect(pendingNames()).toEqual(['report.pdf'])
    expect(textarea().value).toBe('keep me')
  })

  it('ignores a text-only drag', async () => {
    mount()

    await drag('dragenter', { types: ['text/plain'] })
    expect(form().className).not.toContain('composer--dragging')

    const over = await drag('dragover', { types: ['text/plain'] })
    expect(over.defaultPrevented).toBe(false)
  })
})
