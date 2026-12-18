import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ModelCatalog, SessionSnapshot, SessionSummary } from 'hermes-app-common'
import App from '@renderer/App'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const session: SessionSummary = {
  id: 'session-a',
  title: 'Session A',
  createdAt: '2026-01-01T00:00:00.000Z',
  updatedAt: '2026-01-01T00:00:01.000Z',
}

const multiModeCatalog: ModelCatalog = {
  providers: [
    {
      slug: 'openai',
      name: 'OpenAI',
      models: ['gpt-5.1'],
      modes: { 'gpt-5.1': ['instant', 'thinking'] },
      totalModels: 1,
      isCurrent: true,
    },
  ],
  currentModel: 'gpt-5.1',
  currentProvider: 'openai',
  currentMode: 'instant',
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
  sendPrompt: vi.fn(),
  cancelPrompt: vi.fn(),
  respondToPrompt: vi.fn(),
  attachmentSupported: vi.fn(),
  attachmentRead: vi.fn(),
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

function snapshot(): SessionSnapshot {
  return { session, messages: [] }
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

async function flushRuntime(): Promise<void> {
  await act(async () => {
    for (let index = 0; index < 10; index += 1) await Promise.resolve()
  })
}

beforeEach(() => {
  vi.clearAllMocks()
  Element.prototype.scrollIntoView = () => {}
  vi.stubGlobal('matchMedia', vi.fn(() => ({
    matches: false,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
  })))
  vi.stubGlobal(
    'requestAnimationFrame',
    (callback: FrameRequestCallback) => window.setTimeout(() => callback(0), 0),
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
  api.getIdentity.mockResolvedValue({ nodeId: 'client-node' })
  api.getConfig.mockResolvedValue({ serverTicket: null, serverNodeId: null, relayUrl: null })
  api.getConnectionStatus.mockResolvedValue({ state: 'connected' })
  api.listSessions.mockResolvedValue([session])
  api.getActiveSession.mockResolvedValue(snapshot())
  api.getNotices.mockResolvedValue([])
  api.modelsCatalog.mockResolvedValue(multiModeCatalog)
  api.selectModel.mockResolvedValue('')
  api.onPromptEvent.mockReturnValue(() => undefined)
  api.onConnectionStatus.mockReturnValue(() => undefined)
  api.onHistoryChanged.mockReturnValue(() => undefined)
  api.onNotice.mockReturnValue(() => undefined)
  api.listDownloads.mockResolvedValue([])
  api.onDownloadState.mockReturnValue(() => undefined)
  api.checkForUpdate.mockResolvedValue({
    phase: 'idle',
    currentVersion: '0.12.0',
    releaseUrl: 'https://github.com/Dima-Migunov/hermes-iroh-app/releases/latest',
  })
  api.onUpdaterState.mockReturnValue(() => undefined)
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

describe('composer reasoning selector', () => {
  it('renders for a multi-mode catalog and switches the chosen mode through the bridge', async () => {
    const element = await mount()
    const trigger = element.querySelector<HTMLButtonElement>('.composer-reasoning-button')

    expect(trigger).not.toBeNull()
    expect(trigger?.textContent).toBe('instant')
    expect(element.querySelector('.composer-model-mode')).toBeNull()

    await act(async () => {
      trigger?.click()
    })
    const items = Array.from(
      element.querySelectorAll<HTMLElement>('[role="menuitemradio"]'),
    )
    expect(items.map((item) => item.textContent)).toEqual(['instant', 'thinking'])

    api.modelsCatalog.mockResolvedValue({ ...multiModeCatalog, currentMode: 'thinking' })
    await act(async () => {
      items[1]?.click()
    })
    await flushRuntime()

    expect(api.selectModel).toHaveBeenCalledWith(
      session.id,
      'gpt-5.1',
      'openai',
      'thinking',
    )
    expect(element.querySelector('.model-picker-dialog')).toBeNull()
    expect(element.querySelector('.composer-reasoning-button')?.textContent).toBe(
      'thinking',
    )
    expect(element.querySelectorAll('.message')).toHaveLength(0)
  })

  it('hides the selector and keeps the static mode label for a single-mode catalog', async () => {
    api.modelsCatalog.mockResolvedValue({
      ...multiModeCatalog,
      providers: [
        {
          ...multiModeCatalog.providers[0]!,
          modes: { 'gpt-5.1': ['thinking'] },
        },
      ],
      currentMode: 'thinking',
    })
    const element = await mount()

    expect(element.querySelector('.composer-reasoning-button')).toBeNull()
    expect(element.querySelector('.composer-model-mode')?.textContent).toBe('thinking')
  })

  it('hides the selector and keeps the static mode label for a modeless catalog', async () => {
    api.modelsCatalog.mockResolvedValue({
      providers: [
        {
          slug: 'openai',
          name: 'OpenAI',
          models: ['gpt-5.1'],
          totalModels: 1,
          isCurrent: true,
        },
      ],
      currentModel: 'gpt-5.1',
      currentProvider: 'openai',
      currentMode: 'thinking',
    })
    const element = await mount()

    expect(element.querySelector('.composer-reasoning-button')).toBeNull()
    expect(element.querySelector('.composer-model-mode')?.textContent).toBe('thinking')
  })
})
