import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import type { DownloadState, StoredFileRef, StoredMessage, ToolCall } from '@shared/protocol'
import { MessageItem } from '@renderer/components/MessageItem'
import type { FileActions } from '@renderer/fileDownloads'

const noop = async (): Promise<void> => undefined

const file: StoredFileRef = {
  id: 'file-1',
  toolCallId: 'call-1',
  name: 'backup.tar',
  mime: 'application/x-tar',
  size: 5 * 1024 * 1024 * 1024,
}

const toolCall: ToolCall = {
  id: 'call-1',
  name: 'serve_files',
  arguments: { paths: ['backup.tar'], caption: 'Nightly backup' },
  lineIndex: 0,
}

function download(overrides: Partial<DownloadState> = {}): DownloadState {
  return {
    id: 'file-1',
    toolCallId: 'call-1',
    name: 'backup.tar',
    mime: 'application/x-tar',
    size: file.size,
    bytes: 0,
    status: 'downloading',
    path: 'direct',
    ...overrides,
  }
}

function render(
  overrides: Partial<StoredMessage> = {},
  downloads: Record<string, DownloadState> = {},
  fileActions?: FileActions,
): string {
  const message: StoredMessage = {
    id: 'message-1',
    role: 'assistant',
    content: 'Here is the backup.',
    createdAt: '2026-01-01T00:00:00.000Z',
    status: 'complete',
    files: [file],
    toolCalls: [toolCall],
    ...overrides,
  }
  return renderToStaticMarkup(
    <MessageItem
      message={message}
      downloads={downloads}
      fileActions={fileActions}
      onCopy={noop}
    />,
  )
}

function actions(): FileActions {
  return {
    download: vi.fn(),
    pause: vi.fn(),
    resume: vi.fn(),
    cancel: vi.fn(),
    open: vi.fn(),
    saveAs: vi.fn(),
  }
}

describe('MessageItem served files', () => {
  it('renders the file, size, caption and live progress', () => {
    const html = render({}, { 'file-1': download({ bytes: 2.5 * 1024 ** 3 }) })

    expect(html).toContain('served-file')
    expect(html).toContain('backup.tar')
    expect(html).toContain('5.0 GiB')
    expect(html).toContain('Nightly backup')
    expect(html).toContain('application/x-tar')
    expect(html).toContain('Downloading 50%')
    expect(html).toContain('Direct')
    expect(html).toContain('aria-valuenow="50"')
  })

  it('offers Open and Save As only after completion', () => {
    const html = render(
      {},
      { 'file-1': download({ status: 'complete', bytes: file.size }) },
      actions(),
    )

    expect(html).toContain('Downloaded')
    expect(html).toContain('>Open<')
    expect(html).toContain('>Save As<')
    expect(html).not.toContain('Pause')
    expect(html).not.toContain('>Cancel<')
    expect(html).not.toContain('progressbar')
  })

  it('shows Pause and Cancel while downloading', () => {
    const html = render({}, { 'file-1': download() }, actions())

    expect(html).toContain('>Pause<')
    expect(html).toContain('>Cancel<')
    expect(html).not.toContain('>Open<')
  })

  it('shows the backend error and a Resume action for a failed transfer', () => {
    const html = render(
      {},
      {
        'file-1': download({
          status: 'failed',
          error: 'The file transfer failed. Check the connection and try again.',
        }),
      },
      actions(),
    )

    expect(html).toContain('The file transfer failed. Check the connection and try again.')
    expect(html).toContain('>Resume<')
  })

  it('renders a stored reference before download state arrives as available', () => {
    const html = render({ status: 'streaming' })

    expect(html).toContain('backup.tar')
    expect(html).toContain('Available')
    expect(html).not.toContain('Preparing download')
    expect(html).toContain('served-file--pending')
  })

  it('offers a Download action until the user starts the transfer', () => {
    const html = render({}, { 'file-1': download({ status: 'offered' }) }, actions())

    expect(html).toContain('Available')
    expect(html).toContain('>Download<')
    expect(html).not.toContain('>Pause<')
    expect(html).not.toContain('>Cancel<')
    expect(html).not.toContain('progressbar')
  })

  it('shows an expired offer without download actions', () => {
    const html = render(
      {},
      {
        'file-1': download({
          status: 'expired',
          error: 'This offer expired. Ask the assistant to send the file again.',
        }),
      },
      actions(),
    )

    expect(html).toContain('This offer expired.')
    expect(html).not.toContain('>Download<')
    expect(html).not.toContain('>Resume<')
  })

  it('renders nothing for messages without served files', () => {
    expect(render({ files: undefined, toolCalls: undefined })).not.toContain('served-files')
  })
})
