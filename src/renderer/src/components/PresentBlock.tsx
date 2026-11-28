import { Component, useRef, useState, type ReactNode } from 'react'
import {
  renderGenerativeUI,
  type Action,
  type GenerativeUIStatus,
} from '@assistant-ui/generative-ui/react'
import type { ToolCall } from '@shared/protocol'
import {
  presentLibrary,
  preparePresentPayload,
  type PresentUnavailableReason,
} from '../presentPayload'

const FALLBACK_REASONS: Record<PresentUnavailableReason, string> = {
  truncated: 'the payload was truncated',
  invalid: 'the payload is invalid',
  oversized: 'the payload exceeds the size or nesting limit',
  unsupported: 'it contains an unsupported component',
  rendering: 'rendering failed',
}

function PresentFallback({ reason }: { reason: PresentUnavailableReason }) {
  return (
    <p className="generative-ui__fallback" role="note">
      Interactive block unavailable: {FALLBACK_REASONS[reason]}.
    </p>
  )
}

function RenderedPresent({
  node,
  status,
  dispatch,
}: {
  node: unknown
  status: GenerativeUIStatus
  dispatch: (action: Action) => void
}) {
  return renderGenerativeUI(node, presentLibrary, { status, dispatch })
}

interface PresentErrorBoundaryProps {
  children: ReactNode
}

interface PresentErrorBoundaryState {
  failed: boolean
  children: ReactNode
}

class PresentErrorBoundary extends Component<
  PresentErrorBoundaryProps,
  PresentErrorBoundaryState
> {
  state: PresentErrorBoundaryState = { failed: false, children: this.props.children }

  static getDerivedStateFromError(): Partial<PresentErrorBoundaryState> {
    return { failed: true }
  }

  static getDerivedStateFromProps(
    props: PresentErrorBoundaryProps,
    state: PresentErrorBoundaryState,
  ): Partial<PresentErrorBoundaryState> | null {
    return props.children === state.children ? null : { failed: false, children: props.children }
  }

  render() {
    return this.state.failed ? (
      <PresentFallback reason="rendering" />
    ) : (
      this.state.children
    )
  }
}

interface PresentBlockProps {
  call: ToolCall
  generating: boolean
  status: GenerativeUIStatus
  answered?: boolean
  onAnswer?: (toolCallId: string, value: unknown) => boolean
}

export function PresentBlock({
  call,
  generating,
  status,
  answered = false,
  onAnswer,
}: PresentBlockProps) {
  const payload = preparePresentPayload(call.arguments, call.truncated ?? false)
  const submitted = useRef(new Set<string>())
  const [locallyAnswered, setLocallyAnswered] = useState(false)
  const missingToolCallId = !call.id
  const disabled = generating || answered || locallyAnswered || missingToolCallId

  const dispatch = (action: Action): void => {
    const toolCallId = call.id
    if (disabled || !toolCallId || !onAnswer || submitted.current.has(toolCallId)) return
    const value = Object.hasOwn(action, '$input') ? action.$input : (action.value ?? null)
    submitted.current.add(toolCallId)
    if (onAnswer(toolCallId, value)) setLocallyAnswered(true)
    else submitted.current.delete(toolCallId)
  }

  if (payload.status === 'unavailable') {
    return (
      <div className="generative-ui">
        <PresentFallback reason={payload.reason} />
      </div>
    )
  }

  return (
    <div className="generative-ui">
      <fieldset className="generative-ui__controls" disabled={disabled}>
        <PresentErrorBoundary>
          <RenderedPresent node={payload.node} status={status} dispatch={dispatch} />
        </PresentErrorBoundary>
      </fieldset>
      {payload.unsupported ? <PresentFallback reason="unsupported" /> : null}
      {missingToolCallId ? (
        <p className="generative-ui__note" role="note">
          This block is read-only because the server did not provide a tool call ID.
        </p>
      ) : null}
    </div>
  )
}
