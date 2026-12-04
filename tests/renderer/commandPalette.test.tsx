import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ConnectionStatus, SessionSnapshot, SessionSummary } from '@shared/protocol'
import App from '@renderer/App'
import { CommandPalette } from '@renderer/components/CommandPalette'
import { isMobileRuntime } from '@renderer/runtime'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const sessionA: SessionSummary = {
  id: 'session-a',
  title: 'Session A',
  createdAt: '2026-01-01T00:00:00.000Z',
  updatedAt: '2026-01-01T00:00:01.000Z',
}

const sessionB: SessionSummary = {
  id: 'session-b',
  title: 'Project notes',
  createdAt: '2026-01-01T00:00:02.000Z',
  updatedAt: '2026-01-01T00:00:03.000Z',
}

const api = vi.hoisted(() => ({
  getIdentity: vi.fn(),
  getConfig: vi.fn(),
  saveConfig: vi.fn(),
  getConnectionStatus: vi.fn(),
  connect: vi.fn(),
  disconnect: vi.fn(),
  listSessions: vi.fn(),
  createSession: vi.fn(),
  activateSession: vi.fn(),
  renameSession: vi.fn(),
  deleteSession: vi.fn(),
  getSession: vi.fn(),
  getActiveSession: vi.fn(),
  getNotices: vi.fn(),
  listDownloads: vi.fn(),
  pauseDownload: vi.fn(),
  resumeDownload: vi.fn(),
  cancelDownload: vi.fn(),
  openDownload: vi.fn(),
  saveDownloadAs: vi.fn(),
  sendPrompt: vi.fn(),
  cancelPrompt: vi.fn(),
  respondToPrompt: vi.fn(),
  attachmentSupported: vi.fn(),
  clipboardReadImage: vi.fn(),
  attachmentRead: vi.fn(),
  copyText: vi.fn(),
  onPromptEvent: vi.fn(),
  onConnectionStatus: vi.fn(),
  onHistoryChanged: vi.fn(),
  onNotice: vi.fn(),
  onDownloadState: vi.fn(),
  checkForUpdate: vi.fn(),
  installUpdate: vi.fn(),
  restartForUpdate: vi.fn(),
  onUpdaterState: vi.fn(),
}))

vi.mock('@renderer/bridge', () => ({ bridge: api }))
vi.mock('@tauri-apps/api/app', () => ({ getVersion: vi.fn(async () => '0.12.0') }))

const mediaQueryList = {
  media: '(max-width: 720px)',
  matches: false,
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
}

let root: Root | null = null
let container: HTMLDivElement | null = null

async function mount(): Promise<HTMLDivElement> {
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
  await act(async () => {
    root?.render(<App />)
  })
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
  return container
}

async function pressShortcut(
  modifiers: { ctrlKey?: boolean; metaKey?: boolean } = {},
): Promise<void> {
  await act(async () => {
    window.dispatchEvent(
      new KeyboardEvent('keydown', {
        key: 'k',
        ctrlKey: modifiers.ctrlKey ?? false,
        metaKey: modifiers.metaKey ?? false,
        cancelable: true,
        bubbles: true,
      }),
    )
    await Promise.resolve()
    await Promise.resolve()
    // Let the deferred palette focus frame run.
    await new Promise((resolve) => setTimeout(resolve, 0))
  })
}

async function pressKey(key: string, target?: HTMLElement): Promise<void> {
  await act(async () => {
    ;(target ?? document.activeElement ?? document.body).dispatchEvent(
      new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }),
    )
    await Promise.resolve()
    await Promise.resolve()
  })
}

function dialog(): HTMLElement | null {
  return document.body.querySelector<HTMLElement>('[data-slot="dialog-content"]')
}

function paletteInput(): HTMLInputElement {
  return document.body.querySelector<HTMLInputElement>('[data-slot="command-input"]')!
}

function options(): HTMLElement[] {
  return [...document.body.querySelectorAll<HTMLElement>('[cmdk-item]')]
}

async function type(query: string): Promise<void> {
  const field = paletteInput()
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  await act(async () => {
    setter?.call(field, query)
    field.dispatchEvent(new Event('input', { bubbles: true }))
    await Promise.resolve()
  })
}

