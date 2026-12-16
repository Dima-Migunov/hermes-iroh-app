import {
  useEffect,
  useId,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type RefObject,
} from 'react'
import type { ResponseMetadata, SlashCommand } from 'hermes-app-common'
import type { IpcApi } from '@shared/ipc'
import {
  composerAction,
  isSubmittable,
  matchesSlashCommand,
  slashCommandQuery,
} from 'hermes-app-common'
import {
  MAX_ATTACHMENT_COUNT,
  fileIdentity,
  fileToAttachment,
  formatAttachmentSize,
  isValidAttachmentCount,
  isValidTotalAttachmentSize,
  type PendingAttachment,
} from 'hermes-app-common'
import { ComposerMetadata } from 'hermes-app-common'
import { Button } from 'hermes-app-common'
import { Label } from 'hermes-app-common'

function carriesFiles(event: DragEvent<HTMLFormElement>): boolean {
  return event.dataTransfer.types.includes('Files')
}

/** Unsent composer content, preserved when a workspace is released. */
export interface ComposerDraft {
  text: string
  attachments: PendingAttachment[]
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
  serverCommands?: IpcApi['serverCommands']
  readClipboardImage?: IpcApi['clipboardReadImage']
  model?: string | null
  modelProvider?: string | null
  modelMode?: string | null
  modelSupported?: boolean
  modelDisabled?: boolean
  onOpenModelPicker?: () => void
  inputRef?: RefObject<HTMLTextAreaElement | null>
  inputId?: string
  draftFill?: { text: string; nonce: number } | null
  promptHistory?: IpcApi['promptHistory']
  initialDraft?: ComposerDraft
  onDraftChange?: (draft: ComposerDraft) => void
}

