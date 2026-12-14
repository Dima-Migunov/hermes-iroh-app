import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import type { StoredAttachment, StoredMessage } from 'hermes-app-common'
import { MessageItem } from '@renderer/components/MessageItem'

const noop = async (): Promise<void> => undefined

const image: StoredAttachment = {
  id: 'image-1',
  kind: 'image',
  name: 'photo.png',
  mime: 'image/png',
  size: 4096,
}

const file: StoredAttachment = {
  id: 'file-1',
  kind: 'file',
  name: 'notes.txt',
  mime: 'text/plain',
  size: 5,
}

function render(overrides: Partial<StoredMessage> = {}): string {
  const message: StoredMessage = {
    id: 'message-1',
    role: 'user',
    content: '',
    createdAt: '2026-01-01T00:00:00.000Z',
    status: 'complete',
    ...overrides,
  }
  return renderToStaticMarkup(<MessageItem message={message} onCopy={noop} />)
}

describe('MessageItem attachments', () => {
  it('renders an image as a bounded thumbnail with its name and size', () => {
    const html = render({ attachments: [image] })

    expect(html).toContain('message-attachments')
    expect(html).toContain('message-attachment--image')
    expect(html).toContain('message-attachment-thumbnail')
    expect(html).toContain('photo.png')
    expect(html).toContain('4.0 KiB')
  })

  it('renders a file as a chip with its name and size and no thumbnail', () => {
    const html = render({ attachments: [file] })

    expect(html).toContain('message-attachment--file')
    expect(html).toContain('message-attachment-chip')
    expect(html).toContain('notes.txt')
    expect(html).toContain('5 B')
    expect(html).not.toContain('message-attachment-thumbnail')
  })

  it('does not render an empty Markdown body for an attachment-only message', () => {
    const html = render({ attachments: [image, file] })

    expect(html).toContain('message-attachments')
    expect(html).not.toContain('class="markdown"')
  })

  it('renders both Markdown and attachments when the message has text', () => {
    const html = render({ content: 'Look at this', attachments: [image] })

    expect(html).toContain('class="markdown"')
    expect(html).toContain('Look at this')
    expect(html).toContain('message-attachment--image')
  })

  it('renders no attachment list when the message has none', () => {
    expect(render({ content: 'Hello' })).not.toContain('message-attachments')
  })
})
