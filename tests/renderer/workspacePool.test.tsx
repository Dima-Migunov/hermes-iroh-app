import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { PromptEvent, SessionDeletionResult, SessionSummary } from 'hermes-app-common'
import App from '@renderer/App'
import { MAX_MOUNTED_WORKSPACES } from '@renderer/workspacePool'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const sessions: SessionSummary[] = Array.from({ length: 8 }, (_, index) => ({
  id: `session-${index + 1}`,
  title: `Session ${index + 1}`,
  createdAt: `2026-01-01T00:00:0${index}.000Z`,
  updatedAt: `2026-01-01T00:00:0${index}.000Z`,
}))

function session(id: string): SessionSummary {
  const found = sessions.find((item) => item.id === id)
  if (!found) throw new Error(`Unknown session ${id}`)
  return found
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
  promptHistory: vi.fn(),
  getNotices: vi.fn(),
  sendPrompt: vi.fn(),
  cancelPrompt: vi.fn(),
  respondToPrompt: vi.fn(),
  attachmentSupported: vi.fn(),
  serverCommands: vi.fn(),
  modelsCatalog: vi.fn(),
  selectModel: vi.fn(),
  listDownloads: vi.fn(),
  startDownload: vi.fn(),
  pauseDownload: vi.fn(),
  resumeDownload: vi.fn(),
  cancelDownload: vi.fn(),
  deleteDownload: vi.fn(),
  openDownload: vi.fn(),
  saveDownloadAs: vi.fn(),
  previewDownload: vi.fn(),
  copyText: vi.fn(),
  attachmentRead: vi.fn(),
  onPromptEvent: vi.fn(),
  onConnectionStatus: vi.fn(),
  onHistoryChanged: vi.fn(),
  onNotice: vi.fn(),
  onDownloadState: vi.fn(),
  checkForUpdate: vi.fn(),
  installUpdate: vi.fn(),
  restartForUpdate: vi.fn(),
  openReleasePage: vi.fn(),
  onUpdaterState: vi.fn(),
}))

vi.mock('@renderer/bridge', () => ({ bridge: api }))
vi.mock('@tauri-apps/api/app', () => ({ getVersion: vi.fn(async () => '0.12.0') }))

let root: Root | null = null
let container: HTMLDivElement | null = null
let promptListeners = new Set<(event: PromptEvent) => void>()

async function flush(): Promise<void> {
  await act(async () => {
    for (let index = 0; index < 10; index += 1) await Promise.resolve()
  })
}

async function mount(): Promise<void> {
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
  await act(async () => {
    root?.render(<App />)
  })
  await flush()
}

function composer(): HTMLTextAreaElement {
  return container!.querySelector<HTMLTextAreaElement>('#composer-input')!
}

async function type(value: string): Promise<void> {
  const field = composer()
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set
  act(() => {
    setter?.call(field, value)
    field.dispatchEvent(new Event('input', { bubbles: true }))
  })
  await flush()
}

async function pressEnter(): Promise<void> {
  await act(async () => {
    composer().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
  })
  await flush()
}

async function selectSession(title: string): Promise<void> {
  const button = [...container!.querySelectorAll<HTMLButtonElement>('.session-button')].find(
    (item) => item.textContent?.includes(title),
  )
  if (!button) throw new Error(`Missing session row: ${title}`)
  await act(async () => {
    button.click()
  })
  await flush()
}

function mountedWorkspaces(): HTMLElement[] {
  return [...container!.querySelectorAll<HTMLElement>('.chat-view')]
}

beforeEach(() => {
  vi.clearAllMocks()
  promptListeners = new Set()
  Element.prototype.scrollIntoView = () => {}
  vi.stubGlobal('matchMedia', () => ({
    media: '(max-width: 720px)',
    matches: false,
    addEventListener: () => {},
    removeEventListener: () => {},
  }))
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
    callback(0)
    return 1
  })
  vi.stubGlobal('cancelAnimationFrame', () => {})
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    },
  )
  api.getIdentity.mockResolvedValue({ nodeId: 'client-node' })
  api.getConfig.mockResolvedValue({ serverTicket: null, serverNodeId: null, relayUrl: null })
  api.getConnectionStatus.mockResolvedValue({ state: 'connected' })
  api.listSessions.mockResolvedValue(sessions)
  api.getActiveSession.mockResolvedValue({ session: session('session-1'), messages: [] })
  api.getNotices.mockResolvedValue([])
  api.promptHistory.mockResolvedValue([])
  api.modelsCatalog.mockResolvedValue({
    providers: [],
    currentModel: 'hermes-test',
    currentProvider: 'test',
  })
  api.serverCommands.mockResolvedValue([])
  api.attachmentSupported.mockResolvedValue(true)
  api.cancelPrompt.mockResolvedValue(true)
  api.listDownloads.mockResolvedValue([])
  api.activateSession.mockImplementation(async (id: string) => ({
    session: session(id),
    messages: [],
  }))
  api.deleteSession.mockImplementation(async (id: string) => {
    const remaining = sessions.filter((item) => item.id !== id)
    return {
      sessions: remaining,
      activeSession: { session: remaining[0], messages: [] },
      agentSessionDeleted: true,
    } satisfies SessionDeletionResult
  })
  api.createSession.mockResolvedValue(session('session-1'))
  api.onPromptEvent.mockImplementation((listener: (event: PromptEvent) => void) => {
    promptListeners.add(listener)
    return () => {
      promptListeners.delete(listener)
    }
  })
  api.onConnectionStatus.mockReturnValue(() => undefined)
  api.onHistoryChanged.mockReturnValue(() => undefined)
  api.onNotice.mockReturnValue(() => undefined)
  api.onDownloadState.mockReturnValue(() => undefined)
  api.checkForUpdate.mockResolvedValue({
    phase: 'idle',
    currentVersion: '0.12.0',
    releaseUrl: 'https://example.com/releases/latest',
  })
  api.onUpdaterState.mockReturnValue(() => undefined)
  api.copyText.mockResolvedValue(undefined)
})

