import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { StoredAttachment, StoredMessage } from 'hermes-app-common'
import { MessageItem } from '@renderer/components/MessageItem'
import { attachmentPreviewCache, clearAttachmentPreviewCache } from '@renderer/previewCache'

const IMAGE: StoredAttachment = {
  id: 'image-1',
  kind: 'image',
  name: 'photo.png',
  mime: 'image/png',
  size: 4,
}

const MESSAGE: StoredMessage = {
  id: 'message-1',
  role: 'user',
  content: '',
  createdAt: '2026-01-01T00:00:00.000Z',
  status: 'complete',
  attachments: [IMAGE],
}

const noop = async (): Promise<void> => undefined
const wait = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 10))

describe('attachment previews', () => {
  let mounts: Array<{ root: Root; container: HTMLDivElement }>

  beforeEach(() => {
    Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
    clearAttachmentPreviewCache()
    mounts = []
  })

  afterEach(async () => {
    for (const { root, container } of mounts.splice(0)) {
      await act(async () => root.unmount())
      container.remove()
    }
  })

  async function mount(read?: (sessionId: string, attachmentId: string) => Promise<string>) {
    const container = document.createElement('div')
    document.body.appendChild(container)
    const root = createRoot(container)
    mounts.push({ root, container })

    await act(async () => {
      root.render(
        <MessageItem
          message={MESSAGE}
          sessionId="session-a"
          attachmentRead={read}
          onCopy={noop}
        />,
      )
      await wait()
    })

    return container
  }

  it('renders a resolved image preview with the attachment name', async () => {
    const read = vi.fn(async () => 'AQIDBA==')

    const container = await mount(read)

    expect(read).toHaveBeenCalledWith('session-a', 'image-1')
    const image = container.querySelector('img')
    expect(image?.getAttribute('src')).toBe('data:image/png;base64,AQIDBA==')
    expect(image?.getAttribute('alt')).toBe('photo.png')
  })

  it('reuses the in-memory cache across mounts', async () => {
    const read = vi.fn(async () => 'AQIDBA==')

    await mount(read)
    await mount(read)

    expect(read).toHaveBeenCalledTimes(1)
  })

  it('falls back silently when the read fails', async () => {
    const read = vi.fn(async () => {
      throw new Error('missing attachment')
    })

    const container = await mount(read)

    expect(container.querySelector('img')).toBeNull()
    expect(container.querySelector('.message-attachment-name')?.textContent).toBe('photo.png')
    expect(container.querySelector('.message-attachment-size')?.textContent).toBe('4 B')
    expect(container.querySelector('[role="alert"]')).toBeNull()
  })

  it('treats an empty payload as missing', async () => {
    const read = vi.fn(async () => '')

    const container = await mount(read)

    expect(container.querySelector('img')).toBeNull()
    expect(container.querySelector('.message-attachment-name')?.textContent).toBe('photo.png')
    expect(container.querySelector('[role="alert"]')).toBeNull()
  })

  it('does not cache a failed read and retries it on the next mount', async () => {
    const read = vi
      .fn<() => Promise<string>>()
      .mockRejectedValueOnce(new Error('missing attachment'))
      .mockResolvedValueOnce('AQIDBA==')

    const first = await mount(read)
    expect(first.querySelector('img')).toBeNull()

    const second = await mount(read)
    expect(read).toHaveBeenCalledTimes(2)
    expect(second.querySelector('img')?.getAttribute('src')).toBe(
      'data:image/png;base64,AQIDBA==',
    )
  })

  it('evicts the oldest preview when the cache exceeds its byte budget', () => {
    const chunk = 'x'.repeat(1024 * 1024)
    attachmentPreviewCache.set('session-a:oldest', chunk)
    for (let index = 0; index < 33; index += 1) {
      attachmentPreviewCache.set(`session-a:${index}`, chunk)
    }

    expect(attachmentPreviewCache.get('session-a:oldest')).toBeUndefined()
    expect(attachmentPreviewCache.size).toBeLessThan(33)
  })

  it('clears one session without dropping other sessions', () => {
    attachmentPreviewCache.set('session-a:image-1', 'a')
    attachmentPreviewCache.set('session-a:image-2', 'b')
    attachmentPreviewCache.set('session-b:image-1', 'c')

    clearAttachmentPreviewCache('session-a')

    expect(attachmentPreviewCache.get('session-a:image-1')).toBeUndefined()
    expect(attachmentPreviewCache.get('session-a:image-2')).toBeUndefined()
    expect(attachmentPreviewCache.get('session-b:image-1')).toBe('c')
  })
})
