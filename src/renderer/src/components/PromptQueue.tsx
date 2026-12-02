import { useEffect, useRef, useState } from 'react'
import type { PendingAttachment } from '../attachments'
import { Button } from '@/components/ui/button'

export interface QueuedDraft {
  id: string
  text: string
  attachments: PendingAttachment[]
}

interface PromptQueueProps {
  queued: QueuedDraft[]
  onRemove: (id: string) => void
}

function preview(draft: QueuedDraft): string {
  return draft.text.trim().length > 0 ? draft.text.trim() : 'Attachment'
}

export function PromptQueue({ queued, onRemove }: PromptQueueProps) {
  const previous = useRef<QueuedDraft[]>([])
  const [announcement, setAnnouncement] = useState('')

  useEffect(() => {
    const before = previous.current
    previous.current = queued
    if (queued.length > before.length) {
      const added = queued.find((draft) => !before.some((item) => item.id === draft.id))
      if (added) setAnnouncement(`Queued: ${preview(added)}`)
    } else if (queued.length < before.length) {
      const removed = before.find((draft) => !queued.some((item) => item.id === draft.id))
      if (removed) setAnnouncement(`Removed queued message: ${preview(removed)}`)
    }
  }, [queued])

  return (
    <>
      <p className="visually-hidden" role="status" aria-live="polite">
        {announcement}
      </p>
      {queued.length > 0 ? (
        <section className="prompt-queue" aria-label="Queued messages">
          <ul className="prompt-queue-list">
            {queued.map((draft) => {
              const text = preview(draft)
              const image = draft.attachments.find(
                (attachment) => attachment.kind === 'image' && attachment.previewUrl,
              )
              return (
                <li key={draft.id} className="prompt-queue-item">
                  {image ? (
                    <img
                      className="prompt-queue-thumbnail"
                      src={image.previewUrl}
                      alt=""
                      width={32}
                      height={32}
                    />
                  ) : null}
                  <span className="prompt-queue-text" title={text}>
                    {text}
                  </span>
                  {draft.attachments.length > 0 ? (
                    <span className="prompt-queue-count">
                      {draft.attachments.length === 1
                        ? '1 attachment'
                        : `${draft.attachments.length} attachments`}
                    </span>
                  ) : null}
                  <Button
                    type="button"
                    className="secondary-button prompt-queue-remove"
                    aria-label={`Remove queued message ${text}`}
                    title="Remove from queue"
                    onClick={() => onRemove(draft.id)}
                  >
                    ×
                  </Button>
                </li>
              )
            })}
          </ul>
        </section>
      ) : null}
    </>
  )
}