afterEach(async () => {
  await act(async () => {
    root?.unmount()
  })
  container?.remove()
  root = null
  container = null
  vi.unstubAllGlobals()
})

describe('bounded workspace pool', () => {
  it('keeps the active session plus the recent ones mounted', async () => {
    await mount()
    for (let index = 2; index <= 8; index += 1) {
      await selectSession(`Session ${index}`)
    }

    const mounted = mountedWorkspaces()
    expect(mounted).toHaveLength(MAX_MOUNTED_WORKSPACES)
    expect(mounted.some((workspace) => !workspace.hidden)).toBe(true)
    expect(container!.querySelector('[data-session-id="session-8"]:not([hidden])')).not.toBeNull()
  })

  it('restores a released draft and queue when the user returns', async () => {
    api.sendPrompt.mockReturnValue(new Promise(() => {}))
    await mount()

    // A draft that was never sent, then a prompt that starts a run.
    await type('first prompt')
    await pressEnter()
    await type('queued later')
    await pressEnter()
    expect(container!.querySelectorAll('.prompt-queue-text')).toHaveLength(1)

    await type('unsent draft')
    for (let index = 2; index <= 7; index += 1) {
      await selectSession(`Session ${index}`)
    }
    expect(container!.querySelector('[data-session-id="session-1"]')).toBeNull()

    await selectSession('Session 1')

    expect(composer().value).toBe('unsent draft')
    const queued = [...container!.querySelectorAll('.prompt-queue-text')].map(
      (item) => item.textContent,
    )
    expect(queued).toEqual(['queued later'])
  })

  it('restores a released draft together with its pending attachment', async () => {
    await mount()
    await type('draft with a file')

    const input = container!.querySelector<HTMLInputElement>('input[type="file"]')
    if (!input) throw new Error('missing file input')
    const file = new File(['hello'], 'notes.txt', { type: 'text/plain' })
    Object.defineProperty(input, 'files', { configurable: true, value: [file] })
    await act(async () => {
      input.dispatchEvent(new Event('change', { bubbles: true }))
    })
    const attached = (): string | undefined =>
      container!.querySelector('.pending-attachment-name')?.textContent ?? undefined
    const deadline = Date.now() + 5000
    while (attached() === undefined && Date.now() < deadline) {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 10))
      })
    }
    expect(attached()).toBe('notes.txt')

    for (let index = 2; index <= 7; index += 1) {
      await selectSession(`Session ${index}`)
    }
    expect(container!.querySelector('[data-session-id="session-1"]')).toBeNull()

    await selectSession('Session 1')

    expect(composer().value).toBe('draft with a file')
    expect(attached()).toBe('notes.txt')
  })

  it('drops a deleted session draft instead of reusing it', async () => {
    await mount()
    await type('draft of a deleted session')
    await selectSession('Session 2')

    const row = container!.querySelector<HTMLElement>('.session-row')
    if (!row) throw new Error('missing session row')
    await act(async () => {
      row.querySelector<HTMLElement>('.session-actions-trigger')!.click()
    })
    await act(async () => {
      row.querySelector<HTMLElement>('[aria-label="Delete session"]')!.click()
    })
    await act(async () => {
      container!.querySelector<HTMLElement>('.session-delete-confirm-button')!.click()
    })
    await flush()
    expect(container!.querySelector('.session-row')?.textContent).not.toContain('Session 1')

    // The same id comes back as a fresh session: it must not inherit the old draft.
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[aria-label="New chat"]')!.click()
    })
    await flush()

    expect(container!.querySelector('[data-session-id="session-1"]')).not.toBeNull()
    expect(composer().value).toBe('')
  })
})
