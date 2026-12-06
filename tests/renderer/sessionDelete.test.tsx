import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { SessionDeletionResult, SessionSummary } from '@shared/protocol'
import { resolvePopoverPlacement, SessionList } from '@renderer/components/SessionList'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const sessionA: SessionSummary = {
  id: 'session-a',
  title: 'Session A',
  createdAt: '2026-01-01T00:00:00.000Z',
  updatedAt: '2026-01-01T00:00:01.000Z',
}

const sessionB: SessionSummary = {
  id: 'session-b',
  title: 'Session B',
  createdAt: '2026-01-01T00:00:02.000Z',
  updatedAt: '2026-01-01T00:00:02.000Z',
}

const fallback: SessionSummary = {
  id: 'session-new',
  title: 'New chat',
  createdAt: '2026-01-01T00:00:03.000Z',
  updatedAt: '2026-01-01T00:00:03.000Z',
}

let root: Root | null = null
let container: HTMLDivElement | null = null

interface RenderOptions {
  sessions?: SessionSummary[]
  activeSessionId?: string | null
  onDelete?: (id: string) => Promise<SessionDeletionResult | null>
}

async function render(options: RenderOptions = {}): Promise<void> {
  if (!container) {
    container = document.createElement('div')
    document.body.append(container)
    root = createRoot(container)
  }
  await act(async () => {
    root?.render(
      <SessionList
        sessions={options.sessions ?? [sessionA, sessionB]}
        activeSessionId={options.activeSessionId ?? 'session-a'}
        workingSessionIds={new Set()}
        onCreate={() => undefined}
        onSelect={() => undefined}
        onRename={async () => true}
        onDelete={options.onDelete ?? (async () => null)}
      />,
    )
  })
}

function element<T extends Element>(selector: string): T {
  const found = container?.querySelector<T>(selector)
  if (!found) throw new Error(`Missing element: ${selector}`)
  return found
}

function stubRect(target: Element, top: number, bottom: number): void {
  target.getBoundingClientRect = () => ({ top, bottom, height: bottom - top }) as DOMRect
}

function rows(): HTMLLIElement[] {
  return [...(container?.querySelectorAll<HTMLLIElement>('.session-row') ?? [])]
}

async function click(target: Element): Promise<void> {
  await act(async () => {
    target.dispatchEvent(new MouseEvent('click', { bubbles: true }))
  })
}

async function openDelete(): Promise<void> {
  await click(element('.session-actions-trigger'))
  await click(element('[aria-label="Delete session"]'))
}

function deletionResult(
  sessions: SessionSummary[],
  active: SessionSummary,
): SessionDeletionResult {
  return { sessions, activeSession: { session: active, messages: [] }, agentSessionDeleted: true }
}

afterEach(async () => {
  await act(async () => {
    root?.unmount()
  })
  container?.remove()
  root = null
  container = null
})

