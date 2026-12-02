import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Composer } from '@renderer/components/Composer'
import type { PendingAttachment } from '@renderer/attachments'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

let root: Root | null = null
let container: HTMLDivElement | null = null

function mount(element: React.ReactElement): void {
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
  act(() => root?.render(element))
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

function errorText(): string | null {
  return container!.querySelector('.composer-attachment-error')?.textContent ?? null
}

function rows(): HTMLLIElement[] {
  return Array.from(container!.querySelectorAll('.pending-attachment'))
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
    await new Promise((resolve) => setTimeout(resolve, 10))
  })
}

async function pressEnter(): Promise<void> {
  await act(async () => {
    textarea().dispatchEvent(
      new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }),
    )
    await new Promise((resolve) => setTimeout(resolve, 10))
  })
}

const note = (): File => new File(['abc'], 'notes.txt', { type: 'text/plain' })

describe('Composer attachment submission', () => {
  it('checks support, sends text plus attachments, and clears both', async () => {
    const onSend = vi.fn(async () => true)
    const attachmentSupported = vi.fn(async () => true)
    mount(
      <Composer
        disabled={false}
        generating={false}
        onSend={onSend}
        onStop={() => undefined}
        attachmentSupported={attachmentSupported}
      />,
    )
    await selectFiles([note()])
    type('look')

    await pressEnter()

    expect(attachmentSupported).toHaveBeenCalledTimes(1)
    expect(onSend).toHaveBeenCalledTimes(1)
    const [text, attachments] = onSend.mock.calls[0] as unknown as [
      string,
      PendingAttachment[],
    ]
    expect(text).toBe('look')
    expect(attachments).toHaveLength(1)
    expect(attachments[0]).toMatchObject({
      kind: 'file',
      name: 'notes.txt',
      mime: 'text/plain',
    })
    expect(textarea().value).toBe('')
    expect(rows()).toHaveLength(0)
  })

  it('keeps the draft and reports an unsupported server', async () => {
    const onSend = vi.fn(async () => true)
    const attachmentSupported = vi.fn(async () => false)
    mount(
      <Composer
        disabled={false}
        generating={false}
        onSend={onSend}
        onStop={() => undefined}
        attachmentSupported={attachmentSupported}
      />,
    )
    type('keep me')
    await selectFiles([note()])

    await pressEnter()

    expect(onSend).not.toHaveBeenCalled()
    expect(textarea().value).toBe('keep me')
    expect(rows()).toHaveLength(1)
    expect(errorText()).toBe(
      'Update the Hermes Iroh-channel server to a version that supports attachments.',
    )
  })

  it('submits an attachment-only draft', async () => {
    const onSend = vi.fn(async () => true)
    const attachmentSupported = vi.fn(async () => true)
    mount(
      <Composer
        disabled={false}
        generating={false}
        onSend={onSend}
        onStop={() => undefined}
        attachmentSupported={attachmentSupported}
      />,
    )
    await selectFiles([note()])
    // Wait for the async attachment read to land instead of racing Enter against it.
    await vi.waitFor(() => expect(rows()).toHaveLength(1))

    await pressEnter()

    expect(onSend).toHaveBeenCalledTimes(1)
    const [text, attachments] = onSend.mock.calls[0] as unknown as [
      string,
      PendingAttachment[],
    ]
    expect(text).toBe('')
    expect(attachments).toHaveLength(1)
    expect(rows()).toHaveLength(0)
  })

  it('restores text and attachments when the send does not start', async () => {
    const onSend = vi.fn(async () => false)
    mount(
      <Composer
        disabled={false}
        generating={false}
        onSend={onSend}
        onStop={() => undefined}
        attachmentSupported={async () => true}
      />,
    )
    type('keep me')
    await selectFiles([note()])

    await pressEnter()

    expect(textarea().value).toBe('keep me')
    expect(rows()).toHaveLength(1)
  })

  it('does not probe support for text-only sends', async () => {
    const onSend = vi.fn(async () => true)
    const attachmentSupported = vi.fn(async () => true)
    mount(
      <Composer
        disabled={false}
        generating={false}
        onSend={onSend}
        onStop={() => undefined}
        attachmentSupported={attachmentSupported}
      />,
    )
    type('hello')

    await pressEnter()

    expect(attachmentSupported).not.toHaveBeenCalled()
    expect(onSend).toHaveBeenCalledWith('hello', [])
  })

  it('keeps the draft when the support probe fails', async () => {
    const onSend = vi.fn(async () => true)
    mount(
      <Composer
        disabled={false}
        generating={false}
        onSend={onSend}
        onStop={() => undefined}
        attachmentSupported={async () => {
          throw new Error('ipc down')
        }}
      />,
    )
    type('keep me')
    await selectFiles([note()])
    // Wait for the async attachment read to land instead of racing Enter against it.
    await vi.waitFor(() => expect(rows()).toHaveLength(1))

    await pressEnter()

    expect(onSend).not.toHaveBeenCalled()
    expect(textarea().value).toBe('keep me')
    expect(rows()).toHaveLength(1)
    expect(errorText()).toBe('Could not check attachment support. Try again.')
  })
})
