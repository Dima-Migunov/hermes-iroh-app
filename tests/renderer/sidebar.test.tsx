import { act } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it } from 'vitest'
import type { SessionSummary } from 'hermes-app-common'
import { Sidebar } from '@renderer/components/Sidebar'
import { setPreference } from 'hermes-app-common'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const sessions: SessionSummary[] = [
  {
    id: 'session-1',
    title: 'First session',
    createdAt: '2026-11-01T00:00:00.000Z',
    updatedAt: '2026-11-01T00:00:00.000Z',
  },
  {
    id: 'session-2',
    title: 'Second session',
    createdAt: '2026-11-02T00:00:00.000Z',
    updatedAt: '2026-11-02T00:00:00.000Z',
  },
]

function sidebar(overrides: Partial<Parameters<typeof Sidebar>[0]> = {}) {
  return (
    <Sidebar
      expanded
      compact={false}
      sessions={sessions}
      activeSessionId="session-1"
      workingSessionIds={new Set()}
      version="0.7.2"
      status={{ state: 'connected' }}
      onToggle={() => undefined}
      onCreate={() => undefined}
      onSelect={() => undefined}
      onRename={async () => true}
      onDelete={async () => null}
      onSettings={() => undefined}
      onBackdrop={() => undefined}
      {...overrides}
    />
  )
}

function render(overrides: Partial<Parameters<typeof Sidebar>[0]> = {}): string {
  return renderToStaticMarkup(sidebar(overrides))
}

let root: Root | null = null
let container: HTMLDivElement | null = null

afterEach(() => {
  act(() => root?.unmount())
  container?.remove()
  root = null
  container = null
  setPreference('system')
  localStorage.clear()
})

describe('Sidebar expanded state', () => {
  it('shows the brand, session list, status, and settings action', () => {
    const html = render()

    expect(html).toContain('class="sidebar sidebar--expanded"')
    expect(html).toContain('Hermes Agent Iroh')
    expect(html).toContain('v0.7.2')
    expect(html).toContain('>Sessions</h2>')
    expect(html).toContain('First session')
    expect(html).toContain('Second session')
    expect(html).toContain('status-dot--connected')
    expect(html).toContain('>Connected</span>')
    expect(html).toContain('aria-label="Settings"')
    expect(html).not.toContain('sidebar-backdrop')
  })

  it('provides a collapse control that reports the expanded state', () => {
    const html = render()

    expect(html).toContain('aria-label="Collapse sidebar"')
    expect(html).toContain('aria-expanded="true"')
    expect(html).toContain('aria-controls="app-sidebar"')
    expect(html).not.toContain('aria-label="Expand sidebar"')
  })

  it('shows RTT in the expanded status and tooltip', () => {
    const html = render({ status: { state: 'connected', rttMs: 42 } })

    expect(html).toContain('>Connected 42ms</span>')
    expect(html).toContain('title="Connected 42ms"')
  })
})

describe('Sidebar brand badge', () => {
  it('shows the app name and version as a two-segment badge', () => {
    const html = render()

    expect(html).toContain('class="brand-badge"')
    expect(html).toContain('role="img"')
    expect(html).toContain('aria-label="Hermes Agent Iroh: v0.7.2"')
    expect(html).toContain('title="Hermes Agent Iroh: v0.7.2"')
    expect(html).toContain('class="brand-badge-name">Hermes Agent Iroh</span>')
    expect(html).toContain('class="brand-badge-version">v0.7.2</span>')
    expect(html).not.toContain('<img')
  })

  it('omits the version segment until the version is available', () => {
    const html = render({ version: null })

    expect(html).toContain('class="brand-badge-name">Hermes Agent Iroh</span>')
    expect(html).toContain('aria-label="Hermes Agent Iroh"')
    expect(html).not.toContain('brand-badge-version')
    expect(html).not.toContain('v0.7.2')
  })
})

describe('Sidebar session rows', () => {
  it('shows the title on the first line and the timestamp on the second', () => {
    const html = render()

    expect(html).toMatch(
      /class="session-title-row"><span class="session-title">First session<\/span><\/span><span class="session-meta"><time class="session-time"/,
    )
    expect(html).not.toContain('session-preview')
  })

  it('places the working badge immediately after the timestamp', () => {
    const html = render({ workingSessionIds: new Set(['session-1']) })

    expect(html).toMatch(
      /class="session-meta"><time[^>]*>[^<]*<\/time><span class="session-working"/,
    )
  })

  it('renders exactly two content lines per row', () => {
    const html = render()

    expect(html.match(/class="session-title-row"/g)).toHaveLength(2)
    expect(html.match(/class="session-meta"/g)).toHaveLength(2)
  })
})

describe('Sidebar session actions', () => {
  it('keeps the select control and the action trigger as sibling buttons', () => {
    const html = render()

    expect(html).toContain('class="session-row session-row--active"')
    expect(html).toContain('</button><div class="session-actions">')
    expect(html).toContain('aria-label="Session actions"')
    expect(html).toContain('aria-expanded="false"')
    expect(html).toContain('aria-label="Rename session"')
    expect(html).toContain('aria-label="Delete session"')
    expect(html).toMatch(/aria-current="true"/)
  })

  it('keeps creation, selection, and rename enabled while a session is working', () => {
    const html = render({ workingSessionIds: new Set(['session-1']) })
    const [, workingRow = '', idleRow = ''] = html.split('class="session-row')

    expect(html).toMatch(/class="secondary-button new-chat-button"(?![^>]*disabled)/)
    expect(workingRow).not.toMatch(/class="session-button[^"]*"[^>]*disabled/)
    expect(workingRow).toMatch(/aria-label="Rename session"(?![^>]*disabled)/)
    expect(workingRow).toMatch(/aria-label="Delete session"[^>]*disabled=""/)
    expect(idleRow).toMatch(/aria-label="Delete session"(?![^>]*disabled)/)
  })

  it('shows the working badge only on working sessions and includes it in the row text', () => {
    const html = render({ workingSessionIds: new Set(['session-1']) })
    const [, workingRow = '', idleRow = ''] = html.split('class="session-row')

    expect(workingRow).toContain('class="session-working"')
    expect(workingRow).toContain('>Working</span>')
    expect(idleRow).not.toContain('session-working')
  })
})