describe('session delete confirmation', () => {
  it('asks for confirmation, focuses Cancel, and leaves the data untouched', async () => {
    const onDelete = vi.fn(async () => deletionResult([sessionB], sessionB))
    await render({ onDelete })

    await openDelete()

    expect(element('.session-delete-question').textContent).toBe('Delete this session?')
    expect(document.activeElement).toBe(element('.session-delete-cancel'))
    expect(rows()).toHaveLength(2)
    expect(onDelete).not.toHaveBeenCalled()
  })

  it('cancels the confirmation on Escape without deleting', async () => {
    const onDelete = vi.fn(async () => deletionResult([sessionB], sessionB))
    await render({ onDelete })

    await openDelete()
    await act(async () => {
      element('.session-delete-confirm').dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }),
      )
    })

    expect(container?.querySelector('.session-delete-confirm')).toBeNull()
    expect(onDelete).not.toHaveBeenCalled()
  })

  it('cancels the confirmation, restores the row, and focuses the trigger', async () => {
    const onDelete = vi.fn(async () => deletionResult([sessionB], sessionB))
    await render({ onDelete })

    await openDelete()
    await click(element('.session-delete-cancel'))

    expect(container?.querySelector('.session-delete-confirm')).toBeNull()
    expect(rows()).toHaveLength(2)
    expect(onDelete).not.toHaveBeenCalled()
    expect(document.activeElement).toBe(element('.session-actions-trigger'))
  })

  it('deletes the active session, removes its row, and focuses the new active row', async () => {
    const onDelete = vi.fn(async () => deletionResult([sessionB], sessionB))
    await render({ onDelete })

    await openDelete()
    await click(element('.session-delete-confirm-button'))
    await render({ sessions: [sessionB], activeSessionId: 'session-b', onDelete })

    expect(onDelete).toHaveBeenCalledWith('session-a')
    expect(rows()).toHaveLength(1)
    expect(rows()[0]?.querySelector('.session-title')?.textContent).toBe('Session B')
    expect(document.activeElement).toBe(rows()[0]?.querySelector('.session-button'))
  })

  it('deletes an inactive session without changing focus to it', async () => {
    const onDelete = vi.fn(async () => deletionResult([sessionB], sessionB))
    await render({ activeSessionId: 'session-b', onDelete })

    await click(rows()[0]!.querySelector('.session-actions-trigger')!)
    await click(element('[aria-label="Delete session"]'))
    await click(element('.session-delete-confirm-button'))
    await render({ sessions: [sessionB], activeSessionId: 'session-b', onDelete })

    expect(onDelete).toHaveBeenCalledWith('session-a')
    expect(rows()).toHaveLength(1)
    expect(document.activeElement).toBe(rows()[0]?.querySelector('.session-button'))
  })

  it('creates and focuses an empty fallback when the last session is deleted', async () => {
    const onDelete = vi.fn(async () => deletionResult([fallback], fallback))
    await render({ sessions: [sessionA], activeSessionId: 'session-a', onDelete })

    await openDelete()
    await click(element('.session-delete-confirm-button'))
    await render({ sessions: [fallback], activeSessionId: 'session-new', onDelete })

    expect(onDelete).toHaveBeenCalledWith('session-a')
    expect(rows()).toHaveLength(1)
    expect(rows()[0]?.querySelector('.session-title')?.textContent).toBe('New chat')
    expect(document.activeElement).toBe(rows()[0]?.querySelector('.session-button'))
  })

  it('keeps the row title and actions mounted while confirming', async () => {
    await render()

    await openDelete()

    const row = rows()[0]!
    expect(row.querySelector('.session-title')?.textContent).toBe('Session A')
    expect(row.querySelector('.session-time')?.textContent).not.toBe('')
    expect(row.querySelector('.session-actions--open')).not.toBeNull()
    expect(row.querySelector('.session-delete-confirm')).not.toBeNull()
  })

  it('opens the popover below the Delete action when there is room', async () => {
    await render()
    await click(element('.session-actions-trigger'))
    stubRect(element('.session-list'), 0, 600)
    stubRect(element('[aria-label="Delete session"]'), 100, 116)

    await click(element('[aria-label="Delete session"]'))

    expect(element('.session-delete-confirm').getAttribute('data-placement')).toBe('below')
  })

  it('opens the popover above the Delete action when room below is insufficient', async () => {
    await render()
    await click(element('.session-actions-trigger'))
    stubRect(element('.session-list'), 0, 120)
    stubRect(element('[aria-label="Delete session"]'), 100, 116)

    await click(element('[aria-label="Delete session"]'))

    expect(element('.session-delete-confirm').getAttribute('data-placement')).toBe('above')
  })

  it('restores the trigger when Escape cancels the confirmation', async () => {
    await render()
    await openDelete()

    expect(rows()[0]!.querySelector('.session-actions-trigger')).not.toBeNull()

    await act(async () => {
      element('.session-delete-confirm').dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }),
      )
    })

    expect(container?.querySelector('.session-delete-confirm')).toBeNull()
    expect(document.activeElement).toBe(rows()[0]!.querySelector('.session-actions-trigger'))
  })
})

describe('delete popover placement', () => {
  it('opens below when the popover fits under the button', () => {
    expect(resolvePopoverPlacement({ top: 100, bottom: 114 }, 60, { top: 0, bottom: 300 })).toBe(
      'below',
    )
  })

  it('opens above when the room below is insufficient', () => {
    expect(resolvePopoverPlacement({ top: 200, bottom: 214 }, 100, { top: 0, bottom: 300 })).toBe(
      'above',
    )
  })

  it('uses the roomier side when neither side fits', () => {
    expect(resolvePopoverPlacement({ top: 30, bottom: 44 }, 300, { top: 0, bottom: 300 })).toBe(
      'below',
    )
    expect(resolvePopoverPlacement({ top: 260, bottom: 274 }, 300, { top: 0, bottom: 300 })).toBe(
      'above',
    )
  })
})
