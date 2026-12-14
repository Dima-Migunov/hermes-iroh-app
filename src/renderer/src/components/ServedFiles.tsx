import { useEffect, useState } from 'react'
import type { StoredFileRef, ToolCall } from 'hermes-app-common'
import type { DownloadState } from '@shared/protocol'
import { formatAttachmentSize } from 'hermes-app-common'
import {
  PREVIEW_MAX_BYTES,
  downloadPercent,
  previewMime,
  servedFileCaption,
  type DownloadMap,
  type FileActions,
} from '../fileDownloads'
import { downloadPreviewCache } from '../previewCache'

function downloadStatusLabel(
  file: StoredFileRef,
  download: DownloadState | undefined,
): string {
  switch (download?.status) {
    case undefined:
      return 'Available'
    case 'offered':
      return 'Available'
    case 'queued':
      return 'Queued'
    case 'downloading':
      return `Downloading ${downloadPercent(file, download)}%`
    case 'paused':
      return 'Paused'
    case 'interrupted':
      return 'Interrupted'
    case 'complete':
      return 'Downloaded'
    case 'failed':
      return download.error ?? 'Download failed'
    case 'cancelled':
      return 'Download cancelled'
    case 'deleted':
      return 'Deleted'
    case 'expired':
      return download.error ?? 'Offer expired'
  }
}

function useDownloadThumbnail(
  fileId: string,
  download: DownloadState | undefined,
  actions: FileActions | undefined,
): string | null {
  const mime = download ? previewMime(download.mime) : null
  const previewable =
    actions !== undefined &&
    download?.status === 'complete' &&
    mime !== null &&
    download.size <= PREVIEW_MAX_BYTES
  const [src, setSrc] = useState<string | null>(() =>
    previewable ? (downloadPreviewCache.get(fileId) ?? null) : null,
  )

  useEffect(() => {
    if (!previewable || !mime || !actions) {
      if (download?.status === 'deleted') downloadPreviewCache.delete(fileId)
      return
    }
    const cached = downloadPreviewCache.get(fileId)
    if (cached !== undefined) {
      setSrc(cached)
      return
    }

    let active = true
    void actions
      .preview(fileId)
      .then((data) => {
        if (!active) return
        const url = `data:image/jpeg;base64,${data}`
        downloadPreviewCache.set(fileId, url)
        setSrc(url)
      })
      .catch(() => {
        // A failed read is not cached: the next mount retries it.
      })
    return () => {
      active = false
    }
  }, [actions, fileId, mime, previewable, download?.status])

  return previewable ? src : null
}

function ServedFileRow({
  file,
  caption,
  download,
  actions,
}: {
  file: StoredFileRef
  caption: string | undefined
  download: DownloadState | undefined
  actions?: FileActions
}) {
  const status = download?.status
  const percent = downloadPercent(file, download)
  const downloadable = status === undefined || status === 'offered'
  const busy = status === 'queued' || status === 'downloading'
  const resumable = status === 'paused' || status === 'interrupted' || status === 'failed'
  const showProgress =
    status === 'queued' ||
    status === 'downloading' ||
    status === 'paused' ||
    status === 'interrupted' ||
    status === 'failed'
  const thumbnail = useDownloadThumbnail(file.id, download, actions)
  const [confirmingDelete, setConfirmingDelete] = useState(false)

  useEffect(() => {
    if (status !== 'complete') setConfirmingDelete(false)
  }, [status])

  return (
    <li
      className={`served-file served-file--${status ?? 'pending'}`}
      data-file-id={file.id}
      data-download-status={status ?? 'pending'}
    >
      <div className="served-file-header">
        <span className="served-file-name" title={file.name}>
          {file.name}
        </span>
        <span className="served-file-size">{formatAttachmentSize(file.size)}</span>
      </div>
      {caption ? <p className="served-file-caption">{caption}</p> : null}
      {showProgress ? (
        <div
          className="served-file-progress"
          role="progressbar"
          aria-label={`Download progress for ${file.name}`}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent}
        >
          <span style={{ width: `${percent}%` }} />
        </div>
      ) : null}
      <div className="served-file-meta">
        <span className="served-file-mime">{file.mime}</span>
        <span>{downloadStatusLabel(file, download)}</span>
        {download?.path ? (
          <span>{download.path === 'direct' ? 'Direct' : 'Relay'}</span>
        ) : null}
        {download && showProgress ? (
          <span>
            {formatAttachmentSize(download.bytes)} of {formatAttachmentSize(file.size)}
          </span>
        ) : null}
      </div>
      {actions ? (
        confirmingDelete ? (
          <div
            className="served-file-delete-confirm"
            role="group"
            aria-label={`Delete ${file.name}`}
            onKeyDown={(event) => {
              if (event.key !== 'Escape') return
              event.preventDefault()
              setConfirmingDelete(false)
            }}
          >
            <span className="served-file-delete-question">Delete this file?</span>
            <div className="served-file-delete-controls">
              <button
                type="button"
                className="served-file-action"
                autoFocus
                onClick={() => setConfirmingDelete(false)}
              >
                Cancel
              </button>
              <button
                type="button"
                className="served-file-action served-file-action--danger"
                onClick={() => {
                  setConfirmingDelete(false)
                  actions.delete(file.id)
                }}
              >
                Confirm delete
              </button>
            </div>
          </div>
        ) : (
          <div className="served-file-actions">
          {downloadable ? (
            <button
              type="button"
              className="served-file-action"
              onClick={() => actions.download(file.id)}
            >
              Download
            </button>
          ) : null}
          {busy ? (
            <button
              type="button"
              className="served-file-action"
              onClick={() => actions.pause(file.id)}
            >
              Pause
            </button>
          ) : null}
          {resumable ? (
            <button
              type="button"
              className="served-file-action"
              onClick={() => actions.resume(file.id)}
            >
              Resume
            </button>
          ) : null}
          {busy || resumable ? (
            <button
              type="button"
              className="served-file-action"
              onClick={() => actions.cancel(file.id)}
            >
              Cancel
            </button>
          ) : null}
          {status === 'complete' ? (
            <>
              {thumbnail ? (
                <button
                  type="button"
                  className="served-file-thumbnail"
                  aria-label={`Open ${file.name}`}
                  onClick={() => actions.open(file.id)}
                >
                  <img src={thumbnail} alt="" />
                </button>
              ) : (
                <button
                  type="button"
                  className="served-file-action"
                  onClick={() => actions.open(file.id)}
                >
                  Open
                </button>
              )}
              <button
                type="button"
                className="served-file-action"
                onClick={() => actions.saveAs(file.id)}
              >
                Save As
              </button>
              <button
                type="button"
                className="served-file-action served-file-action--danger"
                onClick={() => setConfirmingDelete(true)}
              >
                Delete
              </button>
            </>
          ) : null}
          </div>
        )
      ) : null}
    </li>
  )
}

export function ServedFiles({
  files,
  toolCalls,
  downloads,
  actions,
}: {
  files: StoredFileRef[]
  toolCalls: ToolCall[] | undefined
  downloads: DownloadMap
  actions?: FileActions
}) {
  return (
    <ul className="served-files">
      {files.map((file) => (
        <ServedFileRow
          key={file.id}
          file={file}
          caption={
            file.toolCallId ? servedFileCaption(toolCalls, file.toolCallId) : undefined
          }
          download={downloads[file.id]}
          actions={actions}
        />
      ))}
    </ul>
  )
}
