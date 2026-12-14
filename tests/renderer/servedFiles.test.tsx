/// <reference types="node" />
import { readFileSync } from 'node:fs'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { renderToStaticMarkup } from 'react-dom/server'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { StoredFileRef, StoredMessage, ToolCall } from 'hermes-app-common'
import type { DownloadState } from '@shared/protocol'
import { MessageItem } from '@renderer/components/MessageItem'
import { clearDownloadPreviewCache } from '@renderer/previewCache'
import {
  PREVIEW_MAX_BYTES,
  previewMime,
  type FileActions,
} from '@renderer/fileDownloads'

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
    delete: vi.fn(),
    open: vi.fn(),
    saveAs: vi.fn(),
    preview: vi.fn().mockResolvedValue('AAAA'),
  }
}

const image: StoredFileRef = {
  id: 'file-image',
  toolCallId: 'call-image',
  name: 'photo.png',
  mime: 'image/png',
  size: 1024,
}

function imageDownload(overrides: Partial<DownloadState> = {}): DownloadState {
  return download({
    id: image.id,
    toolCallId: image.toolCallId,
    name: image.name,
    mime: image.mime,
    size: image.size,
    bytes: image.size,
    status: 'complete',
    ...overrides,
  })
}

let mounts: Array<{ root: Root; container: HTMLDivElement }> = []

beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  clearDownloadPreviewCache()
  mounts = []
})

afterEach(async () => {
  for (const { root, container } of mounts.splice(0)) {
    await act(async () => root.unmount())
    container.remove()
  }
})

