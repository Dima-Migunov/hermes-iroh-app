import { useMemo, type ReactNode, type WheelEvent } from 'react'
import type { FileActions, StoredMessage } from 'hermes-app-common'
import { MessageItem } from 'hermes-app-common'
import type { IpcApi } from '@shared/ipc'
import type { DownloadMap, DownloadState } from '@shared/protocol'
import { useTranscriptScroll } from '../useTranscriptScroll'
import { useUserMessageRail } from '../useUserMessageRail'
import type { ToolDefinition } from '@assistant-ui/react'
import { UserMessageRail } from 'hermes-app-common'
import { Button } from 'hermes-app-common'

const EMPTY_PENDING_UI_IDS: ReadonlySet<string> = new Set()

function renderDownloadPathNote(download: DownloadState): ReactNode {
  return download.path ? (
    <span>{download.path === 'direct' ? 'Direct' : 'Relay'}</span>
  ) : null
}

interface TranscriptProps {
  messages: StoredMessage[]
  generating: boolean
  pendingUiIds?: ReadonlySet<string>
  sessionId: string | null
  attachmentRead?: IpcApi['attachmentRead']
  toolkit?: Record<string, ToolDefinition>
  registerTools?: boolean
  downloads?: DownloadMap
  fileActions?: FileActions
  onCopy: (text: string) => Promise<void>
  onSuggestion?: (text: string) => void
}

const SUGGESTIONS: readonly string[] = [
  'Summarize recent changes',
  'Draft a release note',
  'Explain how this codebase works',
  'What can you help me with?',
]

export function Transcript({
  messages,
  generating,
  pendingUiIds = EMPTY_PENDING_UI_IDS,
  sessionId,
  attachmentRead,
  toolkit,
  registerTools,
  downloads,
  fileActions,
  onCopy,
  onSuggestion,
}: TranscriptProps) {
  const visibleMessages = useMemo(
    () =>
      messages.filter(
        (message) =>
          message.role !== 'assistant' ||
          message.status === 'streaming' ||
          message.status === 'interrupted' ||
          message.content.length > 0 ||
          (message.toolCalls?.length ?? 0) > 0 ||
          (message.files?.length ?? 0) > 0,
      ),
    [messages],
  )
  const {
    containerRef,
    contentRef,
    onScroll,
    newMessageCount,
    hasUnseenActivity,
    returnToLatest,
    jumpToMessage,
  } = useTranscriptScroll(visibleMessages, sessionId)
  const { markers, railRight, railHeight } = useUserMessageRail(
    visibleMessages,
    sessionId,
    containerRef,
    contentRef,
  )

  const showNewMessages = newMessageCount > 0 || hasUnseenActivity
  const label =
    newMessageCount > 0 ? `New messages, ${newMessageCount} new` : 'New messages'

  const handleReturnToLatest = (): void => {
    returnToLatest()
    containerRef.current?.focus({ preventScroll: true })
  }

  const handleNavWheel = (event: WheelEvent<HTMLDivElement>): void => {
    const container = containerRef.current
    if (!container) return
    if (typeof container.scrollBy === 'function') {
      container.scrollBy({ top: event.deltaY })
    } else {
      container.scrollTop += event.deltaY
    }
  }

  return (
    <div className="transcript-shell">
      <div
        className={showNewMessages ? 'transcript transcript--has-new' : 'transcript'}
        ref={containerRef}
        onScroll={onScroll}
        role="log"
        tabIndex={0}
        aria-label="Conversation transcript"
        aria-live="polite"
        aria-busy={generating}
      >
        <div className="transcript-content" ref={contentRef}>
          {visibleMessages.length === 0 ? (
            <div className="empty-state">
              <h2>No messages yet</h2>
              <p>Connect to the server, then start the conversation below.</p>
              {onSuggestion ? (
                <div className="suggestion-chips" role="group" aria-label="Prompt suggestions">
                  {SUGGESTIONS.map((suggestion) => (
                    <Button
                      key={suggestion}
                      type="button"
                      className="suggestion-chip"
                      onClick={() => onSuggestion(suggestion)}
                    >
                      {suggestion}
                    </Button>
                  ))}
                </div>
              ) : null}
            </div>
          ) : (
            <ol className="message-list">
              {visibleMessages.map((message, index) => (
                <MessageItem
                  key={message.id}
                  index={index}
                  message={message}
                  sessionId={sessionId}
                  attachmentRead={attachmentRead}
                  pendingUiIds={pendingUiIds}
                  toolkit={toolkit}
                  registerTools={registerTools}
                  downloads={downloads}
                  fileActions={fileActions}
                  renderDownloadNote={renderDownloadPathNote}
                  onCopy={onCopy}
                />
              ))}
            </ol>
          )}
        </div>
      </div>

      {markers.length > 0 ? (
        <UserMessageRail
          markers={markers}
          railRight={railRight}
          railHeight={railHeight}
          onJump={jumpToMessage}
        />
      ) : null}

      {showNewMessages ? (
        <div className="transcript-nav" onWheel={handleNavWheel}>
          <Button
            type="button"
            className="new-messages-button"
            aria-label={label}
            onClick={handleReturnToLatest}
          >
            <span>New messages</span>
            {newMessageCount > 0 ? (
              <span className="new-messages-count" aria-hidden="true">
                {newMessageCount}
              </span>
            ) : null}
          </Button>
        </div>
      ) : null}
    </div>
  )
}
