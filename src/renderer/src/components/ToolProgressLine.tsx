import { useEffect, useId, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from 'react'
import type { ToolCall } from '@shared/protocol'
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
import { Button } from '@/components/ui/button'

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

export function ToolProgressLine({ call, text, open, onOpen, onClose }: ToolProgressLineProps) {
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