async function mountDom(
  fileRef: StoredFileRef,
  downloads: Record<string, DownloadState>,
  fileActions: FileActions,
): Promise<HTMLDivElement> {
  const container = document.createElement('div')
  document.body.appendChild(container)
  const root = createRoot(container)
  mounts.push({ root, container })
  const message: StoredMessage = {
    id: 'message-1',
    role: 'assistant',
    content: 'Here is the file.',
    createdAt: '2026-01-01T00:00:00.000Z',
    status: 'complete',
    files: [fileRef],
    toolCalls: [],
  }
  await act(async () => {
    root.render(
      <MessageItem
        message={message}
        downloads={downloads}
        fileActions={fileActions}
        onCopy={noop}
      />,
    )
  })
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
  return container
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
    expect(html).toContain('>Delete<')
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

  it('maps supported preview MIME values to canonical image types', () => {
    expect(previewMime('image/png')).toBe('image/png')
    expect(previewMime('IMAGE/JPEG; charset=binary')).toBe('image/jpeg')
    expect(previewMime('image/gif')).toBe('image/gif')
    expect(previewMime('image/webp; q=0.9')).toBe('image/webp')
    expect(previewMime('image/svg+xml')).toBeNull()
    expect(previewMime('application/octet-stream')).toBeNull()
  })

  it('keeps Open for non-image and oversized completed downloads', () => {
    const tar = render(
      {},
      { 'file-1': download({ status: 'complete', bytes: file.size }) },
      actions(),
    )
    expect(tar).toContain('>Open<')
    expect(tar).not.toContain('served-file-thumbnail')

    const oversized = render(
      { files: [image], toolCalls: [] },
      { [image.id]: imageDownload({ size: PREVIEW_MAX_BYTES + 1 }) },
      actions(),
    )
    expect(oversized).toContain('>Open<')
    expect(oversized).not.toContain('served-file-thumbnail')
  })

  it('shows no thumbnail before completion', () => {
    const html = render(
      { files: [image], toolCalls: [] },
      { [image.id]: imageDownload({ status: 'downloading', bytes: 512 }) },
      actions(),
    )

    expect(html).not.toContain('served-file-thumbnail')
    expect(html).not.toContain('<img')
  })

  it('replaces Open with the completed image thumbnail and opens it', async () => {
    const fileActions = actions()
    const container = await mountDom(
      image,
      { [image.id]: imageDownload() },
      fileActions,
    )

    const thumbnail = container.querySelector('button.served-file-thumbnail')
    expect(thumbnail?.getAttribute('aria-label')).toBe('Open photo.png')
    const rendered = thumbnail?.querySelector('img')
    expect(rendered?.getAttribute('src')).toBe('data:image/jpeg;base64,AAAA')
    expect(rendered?.getAttribute('alt')).toBe('')
    expect(container.textContent).toContain('Save As')
    expect(container.querySelectorAll('button.served-file-action')).toHaveLength(2)

    act(() => {
      thumbnail?.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    expect(fileActions.open).toHaveBeenCalledWith(image.id)
    expect(fileActions.preview).toHaveBeenCalledTimes(1)
  })

  it('previews an 11 MiB image below the raised limit', async () => {
    const fileActions = actions()
    const container = await mountDom(
      image,
      { [image.id]: imageDownload({ size: 11 * 1024 * 1024 }) },
      fileActions,
    )

    expect(container.querySelector('.served-file-thumbnail')).not.toBeNull()
    expect(fileActions.preview).toHaveBeenCalledWith(image.id)
  })

  it('does not request a preview for an oversized image', async () => {
    const fileActions = actions()
    const container = await mountDom(
      image,
      { [image.id]: imageDownload({ size: PREVIEW_MAX_BYTES + 1 }) },
      fileActions,
    )

    expect(container.querySelector('.served-file-thumbnail')).toBeNull()
    expect(container.textContent).toContain('Open')
    expect(fileActions.preview).not.toHaveBeenCalled()
  })

  it('exposes a focused thumbnail button for keyboard activation', async () => {
    const fileActions = actions()
    const container = await mountDom(image, { [image.id]: imageDownload() }, fileActions)
    const thumbnail = container.querySelector(
      'button.served-file-thumbnail',
    ) as HTMLButtonElement

    act(() => thumbnail.focus())
    expect(document.activeElement).toBe(thumbnail)
    // A native button maps Enter/Space to a click.
    act(() => {
      thumbnail.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    expect(fileActions.open).toHaveBeenCalledWith(image.id)
  })

  it('falls back to Open when the preview read fails', async () => {
    const fileActions = actions()
    vi.mocked(fileActions.preview).mockRejectedValueOnce(new Error('unreadable'))
    const container = await mountDom(image, { [image.id]: imageDownload() }, fileActions)

    expect(container.querySelector('.served-file-thumbnail')).toBeNull()
    expect(container.textContent).toContain('Open')
    expect(container.textContent).toContain('Save As')
    expect(container.textContent).not.toContain('unreadable')
  })

  it('requests each preview once and reuses the cached data URL', async () => {
    const fileActions = actions()
    await mountDom(image, { [image.id]: imageDownload() }, fileActions)
    await mountDom(image, { [image.id]: imageDownload() }, fileActions)

    expect(fileActions.preview).toHaveBeenCalledTimes(1)
  })

  it('drops the cached preview when the download is deleted', async () => {
    const first = actions()
    await mountDom(image, { [image.id]: imageDownload() }, first)
    await mountDom(
      image,
      { [image.id]: imageDownload({ status: 'deleted', path: undefined }) },
      actions(),
    )

    const second = actions()
    await mountDom(image, { [image.id]: imageDownload() }, second)
    expect(second.preview).toHaveBeenCalledTimes(1)
  })

  it('bounds the thumbnail and keeps a visible focus indicator', () => {
    const styles = readFileSync('src/renderer/src/styles.css', 'utf8')

    expect(styles).toMatch(/\.served-file-thumbnail\s*\{[^}]*max-width:\s*100%/s)
    expect(styles).toMatch(/\.served-file-thumbnail img\s*\{[^}]*max-height:\s*160px/s)
    expect(styles).toMatch(
      /\.served-file-thumbnail:focus-visible\s*\{[^}]*outline:\s*2px solid var\(--accent\)/s,
    )
  })

  it('confirms before deleting a completed download', async () => {
    const fileActions = actions()
    const container = await mountDom(image, { [image.id]: imageDownload() }, fileActions)
    const button = Array.from(container.querySelectorAll('button')).find(
      (entry) => entry.textContent === 'Delete',
    )

    act(() => {
      button?.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    expect(fileActions.delete).not.toHaveBeenCalled()
    expect(container.textContent).toContain('Delete this file?')

    const confirm = Array.from(container.querySelectorAll('button')).find(
      (entry) => entry.textContent === 'Confirm delete',
    )
    act(() => {
      confirm?.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    expect(fileActions.delete).toHaveBeenCalledWith(image.id)

    const deleted = render(
      { files: [image], toolCalls: [] },
      { [image.id]: imageDownload({ status: 'deleted', path: undefined }) },
      actions(),
    )
    expect(deleted).toContain('Deleted')
    expect(deleted).not.toContain('>Open<')
    expect(deleted).not.toContain('Save As')
    expect(deleted).not.toContain('>Delete<')
  })

  it('cancels a deletion without removing the file', async () => {
    const fileActions = actions()
    const container = await mountDom(image, { [image.id]: imageDownload() }, fileActions)
    const click = (text: string): void => {
      const button = Array.from(container.querySelectorAll('button')).find(
        (entry) => entry.textContent === text,
      )
      act(() => {
        button?.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      })
    }

    click('Delete')
    click('Cancel')
    expect(fileActions.delete).not.toHaveBeenCalled()
    expect(container.textContent).not.toContain('Delete this file?')

    click('Delete')
    const confirm = Array.from(container.querySelectorAll('button')).find(
      (entry) => entry.textContent === 'Confirm delete',
    )
    act(() => {
      confirm?.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }),
      )
    })
    expect(container.textContent).not.toContain('Delete this file?')
    expect(fileActions.delete).not.toHaveBeenCalled()
  })

  it('keeps action buttons aligned to the top next to a thumbnail', () => {
    const styles = readFileSync('src/renderer/src/styles.css', 'utf8')

    expect(styles).toMatch(/\.served-file-actions\s*\{[^}]*align-items:\s*flex-start/s)
  })

  it('renders nothing for messages without served files', () => {
    expect(render({ files: undefined, toolCalls: undefined })).not.toContain('served-files')
  })
})