describe('Sidebar rail state', () => {
  it('keeps the essential controls and hides the session list from the accessibility tree', () => {
    const html = render({ expanded: false })

    expect(html).toContain('class="sidebar sidebar--rail"')
    expect(html).toContain('aria-label="Expand sidebar"')
    expect(html).toContain('aria-expanded="false"')
    expect(html).toContain('aria-label="Settings"')
    expect(html).toContain('status-dot--connected')
    expect(html).toContain('class="sidebar-sessions" inert="" aria-hidden="true"')
    expect(html).toContain('<div class="brand-banner-wrap" aria-hidden="true">')
  })

  it('keeps RTT in the collapsed rail tooltip and accessible text', () => {
    const html = render({ expanded: false, status: { state: 'connected', rttMs: 42 } })

    expect(html).toContain('class="sidebar sidebar--rail"')
    expect(html).toContain('>Connected 42ms</span>')
    expect(html).toContain('title="Connected 42ms"')
  })
})

describe('Sidebar drawer state', () => {
  it('renders a backdrop and the full session list when compact and expanded', () => {
    const html = render({ compact: true, expanded: true })

    expect(html).toContain('class="sidebar sidebar--expanded sidebar--compact"')
    expect(html).toContain('class="sidebar-backdrop"')
    expect(html).toContain('aria-label="Close sidebar"')
    expect(html).toContain('>Sessions</h2>')
    expect(html).toContain('First session')
  })

  it('exposes the expanded compact drawer as a modal dialog with a non-tabbable backdrop', () => {
    const html = render({ compact: true, expanded: true })

    expect(html).toMatch(/<aside[^>]*role="dialog"[^>]*aria-modal="true"/)
    expect(html).toMatch(/class="sidebar-backdrop"[^>]*tabindex="-1"/)
    expect(html).toMatch(/class="sidebar-backdrop"[^>]*aria-hidden="true"/)
  })

  it('does not apply dialog semantics to the wide sidebar or compact rail', () => {
    expect(render()).not.toContain('aria-modal="true"')
    const rail = render({ compact: true, expanded: false })
    expect(rail).not.toContain('aria-modal="true"')
    expect(rail).not.toContain('role="dialog"')
  })

  it('shows only the rail when compact and closed', () => {
    const html = render({ compact: true, expanded: false })

    expect(html).toContain('class="sidebar sidebar--rail sidebar--compact"')
    expect(html).not.toContain('sidebar-backdrop')
    expect(html).toContain('aria-label="Expand sidebar"')
    expect(html).toContain('class="sidebar-sessions" inert="" aria-hidden="true"')
  })
})

describe('Sidebar accessibility', () => {
  it('keeps the toggle, settings, and status present in both states', () => {
    const expanded = render()
    const rail = render({ expanded: false })

    for (const html of [expanded, rail]) {
      expect(html).toContain('class="sidebar-toggle"')
      expect(html).toContain('type="button"')
      expect(html).toContain('aria-label="Settings"')
      expect(html).toContain('role="status"')
      expect(html).toContain('aria-live="polite"')
      expect(html).toContain('>Connected</span>')
    }
  })

  it('removes session controls from the accessibility tree when collapsed', () => {
    const html = render({ expanded: false })

    expect(html).toMatch(/class="sidebar-sessions" inert="" aria-hidden="true"/)
    expect(html).toContain('aria-label="Chat sessions"')
  })

  it('keeps the session controls reachable when expanded', () => {
    const html = render()

    expect(html).toContain('<div class="sidebar-sessions">')
    expect(html).toContain('<div class="brand-banner-wrap">')
    expect(html).not.toContain('<div class="sidebar-sessions" inert')
  })
})

describe('Sidebar theme action', () => {
  it('sits immediately after Settings and reports the current preference', () => {
    const html = render()

    expect(html).toContain('class="sidebar-actions"')
    expect(html.indexOf('aria-label="Settings"')).toBeGreaterThan(-1)
    expect(html.indexOf('aria-label="Settings"')).toBeLessThan(
      html.indexOf('aria-label="Theme: System"'),
    )
    expect(render({ expanded: false })).toContain('aria-label="Theme: System"')
  })

  it('cycles System, Light, Dark, and back while applying each palette', () => {
    setPreference('system')
    container = document.createElement('div')
    document.body.append(container)
    root = createRoot(container)
    act(() => root?.render(sidebar()))

    const button = (): HTMLButtonElement | null =>
      container?.querySelector<HTMLButtonElement>('button[aria-label^="Theme:"]') ?? null

    expect(button()?.getAttribute('aria-label')).toBe('Theme: System')

    for (const [label, theme] of [
      ['Theme: Light', 'light'],
      ['Theme: Dark', 'dark'],
      ['Theme: System', 'system'],
    ]) {
      act(() => {
        button()?.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      })
      expect(button()?.getAttribute('aria-label')).toBe(label)
      expect(document.documentElement.dataset.theme).toBe(theme)
    }
  })
})
