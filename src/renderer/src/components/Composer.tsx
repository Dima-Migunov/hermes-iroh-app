import {
  useEffect,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type RefObject,
} from 'react'
import type { ResponseMetadata } from '@shared/protocol'
import type { IpcApi } from '@shared/ipc'
import { composerAction, isSubmittable } from '../composer'
import {
  MAX_ATTACHMENT_COUNT,
  fileToAttachment,
  formatAttachmentSize,
  isValidAttachmentCount,
  isValidTotalAttachmentSize,
  type PendingAttachment,
} from '../attachments'
import { ComposerMetadata } from './ComposerMetadata'
import { Button } from '@/components/ui/button'
import { Label } from '@/components/ui/label'

function carriesFiles(event: DragEvent<HTMLFormElement>): boolean {
  return event.dataTransfer.types.includes('Files')
}

const ATTACHMENTS_UNSUPPORTED =
  'Update the Hermes Iroh-channel server to a version that supports attachments.'

interface ComposerProps {
  disabled: boolean
  generating: boolean
  metadata?: ResponseMetadata
  onSend: (text: string, attachments: PendingAttachment[]) => Promise<boolean>
  onStop: () => void
  attachmentSupported?: IpcApi['attachmentSupported']
  readClipboardImage?: IpcApi['clipboardReadImage']
  inputRef?: RefObject<HTMLTextAreaElement | null>
  inputId?: string
  draftFill?: { text: string; nonce: number } | null
}

