import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { IpcApi } from '@shared/ipc'
import { Composer } from '@renderer/components/Composer'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

let root: Root | null = null
let container: HTMLDivElement | null = null

function mount(
  readClipboardImage: IpcApi['clipboardReadImage'] = async () => null,
): void {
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
        readClipboardImage={readClipboardImage}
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

function fileItem(file: File): DataTransferItem {
  return { kind: 'file', type: file.type, getAsFile: () => file } as DataTransferItem
}

async function paste(payload: {
  files?: File[]
  items?: DataTransferItem[]
  text?: string
}): Promise<Event> {
  const event = new Event('paste', { bubbles: true, cancelable: true })
  Object.defineProperty(event, 'clipboardData', {
    value: {
      files: payload.files ?? [],
      items: payload.items ?? [],
      getData: () => payload.text ?? '',
    },
  })
  await act(async () => {
    textarea().dispatchEvent(event)
    await new Promise((resolve) => setTimeout(resolve, 10))
  })
  return event
}

describe('Composer paste', () => {
  it('leaves plain text paste alone and adds no attachment', async () => {
    const read = vi.fn(async () => null)
    mount(read)
    type('plain text')

    const event = await paste({ text: 'plain text' })

    expect(event.defaultPrevented).toBe(false)
    expect(read).not.toHaveBeenCalled()
    expect(pendingNames()).toEqual([])
    expect(textarea().value).toBe('plain text')
  })

  it('adds a pasted image file instead of inserting text and keeps the draft', async () => {
    mount()
    type('keep this draft')

    const event = await paste({
      files: [new File([new Uint8Array([1, 2, 3])], 'shot.png', { type: 'image/png' })],
      text: 'ignored words',
    })

    expect(event.defaultPrevented).toBe(true)
    expect(pendingNames()).toEqual(['shot.png'])
    expect(textarea().value).toBe('keep this draft')
  })

  it('adds a file exposed only through clipboard items', async () => {
    mount()

    const event = await paste({
      items: [fileItem(new File(['%PDF'], 'document.pdf', { type: 'application/pdf' }))],
    })

    expect(event.defaultPrevented).toBe(true)
    // Wait for the async attachment read instead of racing the fixed paste delay.
    await vi.waitFor(() => expect(pendingNames()).toEqual(['document.pdf']))
  })

  it('de-duplicates a file exposed through both clipboard lists and repeated pastes', async () => {
    mount()
    const file = new File([new Uint8Array([1, 2, 3])], 'shot.png', {
      type: 'image/png',
      lastModified: 1767225600000,
    })
    const duplicate = new File([new Uint8Array([1, 2, 3])], 'shot.png', {
      type: 'image/png',
      lastModified: 1767225600000,
    })

    await paste({ files: [file], items: [fileItem(duplicate)] })
    await vi.waitFor(() => expect(pendingNames()).toEqual(['shot.png']))
    await paste({ files: [duplicate], items: [fileItem(file)] })
    await new Promise((resolve) => setTimeout(resolve, 10))

    expect(pendingNames()).toEqual(['shot.png'])
  })

  it('reads the clipboard image when no file or text is exposed', async () => {
    const read = vi.fn(async () => ({ mime: 'image/png', data: 'AQID' }))
    mount(read)

    const event = await paste({})

    expect(event.defaultPrevented).toBe(true)
    expect(read).toHaveBeenCalledTimes(1)
    expect(pendingNames()).toEqual(['clipboard.png'])
  })

  it('reports a clipboard read failure and preserves the draft', async () => {
    const read = vi.fn(async () => {
      throw new Error('clipboard unavailable')
    })
    mount(read)
    type('draft stays')

    const event = await paste({})

    expect(event.defaultPrevented).toBe(true)
    expect(pendingNames()).toEqual([])
    expect(container!.querySelector('[role="alert"]')?.textContent).toBe(
      'Clipboard image could not be read.',
    )
    expect(textarea().value).toBe('draft stays')
  })

  it('adds nothing when the clipboard has no image', async () => {
    mount(async () => null)

    await paste({})

    expect(pendingNames()).toEqual([])
    expect(container!.querySelector('[role="alert"]')).toBeNull()
  })
})