export function Composer({
  disabled,
  generating,
  metadata,
  onSend,
  onStop,
  attachmentSupported,
  serverCommands,
  readClipboardImage,
  model,
  modelProvider,
  modelMode,
  modelSupported,
  modelDisabled,
  onOpenModelPicker,
  inputRef,
  inputId = 'composer-input',
  draftFill,
  promptHistory,
  initialDraft,
  onDraftChange,
}: ComposerProps) {
  const [text, setText] = useState(() => initialDraft?.text ?? '')
  const [submitting, setSubmitting] = useState(false)
  const [attachments, setAttachments] = useState<PendingAttachment[]>(
    () => initialDraft?.attachments ?? [],
  )
  const [attachmentError, setAttachmentError] = useState<string | null>(null)
  const [dragging, setDragging] = useState(false)
  const [commands, setCommands] = useState<SlashCommand[] | null>(null)
  const [commandIndex, setCommandIndex] = useState(0)
  const [commandMenuDismissed, setCommandMenuDismissed] = useState(false)
  const commandsRequested = useRef(false)
  const commandMenuId = useId()
  const commandMenuRef = useRef<HTMLUListElement>(null)
  const fileInputRef = useRef<HTMLInputElement>(null)
  const dragDepth = useRef(0)
  const attachmentsRef = useRef<PendingAttachment[]>([])
  const additionQueue = useRef<Promise<void>>(Promise.resolve())
  const draftGeneration = useRef(0)
  const historyEntries = useRef<string[]>([])
  const historyIndex = useRef<number | null>(null)
  const historyLoading = useRef(false)
  const historyRequest = useRef(0)

  const resetHistory = (): void => {
    historyEntries.current = []
    historyIndex.current = null
    historyLoading.current = false
    historyRequest.current += 1
  }

  const startHistory = (): void => {
    if (!promptHistory || historyLoading.current) return
    historyLoading.current = true
    const request = ++historyRequest.current
    void promptHistory()
      .then((entries) => {
        if (request !== historyRequest.current) return
        historyLoading.current = false
        if (entries.length === 0 || attachmentsRef.current.length > 0) return
        historyEntries.current = entries
        historyIndex.current = 0
        setText(entries[0] ?? '')
      })
      .catch(() => {
        if (request === historyRequest.current) historyLoading.current = false
      })
  }

  useEffect(
    () => () => {
      // Drop an in-flight read when the composer unmounts.
      historyRequest.current += 1
    },
    [],
  )

  // Suggestion chips fill the draft from outside; the nonce re-triggers the
  // effect even when the text is unchanged.
  useEffect(() => {
    if (!draftFill) return
    resetHistory()
    setText(draftFill.text)
  }, [draftFill])

  // The owner keeps the latest draft so a released workspace can restore it.
  useEffect(() => {
    onDraftChange?.({ text, attachments })
  }, [attachments, onDraftChange, text])

  const commandQuery = slashCommandQuery(text)
  const commandMatches =
    commands === null || commandQuery === null
      ? []
      : commands.filter((command) => matchesSlashCommand(command, commandQuery))
  const commandMenuOpen = !commandMenuDismissed && commandMatches.length > 0
  const activeCommandIndex = commandMenuOpen
    ? Math.min(commandIndex, commandMatches.length - 1)
    : -1

  // The catalog is fetched on the first `/` only; a failed probe leaves slash
  // text as ordinary input until the next run.
  useEffect(() => {
    if (commandQuery === null || commands !== null || commandsRequested.current) return
    commandsRequested.current = true
    if (!serverCommands) {
      setCommands([])
      return
    }
    void serverCommands()
      .then(setCommands)
      .catch(() => setCommands([]))
  }, [commandQuery, commands, serverCommands])

  useEffect(() => {
    setCommandIndex(0)
  }, [commandQuery])

  // Focus stays in the textarea, so the browser does not reveal the active
  // option on its own; scroll only as far as needed to keep it visible.
  useEffect(() => {
    if (activeCommandIndex < 0) return
    commandMenuRef.current
      ?.querySelector('[aria-selected="true"]')
      ?.scrollIntoView({ block: 'nearest' })
  }, [activeCommandIndex])

  const applyAttachments = (next: PendingAttachment[]): void => {
    resetHistory()
    attachmentsRef.current = next
    setAttachments(next)
  }

  const addFilesNow = async (
    files: File[],
    generation: number,
  ): Promise<void> => {
    let error: string | null = null

    for (const file of files) {
      // The draft was submitted or reset while an earlier file was still reading.
      if (draftGeneration.current !== generation) return
      const key = fileIdentity(file)
      if (attachmentsRef.current.some((attachment) => attachment.sourceKey === key)) {
        continue
      }
      const current = attachmentsRef.current
      if (!isValidAttachmentCount(current.length + 1)) {
        error = `You can attach at most ${MAX_ATTACHMENT_COUNT} files.`
        break
      }

      try {
        const attachment = await fileToAttachment(file)
        // Re-read after the async read so a removal or another addition is respected.
        const latest = attachmentsRef.current
        if (draftGeneration.current !== generation) return
        if (!isValidAttachmentCount(latest.length + 1)) {
          error = `You can attach at most ${MAX_ATTACHMENT_COUNT} files.`
          break
        }
        const total = latest.reduce((sum, item) => sum + item.size, 0) + attachment.size
        if (!isValidTotalAttachmentSize(total)) {
          error = 'Attachments exceed the 25 MiB total limit.'
          continue
        }
        applyAttachments([...latest, { ...attachment, sourceKey: key }])
      } catch (cause) {
        error = cause instanceof Error ? cause.message : 'Attachment could not be read.'
      }
    }

    if (draftGeneration.current === generation) setAttachmentError(error)
  }

  // Additions are queued so two reads that start together cannot overwrite each other.
  const addFiles = (files: File[]): Promise<void> => {
    const generation = draftGeneration.current
    const task = additionQueue.current.then(() => addFilesNow(files, generation))
    additionQueue.current = task.catch(() => undefined)
    return task
  }

  const paste = (event: ClipboardEvent<HTMLTextAreaElement>): void => {
    const seen = new Set<string>()
    const files: File[] = []
    const add = (file: File): void => {
      const key = fileIdentity(file)
      if (seen.has(key)) return
      seen.add(key)
      files.push(file)
    }
    for (const file of Array.from(event.clipboardData.files)) add(file)
    for (const item of Array.from(event.clipboardData.items)) {
      if (item.kind !== 'file') continue
      const file = item.getAsFile()
      if (file) add(file)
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
    applyAttachments(attachmentsRef.current.filter((attachment) => attachment.id !== id))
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
    let pending = attachmentsRef.current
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
    // Additions/removals that landed during the support probe are part of this send.
    pending = attachmentsRef.current
    if (!isSubmittable(value) && pending.length === 0) {
      setSubmitting(false)
      return
    }

    setText('')
    setAttachments([])
    attachmentsRef.current = []
    draftGeneration.current += 1
    resetHistory()
    setAttachmentError(null)

    let started = false
    try {
      started = await onSend(value, pending)
    } catch (cause) {
      setAttachmentError(
        cause instanceof Error ? cause.message : 'The draft could not be sent.',
      )
      started = false
    } finally {
      setSubmitting(false)
    }

    if (!started) {
      // Restore the draft unless a newer edit already replaced it.
      setText((current) => (current.length > 0 ? current : value))
      if (attachmentsRef.current.length === 0) applyAttachments(pending)
    }
  }

  const insertCommand = (command: SlashCommand): void => {
    // Insertion never sends; the trailing space closes the menu and leaves the
    // caret at the end of the command token.
    resetHistory()
    setText(`/${command.name} `)
    document.getElementById(inputId)?.focus()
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
        {commandMenuOpen ? (
          <ul
            ref={commandMenuRef}
            className="composer-command-menu"
            id={commandMenuId}
            role="listbox"
            aria-label="Slash commands"
          >
            {commandMatches.map((command, index) => (
              <li
                key={command.name}
                id={`${commandMenuId}-${index}`}
                role="option"
                aria-selected={index === activeCommandIndex}
                className={
                  index === activeCommandIndex
                    ? 'composer-command-option composer-command-option--active'
                    : 'composer-command-option'
                }
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => insertCommand(command)}
              >
                <span className="composer-command-name">/{command.name}</span>
                {command.argsHint ? (
                  <span className="composer-command-args">{command.argsHint}</span>
                ) : null}
                {command.description ? (
                  <span className="composer-command-description">{command.description}</span>
                ) : null}
              </li>
            ))}
          </ul>
        ) : null}
        <textarea
          ref={inputRef}
          id={inputId}
          value={text}
          role="combobox"
          aria-autocomplete="list"
          aria-expanded={commandMenuOpen}
          aria-controls={commandMenuOpen ? commandMenuId : undefined}
          aria-activedescendant={
            commandMenuOpen ? `${commandMenuId}-${activeCommandIndex}` : undefined
          }
          onChange={(event) => {
            resetHistory()
            setText(event.target.value)
            setCommandMenuDismissed(false)
          }}
          onPaste={paste}
          onKeyDown={(event) => {
            if (commandMenuOpen) {
              const active = commandMatches[activeCommandIndex]
              if (event.key === 'ArrowDown') {
                event.preventDefault()
                setCommandIndex((activeCommandIndex + 1) % commandMatches.length)
                return
              }
              if (event.key === 'ArrowUp') {
                event.preventDefault()
                setCommandIndex(
                  (activeCommandIndex - 1 + commandMatches.length) %
                    commandMatches.length,
                )
                return
              }
              if ((event.key === 'Enter' && !event.shiftKey) || event.key === 'Tab') {
                if (active) {
                  event.preventDefault()
                  insertCommand(active)
                }
                return
              }
              if (event.key === 'Escape') {
                // The workspace's global cancel handler must not stop the run.
                event.preventDefault()
                event.stopPropagation()
                setCommandMenuDismissed(true)
                return
              }
            }
            const plainArrow =
              (event.key === 'ArrowUp' || event.key === 'ArrowDown') &&
              !event.shiftKey &&
              !event.altKey &&
              !event.ctrlKey &&
              !event.metaKey &&
              !event.nativeEvent.isComposing
            if (plainArrow && !disabled && !submitting) {
              const index = historyIndex.current
              if (index !== null) {
                event.preventDefault()
                const entries = historyEntries.current
                if (event.key === 'ArrowUp') {
                  const next = Math.min(index + 1, entries.length - 1)
                  historyIndex.current = next
                  setText(entries[next] ?? '')
                } else if (index === 0) {
                  resetHistory()
                  setText('')
                } else {
                  const next = index - 1
                  historyIndex.current = next
                  setText(entries[next] ?? '')
                }
                return
              }
              if (
                event.key === 'ArrowUp' &&
                text.length === 0 &&
                attachmentsRef.current.length === 0 &&
                promptHistory
              ) {
                event.preventDefault()
                startHistory()
                return
              }
            }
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
        <div className="composer-field-footer">
          <Button
            type="button"
            className="composer-attach-button"
            aria-label="Attach files"
            title="Attach files"
            onClick={() => fileInputRef.current?.click()}
            disabled={disabled}
          >
            <svg
              viewBox="0 0 14 14"
              width="14"
              height="14"
              aria-hidden="true"
              focusable="false"
            >
              <path
                d="M7 2v10M2 7h10"
                stroke="currentColor"
                strokeWidth="1.5"
                strokeLinecap="round"
              />
            </svg>
          </Button>
          <ComposerMetadata
            metadata={metadata}
            modelControl={
              onOpenModelPicker && modelSupported !== false
                ? {
                    model: model ?? '',
                    provider: modelProvider ?? '',
                    mode: modelMode ?? undefined,
                    disabled: disabled || Boolean(modelDisabled),
                    onOpen: onOpenModelPicker,
                  }
                : undefined
            }
          />
        </div>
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
        <span className="composer-hint">
          {generating
            ? 'Escape to stop the response'
            : 'Enter to send · Shift+Enter for a new line'}
        </span>
      </div>
    </form>
  )
}