beforeEach(() => {
  vi.clearAllMocks()
  Element.prototype.scrollIntoView = () => {}
  vi.stubGlobal('matchMedia', vi.fn(() => mediaQueryList))
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) =>
    window.setTimeout(() => callback(0), 0),
  )
  vi.stubGlobal('cancelAnimationFrame', (id: number) => window.clearTimeout(id))
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    },
  )
  const snapshot: SessionSnapshot = { session: sessionA, messages: [] }
  api.getIdentity.mockResolvedValue({ nodeId: 'client-node' })
  api.getConfig.mockResolvedValue({ serverTicket: null, serverNodeId: null, relayUrl: null })
  api.getConnectionStatus.mockResolvedValue({ state: 'connected' } satisfies ConnectionStatus)
  api.listSessions.mockResolvedValue([sessionA, sessionB])
  api.getActiveSession.mockResolvedValue(snapshot)
  api.getNotices.mockResolvedValue([])
  api.sendPrompt.mockResolvedValue({ requestId: 'request-a' })
  api.respondToPrompt.mockResolvedValue(true)
  api.attachmentSupported.mockResolvedValue(true)
  api.cancelPrompt.mockResolvedValue(true)
  api.createSession.mockResolvedValue(sessionB)
  api.activateSession.mockImplementation(async (id: string) => ({
    session: id === sessionA.id ? sessionA : sessionB,
    messages: [],
  }))
  api.onPromptEvent.mockReturnValue(() => undefined)
  api.onConnectionStatus.mockReturnValue(() => undefined)
  api.onHistoryChanged.mockReturnValue(() => undefined)
  api.onNotice.mockReturnValue(() => undefined)
  api.listDownloads.mockResolvedValue([])
  api.onDownloadState.mockReturnValue(() => undefined)
  api.onUpdaterState.mockReturnValue(() => undefined)
  api.checkForUpdate.mockResolvedValue(null)
})

