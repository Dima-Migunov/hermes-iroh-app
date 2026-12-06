import {
  createContext,
  memo,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from 'react'
import ReactMarkdown, { type Options as MarkdownOptions } from 'react-markdown'
import rehypeHighlight from 'rehype-highlight'
import rehypeSanitize from 'rehype-sanitize'
import remarkBreaks from 'remark-breaks'
import remarkGfm from 'remark-gfm'
import type {
  DownloadState,
  StoredAttachment,
  StoredFileRef,
  StoredMessage,
  ToolCall,
} from '@shared/protocol'
import type { IpcApi } from '@shared/ipc'
import {
  AuiConfig,
  AuiProvider,
  MessagePrimitive,
  MessageProvider,
  Tools,
  fromThreadMessageLike,
  useAui,
  type MessageStatus,
  type ThreadMessageLike,
  type ToolCallMessagePartProps,
  type ToolDefinition,
} from '@assistant-ui/react'
import { answerMessageSummary } from '../answerMessage'
import { formatAttachmentSize } from '../attachments'
import {
  PREVIEW_MAX_BYTES,
  downloadPercent,
  previewMime,
  servedFileCaption,
  type DownloadMap,
  type FileActions,
} from '../fileDownloads'
import {
  TOOLTIP_MARGIN_PX,
  TOOLTIP_MAX_WIDTH_PX,
  placeTooltip,
  type TooltipPlacement,
} from '../transcriptGeometry'
import {
  TRUNCATED_ARGUMENTS_NOTE,
  describeToolCall,
  formatToolArguments,
} from '../toolCalls'
import { GenerativeUiAvailabilityContext } from '../generativeUi'
import { buildAssistantContent } from '../threadMessageContent'
import { toAssistantStatus } from '../threadMessages'
import { CopyButton } from './CopyButton'
import { Button } from '@/components/ui/button'

interface MessageItemProps {
  message: StoredMessage
  index?: number
  sessionId?: string | null
  attachmentRead?: IpcApi['attachmentRead']
  pendingUiIds?: ReadonlySet<string>
  toolkit?: Record<string, ToolDefinition>
  registerTools?: boolean
  downloads?: DownloadMap
  fileActions?: FileActions
  onCopy: (text: string) => Promise<void>
}

const EMPTY_PENDING_UI_IDS: ReadonlySet<string> = new Set()
const EMPTY_DOWNLOADS: DownloadMap = {}

const REMARK_PLUGINS: MarkdownOptions['remarkPlugins'] = [remarkGfm, remarkBreaks]
const REHYPE_PLUGINS: MarkdownOptions['rehypePlugins'] = [rehypeSanitize, rehypeHighlight]
const MARKDOWN_COMPONENTS: MarkdownOptions['components'] = {
  pre: ({ children }) => <pre className="markdown-code-block">{children}</pre>,
  table: ({ children }) => (
    <div className="markdown-table-wrap">
      <table>{children}</table>
    </div>
  ),
}

const TIME_FORMAT = new Intl.DateTimeFormat(undefined, {
  hour: '2-digit',
  minute: '2-digit',
})

function formatTime(value: string): string {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return ''
  return TIME_FORMAT.format(date)
}

function fallbackViewport(): {
  top: number
  bottom: number
  left: number
  right: number
} {
  const width = typeof window === 'undefined' ? 0 : window.innerWidth
  const height = typeof window === 'undefined' ? 0 : window.innerHeight
  return { top: 0, bottom: height, left: 0, right: width }
}

interface ToolProgressLineProps {
  call: ToolCall
  text: string
  open: boolean
  onOpen: () => void
  onClose: () => void
}

function ToolProgressLine({ call, text, open, onOpen, onClose }: ToolProgressLineProps) {
  const rowRef = useRef<HTMLButtonElement>(null)
  const tooltipRef = useRef<HTMLDivElement>(null)
  const descriptionId = useId()
  const [placement, setPlacement] = useState<TooltipPlacement | null>(null)

  useLayoutEffect(() => {
    if (!open) {
      setPlacement(null)
      return
    }
    const row = rowRef.current
    const tooltip = tooltipRef.current
    if (!row || !tooltip) return

    const shell = row.closest('.transcript-shell')
    const updatePlacement = (): void => {
      const viewport = shell?.getBoundingClientRect() ?? fallbackViewport()
      const availableWidth = Math.max(
        0,
        viewport.right - viewport.left - TOOLTIP_MARGIN_PX * 2,
      )
      // Constrain the width before measuring so wrapped height, not the
      // unwrapped single-line height, decides which side the card fits on.
      tooltip.style.maxWidth = `${Math.min(TOOLTIP_MAX_WIDTH_PX, availableWidth)}px`
      const previousMaxHeight = tooltip.style.maxHeight
      tooltip.style.maxHeight = 'none'
      const height = tooltip.offsetHeight
      tooltip.style.maxHeight = previousMaxHeight
      setPlacement(
        placeTooltip(row.getBoundingClientRect(), viewport, {
          width: tooltip.offsetWidth,
          height,
        }),
      )
    }

    updatePlacement()
    const observer =
      shell && typeof ResizeObserver !== 'undefined' ? new ResizeObserver(updatePlacement) : null
    if (shell) observer?.observe(shell)
    window.addEventListener('resize', updatePlacement)
    return () => {
      observer?.disconnect()
      window.removeEventListener('resize', updatePlacement)
    }
  }, [open])

  useEffect(() => {
    if (!open) return
    const handleKeyDown = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') onClose()
    }
    const handleScroll = (event: Event): void => {
      const tooltip = tooltipRef.current
      const target = event.target
      if (tooltip && target instanceof Node && tooltip.contains(target)) return
      onClose()
    }
    document.addEventListener('keydown', handleKeyDown)
    document.addEventListener('scroll', handleScroll, true)
    return () => {
      document.removeEventListener('keydown', handleKeyDown)
      document.removeEventListener('scroll', handleScroll, true)
    }
  }, [open, onClose])

  const handlePointerEnter = (event: ReactPointerEvent<HTMLDivElement>): void => {
    if (event.pointerType === 'touch') return
    onOpen()
  }

  const handlePointerLeave = (event: ReactPointerEvent<HTMLDivElement>): void => {
    if (event.pointerType === 'touch') return
    onClose()
  }

  return (
    <div
      className="tool-progress"
      onPointerEnter={handlePointerEnter}
      onPointerLeave={handlePointerLeave}
    >
      <Button
        ref={rowRef}
        type="button"
        className={open ? 'tool-progress__row tool-progress__row--active' : 'tool-progress__row'}
        aria-describedby={descriptionId}
        onFocus={onOpen}
        onBlur={onClose}
        onClick={onOpen}
      >
        {text}
      </Button>
      <span id={descriptionId} className="visually-hidden">
        {describeToolCall(call)}
      </span>
      {open ? (
        <div
          ref={tooltipRef}
          className="tool-progress__tooltip"
          role="tooltip"
          aria-hidden="true"
          data-placement={placement?.above ? 'above' : 'below'}
          style={{
            top: placement ? `${placement.top}px` : undefined,
            left: placement ? `${placement.left}px` : undefined,
            maxWidth: placement ? `${placement.maxWidth}px` : undefined,
            maxHeight: placement ? `${placement.maxHeight}px` : undefined,
            visibility: placement ? 'visible' : 'hidden',
          }}
        >
          <span className="tool-progress__tooltip-name">{call.name}</span>
          <div className="tool-progress__tooltip-arguments">
            {formatToolArguments(call.arguments)}
          </div>
          {call.truncated ? (
            <p className="tool-progress__tooltip-truncated">{TRUNCATED_ARGUMENTS_NOTE}</p>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}

const PREVIEW_CACHE_BYTES = 32 * 1024 * 1024

class BoundedPreviewCache {
  private entries = new Map<string, string>()
  private bytes = 0

  get size(): number {
    return this.entries.size
  }

  get(key: string): string | undefined {
    const value = this.entries.get(key)
    if (value === undefined) return undefined
    // Refresh recency so the oldest entry is the one evicted.
    this.entries.delete(key)
    this.entries.set(key, value)
    return value
  }

  set(key: string, value: string): void {
    if (value.length > PREVIEW_CACHE_BYTES) return
    const existing = this.entries.get(key)
    if (existing !== undefined) {
      this.bytes -= existing.length
      this.entries.delete(key)
    }
    this.entries.set(key, value)
    this.bytes += value.length
    while (this.bytes > PREVIEW_CACHE_BYTES) {
      const oldest = this.entries.entries().next().value
      if (!oldest) break
      this.entries.delete(oldest[0])
      this.bytes -= oldest[1].length
    }
  }

  delete(key: string): void {
    const existing = this.entries.get(key)
    if (existing === undefined) return
    this.entries.delete(key)
    this.bytes -= existing.length
  }

  clear(prefix?: string): void {
    if (prefix === undefined) {
      this.entries.clear()
      this.bytes = 0
      return
    }
    for (const key of [...this.entries.keys()]) {
      if (key.startsWith(prefix)) this.delete(key)
    }
  }
}

export const attachmentPreviewCache = new BoundedPreviewCache()
export const downloadPreviewCache = new BoundedPreviewCache()

export function clearAttachmentPreviewCache(sessionId?: string): void {
  attachmentPreviewCache.clear(sessionId ? `${sessionId}:` : undefined)
}

export function clearDownloadPreviewCache(fileId?: string): void {
  if (fileId) downloadPreviewCache.delete(fileId)
  else downloadPreviewCache.clear()
}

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

function MessageAttachments({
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

function ServedFiles({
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
          caption={servedFileCaption(toolCalls, file.toolCallId)}
          download={downloads[file.id]}
          actions={actions}
        />
      ))}
    </ul>
  )
}

function MarkdownView({ text }: { text: string }) {
  return (
    <div className="markdown">
      <ReactMarkdown
        remarkPlugins={REMARK_PLUGINS}
        rehypePlugins={REHYPE_PLUGINS}
        components={MARKDOWN_COMPONENTS}
      >
        {text}
      </ReactMarkdown>
    </div>
  )
}

interface ToolLineContextValue {
  content: string
  activeLine: number | null
  setActiveLine(lineIndex: number | null): void
}

const ToolLineContext = createContext<ToolLineContextValue | null>(null)

function NativeToolLine({ props }: { props: ToolCallMessagePartProps }) {
  const context = useContext(ToolLineContext)
  if (!context) return null
  const { content, activeLine, setActiveLine } = context
  const hermes = props.providerMetadata?.hermes as
    | { lineIndex?: unknown; truncated?: unknown }
    | undefined
  const lineIndex =
    typeof hermes?.lineIndex === 'number' && hermes.lineIndex >= 0 ? hermes.lineIndex : -1
  if (lineIndex < 0) return null
  const text = content.split('\n')[lineIndex] ?? ''
  if (text.trim().length === 0) return null
  const call: ToolCall = {
    id: props.toolCallId,
    name: props.toolName,
    arguments: props.args,
    truncated: hermes?.truncated === true,
    lineIndex,
  }
  return (
    <ToolProgressLine
      call={call}
      text={text}
      open={activeLine === lineIndex}
      onOpen={() => setActiveLine(lineIndex)}
      onClose={() => setActiveLine(null)}
    />
  )
}

const OrdinaryToolFallback = memo(function OrdinaryToolFallback(
  props: ToolCallMessagePartProps,
) {
  return <NativeToolLine props={props} />
})

function MarkdownPart({ text }: { text: string }) {
  return <MarkdownView text={text} />
}

export const MessageItem = memo(function MessageItem({
  message,
  index = 0,
  sessionId = null,
  attachmentRead,
  pendingUiIds = EMPTY_PENDING_UI_IDS,
  toolkit,
  registerTools = true,
  downloads = EMPTY_DOWNLOADS,
  fileActions,
  onCopy,
}: MessageItemProps) {
  const isUser = message.role === 'user'
  const [activeLine, setActiveLine] = useState<number | null>(null)
  const displayContent = isUser
    ? (answerMessageSummary(message.content) ?? message.content)
    : message.content
  const attachments = isUser ? (message.attachments ?? []) : []
  const pendingUi =
    !isUser &&
    (message.toolCalls ?? []).some(
      (call) => call.id !== undefined && pendingUiIds.has(call.id),
    )
  const status: MessageStatus = pendingUi
    ? { type: 'requires-action', reason: 'interrupt' }
    : isUser
      ? { type: 'complete', reason: 'unknown' }
      : toAssistantStatus(message)
  const toolComponents = useMemo(
    () =>
      toolkit
        ? Object.fromEntries(
            Object.entries(toolkit).map(([name, tool]) => [name, tool.render]),
          )
        : undefined,
    [toolkit],
  )
  const partComponents = useMemo(
    () => ({
      Text: MarkdownPart,
      tools: {
        ...(toolComponents ? { by_name: toolComponents } : {}),
        Fallback: OrdinaryToolFallback,
      },
    }),
    [toolComponents],
  )
  const parentAui = useAui()
  const messageAuiConfig = useMemo(
    () => AuiConfig({ tools: Tools({ toolkit: toolkit ?? {} }) }),
    [toolkit],
  )
  const threadMessage = useMemo(() => {
    const content: ThreadMessageLike['content'] = isUser
      ? message.content
      : buildAssistantContent(message.content, message.toolCalls ?? [], message.id)
    return fromThreadMessageLike(
      {
        id: message.id,
        role: message.role,
        createdAt: new Date(message.createdAt),
        content,
        ...(isUser ? {} : { status }),
      },
      message.id,
      { type: 'complete', reason: 'unknown' },
    )
  }, [isUser, message, status])

  return (
    <li className={`message message--${message.role}`} data-message-id={message.id}>
      <header className="message-header">
        <span className="message-author">{isUser ? 'You' : 'Assistant'}</span>
        <time className="message-time" dateTime={message.createdAt}>
          {formatTime(message.createdAt)}
        </time>
        {!isUser && message.status === 'complete' && message.content.length > 0 ? (
          <CopyButton text={message.content} label="Copy answer" onCopy={onCopy} />
        ) : null}
      </header>

      {attachments.length > 0 ? (
        <MessageAttachments
          attachments={attachments}
          sessionId={sessionId}
          attachmentRead={attachmentRead}
        />
      ) : null}

      {!isUser &&
      message.content.length === 0 &&
      (message.toolCalls?.length ?? 0) === 0 &&
      (message.files?.length ?? 0) === 0 &&
      message.status === 'streaming' &&
      !pendingUi ? (
        <p className="thinking">Assistant is responding…</p>
      ) : isUser ? (
        displayContent.trim().length === 0 ? null : <MarkdownView text={displayContent} />
      ) : (
        <div className="message-body">
          {(() => {
            const body = (
              <MessageProvider message={threadMessage} index={index}>
                <ToolLineContext.Provider
                  value={{ content: message.content, activeLine, setActiveLine }}
                >
                  <GenerativeUiAvailabilityContext.Provider value={pendingUiIds}>
                    <MessagePrimitive.Parts components={partComponents} />
                  </GenerativeUiAvailabilityContext.Provider>
                </ToolLineContext.Provider>
              </MessageProvider>
            )
            return registerTools ? (
              <AuiProvider extends={parentAui} config={messageAuiConfig}>
                {body}
              </AuiProvider>
            ) : (
              body
            )
          })()}
        </div>
      )}

      {!isUser && (message.files?.length ?? 0) > 0 ? (
        <ServedFiles
          files={message.files ?? []}
          toolCalls={message.toolCalls}
          downloads={downloads}
          actions={fileActions}
        />
      ) : null}

      {message.status === 'streaming' ? (
        <span className="streaming-caret" aria-hidden="true" />
      ) : null}

      {message.status === 'failed' ? (
        <p className="message-status message-status--error" role="alert">
          Failed: {message.error?.message ?? 'The request failed.'}
        </p>
      ) : null}

      {message.status === 'interrupted' ? (
        <p className="message-status">Response interrupted before completion.</p>
      ) : null}
    </li>
  )
})