export function Composer({
  disabled,
  generating,
  metadata,
  onSend,
  onStop,
  attachmentSupported,
  readClipboardImage,
  inputRef,
  inputId = 'composer-input',
  draftFill,
}: ComposerProps) {
  const [text, setText] = useState('')
  const [submitting, setSubmitting] = useState(false)
  const [attachments, setAttachments] = useState<PendingAttachment[]>([])
  const [attachmentError, setAttachmentError] = useState<string | null>(null)
  const [dragging, setDragging] = useState(false)
  const fileInputRef = useRef<HTMLInputElement>(null)
  const dragDepth = useRef(0)

  // Suggestion chips fill the draft from outside; the nonce re-triggers the
  // effect even when the text is unchanged.
  useEffect(() => {
    if (!draftFill) return
    setText(draftFill.text)
  }, [draftFill])

  const addFiles = async (files: File[]): Promise<void> => {
    let next = attachments
    let error: string | null = null

    for (const file of files) {
      if (!isValidAttachmentCount(next.length + 1)) {
        error = `You can attach at most ${MAX_ATTACHMENT_COUNT} files.`
        break
      }

      try {
        const attachment = await fileToAttachment(file)
        const total = next.reduce((sum, item) => sum + item.size, 0) + attachment.size
        if (!isValidTotalAttachmentSize(total)) {
          error = 'Attachments exceed the 25 MiB total limit.'
          continue
        }
        next = [...next, attachment]
      } catch (cause) {
        error = cause instanceof Error ? cause.message : 'Attachment could not be read.'
      }
    }

    setAttachments(next)
    setAttachmentError(error)
  }

  const paste = (event: ClipboardEvent<HTMLTextAreaElement>): void => {
    const files = Array.from(event.clipboardData.files)
    for (const item of Array.from(event.clipboardData.items)) {
      if (item.kind !== 'file') continue
      const file = item.getAsFile()
      if (file) files.push(file)
    }

    if (files.length > 0) {
      event.preventDefault()
      void addFiles(files)
      return
    }

    if (event.clipboardData.getData('text/plain').length > 0 || !readClipboardImage) return
    event.preventDefault()
    void readClipboardImage()
      .then((image) => {
        if (!image) return
        const binary = atob(image.data)
        const bytes = Uint8Array.from(binary, (character) => character.charCodeAt(0))
        return addFiles([new File([bytes], 'clipboard.png', { type: image.mime })])
      })
      .catch(() => setAttachmentError('Clipboard image could not be read.'))
  }

  const removeAttachment = (id: string): void => {
    setAttachments((current) => current.filter((attachment) => attachment.id !== id))
  }

  const submit = async (): Promise<void> => {
    if (
      disabled ||
      submitting ||
      (!isSubmittable(text) && attachments.length === 0)
    ) {
      return
    }

    const value = text
    const pending = attachments
    setSubmitting(true)

    if (pending.length > 0 && attachmentSupported) {
      try {
        if (!(await attachmentSupported())) {
          setAttachmentError(ATTACHMENTS_UNSUPPORTED)
          setSubmitting(false)
          return
        }
      } catch {
        setAttachmentError('Could not check attachment support. Try again.')
        setSubmitting(false)
        return
      }
    }

    setText('')
    setAttachments([])
    setAttachmentError(null)

    let started = false
    try {
      started = await onSend(value, pending)
    } catch {
      started = false
    } finally {
      setSubmitting(false)
    }

    if (!started) {
      setText((current) => (current.length > 0 ? current : value))
      setAttachments((current) => (current.length > 0 ? current : pending))
    }
  }

  return (
    <form
      className={`composer${dragging ? ' composer--dragging' : ''}${
        generating ? ' composer--generating' : ''
      }`}
      onSubmit={(event) => {
        event.preventDefault()
        void submit()
      }}
      onDragEnter={(event) => {
        if (!carriesFiles(event)) return
        event.preventDefault()
        dragDepth.current += 1
        setDragging(true)
      }}
      onDragOver={(event) => {
        if (!carriesFiles(event)) return
        event.preventDefault()
        event.dataTransfer.dropEffect = 'copy'
      }}
      onDragLeave={(event) => {
        if (!carriesFiles(event)) return
        dragDepth.current = Math.max(0, dragDepth.current - 1)
        if (dragDepth.current === 0) setDragging(false)
      }}
      onDrop={(event) => {
        if (!carriesFiles(event)) return
        event.preventDefault()
        dragDepth.current = 0
        setDragging(false)
        void addFiles(Array.from(event.dataTransfer.files))
      }}
    >
      {dragging ? <p className="composer-drop-hint">Drop files to attach</p> : null}
      <Label className="visually-hidden" htmlFor={inputId}>
        Message
      </Label>
      <input
        ref={fileInputRef}
        type="file"
        multiple
        hidden
        disabled={disabled}
        onChange={(event) => {
          const files = Array.from(event.currentTarget.files ?? [])
          event.currentTarget.value = ''
          void addFiles(files)
        }}
      />
      {attachments.length > 0 || attachmentError ? (
        <div className="composer-attachments">
          {attachments.length > 0 ? (
            <ul className="pending-attachments" aria-label="Pending attachments">
              {attachments.map((attachment) => (
                <li key={attachment.id} className="pending-attachment">
                  {attachment.kind === 'image' && attachment.previewUrl ? (
                    <img
                      className="pending-attachment-thumbnail"
                      src={attachment.previewUrl}
                      alt=""
                      width={48}
                      height={48}
                    />
                  ) : (
                    <span className="pending-attachment-chip" aria-hidden="true">
                      File
                    </span>
                  )}
                  <span className="pending-attachment-name">{attachment.name}</span>
                  <span className="pending-attachment-size">
                    {formatAttachmentSize(attachment.size)}
                  </span>
                  <Button
                    type="button"
                    className="secondary-button pending-attachment-remove"
                    aria-label={`Remove ${attachment.name}`}
                    title={`Remove ${attachment.name}`}
                    onClick={() => removeAttachment(attachment.id)}
                  >
                    ×
                  </Button>
                </li>
              ))}
            </ul>
          ) : null}
          {attachmentError ? (
            <p className="composer-attachment-error" role="alert">
              {attachmentError}
            </p>
          ) : null}
        </div>
      ) : null}
      <div className="composer-field">
        <textarea
          ref={inputRef}
          id={inputId}
          value={text}
          onChange={(event) => setText(event.target.value)}
          onPaste={paste}
          onKeyDown={(event) => {
            const action = composerAction({
              key: event.key,
              shiftKey: event.shiftKey,
              isComposing: event.nativeEvent.isComposing,
            })
            if (action === 'send') {
              event.preventDefault()
              void submit()
            }
          }}
          placeholder={disabled ? 'Waiting for a session…' : 'Ask the agent…'}
          rows={3}
          disabled={disabled}
        />
        <button
          type={generating ? 'button' : 'submit'}
          className={
            generating
              ? 'primary-button composer-send-button stop-button'
              : 'primary-button composer-send-button'
          }
          onClick={generating ? onStop : undefined}
          onMouseDown={(event) => event.preventDefault()}
          aria-label={generating ? 'Stop' : 'Send'}
          title={generating ? 'Stop' : 'Send'}
        >
          {generating ? (
            <svg
              className="composer-stop-icon"
              viewBox="0 0 14 14"
              width="14"
              height="14"
              aria-hidden="true"
              focusable="false"
            >
              <rect x="1" y="1" width="12" height="12" rx="1.5" fill="currentColor" />
            </svg>
          ) : (
            '↑'
          )}
        </button>
      </div>
      <div className="composer-actions">
        <Button
          type="button"
          className="secondary-button composer-attach-button"
          aria-label="Attach files"
          title="Attach files"
          onClick={() => fileInputRef.current?.click()}
          disabled={disabled}
        >
          Attach
        </Button>
        <span className="composer-hint">
          {generating
            ? 'Escape to stop the response'
            : 'Enter to send · Shift+Enter for a new line'}
        </span>
        <ComposerMetadata metadata={metadata} />
      </div>
    </form>
  )
}