afterEach(() => {
  act(() => root?.unmount())
  container?.remove()
  root = null
  container = null
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

describe('palette invocation', () => {
  it('opens with Ctrl+K as an overlay and focuses its input', async () => {
    await mount()
    await pressShortcut({ ctrlKey: true })

    expect(dialog()).not.toBeNull()
    expect(document.activeElement).toBe(paletteInput())
  })

  it('opens with Meta+K', async () => {
    await mount()
    await pressShortcut({ metaKey: true })

    expect(dialog()).not.toBeNull()
  })

  it('toggles closed when the shortcut is pressed again', async () => {
    await mount()
    await pressShortcut({ ctrlKey: true })
    await pressShortcut({ ctrlKey: true })

    expect(dialog()).toBeNull()
  })

  it('closes on Escape and restores the previously focused element', async () => {
    const element = await mount()
    const composer = element.querySelector<HTMLTextAreaElement>('#composer-input')!
    await act(async () => {
      composer.focus()
    })
    await pressShortcut({ ctrlKey: true })
    expect(dialog()).not.toBeNull()

    await pressKey('Escape', paletteInput())

    expect(dialog()).toBeNull()
    expect(document.activeElement).toBe(composer)
  })

  it('closes on the palette close control', async () => {
    await mount()
    await pressShortcut({ ctrlKey: true })

    await act(async () => {
      document.body
        .querySelector<HTMLButtonElement>('[data-slot="dialog-close"]')
        ?.click()
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(dialog()).toBeNull()
  })

  it('ignores the shortcut on the mobile runtime', async () => {
    vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue(
      'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Chrome/126 Mobile Safari/537.36',
    )
    expect(isMobileRuntime()).toBe(true)
    await mount()
    await pressShortcut({ ctrlKey: true })

    expect(dialog()).toBeNull()
  })
})

describe('palette content', () => {
  beforeEach(async () => {
    await mount()
    await pressShortcut({ ctrlKey: true })
  })

  it('lists sessions in most-recently-active order and the core actions', () => {
    const labels = options().map((option) => option.textContent)

    expect(labels).toEqual(['Session A', 'Project notes', 'New chat', 'Settings'])
  })

  it('filters sessions case-insensitively and keeps the actions listed', async () => {
    await type('NOTES')

    const labels = options().map((option) => option.textContent)
    expect(labels).toEqual(['Project notes', 'New chat', 'Settings'])
  })

  it('shows a no-match message when no session matches', async () => {
    await type('zzz nothing')

    expect(document.body.textContent).toContain('No matching sessions')
    expect(options().map((option) => option.textContent)).toEqual(['New chat', 'Settings'])
  })

  it('moves the selection with ArrowDown/ArrowUp and activates with Enter', async () => {
    // The default selection is the first result...
    expect(options()[0].getAttribute('aria-selected')).toBe('true')

    // ...ArrowDown/ArrowUp move it (and announce it), Enter activates it.
    await pressKey('ArrowDown', paletteInput())
    expect(paletteInput().getAttribute('aria-activedescendant')).toBe(
      options()[1].getAttribute('id'),
    )
    await pressKey('ArrowUp', paletteInput())
    expect(paletteInput().getAttribute('aria-activedescendant')).toBe(
      options()[0].getAttribute('id'),
    )
    // Activate the non-active session below the default selection.
    await pressKey('ArrowDown', paletteInput())
    await pressKey('Enter', paletteInput())

    expect(api.activateSession).toHaveBeenCalledWith('session-b')
    expect(dialog()).toBeNull()
  })

  it('activates New chat and Settings from the palette', async () => {
    await pressKey('ArrowDown', paletteInput())
    await pressKey('ArrowDown', paletteInput())
    await pressKey('Enter', paletteInput())

    expect(api.createSession).toHaveBeenCalled()
    expect(dialog()).toBeNull()

    await pressShortcut({ ctrlKey: true })
    await pressKey('ArrowDown', paletteInput())
    await pressKey('ArrowDown', paletteInput())
    await pressKey('ArrowDown', paletteInput())
    await pressKey('Enter', paletteInput())

    const heading = document.querySelector<HTMLHeadingElement>('#settings-page-heading')
    expect(heading).not.toBeNull()
  })

  it('starts reopened palettes with an empty query and the default selection', async () => {
    await type('project')
    await pressKey('Escape', paletteInput())
    await pressShortcut({ ctrlKey: true })

    expect(paletteInput().value).toBe('')
    expect(options()[0].getAttribute('aria-selected')).toBe('true')
    expect(options().map((option) => option.textContent)).toContain('Session A')
  })
})

describe('palette accessibility', () => {
  beforeEach(async () => {
    await mount()
    await pressShortcut({ ctrlKey: true })
  })

  it('exposes a named combobox input and a listbox of options', () => {
    const input = paletteInput()
    expect(input.getAttribute('role')).toBe('combobox')
    expect(input.getAttribute('aria-label')).toBe('Search sessions and actions')
    expect(document.body.querySelector('[role="listbox"]')).not.toBeNull()
    for (const option of options()) {
      expect(option.getAttribute('role')).toBe('option')
    }
  })

  it('announces the newly selected option while navigating', async () => {
    const firstId = options()[0].getAttribute('id')
    await pressKey('ArrowDown', paletteInput())

    const announced = paletteInput().getAttribute('aria-activedescendant')
    expect(announced).not.toBe(firstId)
    expect(document.getElementById(announced ?? '')?.textContent).toContain('Project notes')
    expect(
      document.getElementById(announced ?? '')?.getAttribute('aria-selected'),
    ).toBe('true')
  })

  it('keeps Tab focus inside the palette while it is open', async () => {
    await pressKey('Tab', paletteInput())
    await pressKey('Tab', paletteInput())
    await pressKey('Tab', paletteInput())

    const content = dialog()
    expect(content).not.toBeNull()
    expect(content?.contains(document.activeElement)).toBe(true)
  })
})

describe('palette Working status', () => {
  it('marks the row of a session with a prompt in flight', () => {
    container = document.createElement('div')
    document.body.append(container)
    root = createRoot(container)
    act(() => {
      root?.render(
        <CommandPalette
          open
          sessions={[sessionA, sessionB]}
          workingSessionIds={new Set(['session-b'])}
          onClose={() => undefined}
          onSelectSession={() => undefined}
          onNewChat={() => undefined}
          onSettings={() => undefined}
        />,
      )
    })

    const working = document.body.querySelector('.session-working')
    expect(working?.textContent).toBe('Working')
    const row = options().find((option) => option.textContent?.includes('Project notes'))
    expect(row?.querySelector('.session-working')).toBe(working)
  })
})
