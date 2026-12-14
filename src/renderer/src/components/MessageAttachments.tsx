import { useEffect, useState } from 'react'
import type { IpcApi } from '@shared/ipc'
import type { StoredAttachment } from 'hermes-app-common'
import { formatAttachmentSize } from 'hermes-app-common'
import { attachmentPreviewCache } from '../previewCache'

function AttachmentPreview({
  attachment,
  sessionId,
  read,
}: {
  attachment: StoredAttachment
  sessionId: string | null
  read?: IpcApi['attachmentRead']
}) {
  const key = sessionId ? `${sessionId}:${attachment.id}` : null
  const [src, setSrc] = useState<string | null>(() =>
    key ? (attachmentPreviewCache.get(key) ?? null) : null,
  )

  useEffect(() => {
    if (!key || !sessionId || !read) return
    const cached = attachmentPreviewCache.get(key)
    if (cached) {
      setSrc(cached)
      return
    }

    let active = true
    void read(sessionId, attachment.id)
      .then((data) => {
        if (!data || !active) return
        const url = `data:${attachment.mime};base64,${data}`
        attachmentPreviewCache.set(key, url)
        setSrc(url)
      })
      .catch(() => {
        // A failed read is not cached: the next mount retries it.
      })
    return () => {
      active = false
    }
  }, [attachment.id, attachment.mime, key, read, sessionId])

  if (!src) return <span className="message-attachment-thumbnail" aria-hidden="true" />
  return <img className="message-attachment-thumbnail" src={src} alt={attachment.name} />
}

export function MessageAttachments({
  attachments,
  sessionId,
  attachmentRead,
}: {
  attachments: StoredAttachment[]
  sessionId: string | null
  attachmentRead?: IpcApi['attachmentRead']
}) {
  return (
    <ul className="message-attachments">
      {attachments.map((attachment) => (
        <li
          key={attachment.id}
          className={`message-attachment message-attachment--${attachment.kind}`}
        >
          {attachment.kind === 'image' ? (
            <AttachmentPreview
              attachment={attachment}
              sessionId={sessionId}
              read={attachmentRead}
            />
          ) : (
            <span className="message-attachment-chip" aria-hidden="true">
              File
            </span>
          )}
          <span className="message-attachment-name">{attachment.name}</span>
          <span className="message-attachment-size">
            {formatAttachmentSize(attachment.size)}
          </span>
        </li>
      ))}
    </ul>
  )
}
