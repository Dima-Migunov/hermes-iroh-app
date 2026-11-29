import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { PendingAttachment } from '@renderer/attachments'
import { PromptQueue, type QueuedDraft } from '@renderer/components/PromptQueue'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const image: PendingAttachment = {
  id: 'image-1',
  kind: 'image',
  name: 'photo.png',
  mime: 'image/png',
  size: 4,
  data: 'AQIDBA==',
  previewUrl: 'data:image/png;base64,AQIDBA==',
}

const file: PendingAttachment = {
  id: 'file-1',
  kind: 'file',
  name: 'notes.txt',
  mime: 'text/plain',
  size: 3,
  data: 'AQID',
}

const first: QueuedDraft = { id: 'queue-1', text: 'look at this', attachments: [image] }
const second: QueuedDraft = { id: 'queue-2', text: '', attachments: [file] }

let root: Root | null = null
let container: HTMLDivElement | null = null

beforeEach(() => {
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
})

afterEach(async () => {
  await act(async () => root?.unmount())
  container?.remove()
  root = null
  container = null
})

async function render(queued: QueuedDraft[], onRemove = vi.fn()): Promise<HTMLDivElement> {
  await act(async () => {
    root?.render(<PromptQueue queued={queued} onRemove={onRemove} />)
    await Promise.resolve()
  })
  return container!
}

describe('PromptQueue', () => {
  it('renders a labelled ordered list with previews and attachment counts', async () => {
    const element = await render([first, second])

    const section = element.querySelector<HTMLElement>('.prompt-queue')
    expect(section?.getAttribute('aria-label')).toBe('Queued messages')
    expect(element.querySelectorAll('.prompt-queue-item')).toHaveLength(2)

    const rows = element.querySelectorAll<HTMLElement>('.prompt-queue-item')
    expect(rows[0]?.querySelector('.prompt-queue-text')?.textContent).toBe('look at this')
    expect(rows[0]?.querySelector('.prompt-queue-count')?.textContent).toBe('1 attachment')
    expect(rows[0]?.querySelector('img')?.getAttribute('src')).toBe(
      'data:image/png;base64,AQIDBA==',
    )
    expect(rows[0]?.querySelector('img')?.getAttribute('alt')).toBe('')

    expect(rows[1]?.querySelector('.prompt-queue-text')?.textContent).toBe('Attachment')
    expect(rows[1]?.querySelector('.prompt-queue-count')?.textContent).toBe('1 attachment')
    expect(rows[1]?.querySelector('img')).toBeNull()
  })

  it('exposes a focusable remove control that identifies its message', async () => {
    const onRemove = vi.fn()
    const element = await render([first, second], onRemove)

    const buttons = element.querySelectorAll<HTMLButtonElement>('.prompt-queue-remove')
    expect(buttons[0]?.getAttribute('aria-label')).toBe('Remove queued message look at this')
    expect(buttons[1]?.getAttribute('aria-label')).toBe('Remove queued message Attachment')
    expect(buttons[0]?.classList.contains('secondary-button')).toBe(true)

    buttons[0]?.focus()
    expect(document.activeElement).toBe(buttons[0])

    await act(async () => buttons[0]?.click())
    expect(onRemove).toHaveBeenCalledWith('queue-1')
  })

  it('announces additions and removals through a live region', async () => {
    const element = await render([first])
    const status = element.querySelector<HTMLElement>('[role="status"]')
    expect(status?.getAttribute('aria-live')).toBe('polite')
    expect(status?.textContent).toBe('Queued: look at this')

    await render([first, second])
    expect(status?.textContent).toBe('Queued: Attachment')

    await render([second])
    expect(status?.textContent).toBe('Removed queued message: look at this')
  })
})
