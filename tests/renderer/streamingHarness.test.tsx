import { act, Profiler } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  ConnectionStatus,
  PromptEvent,
  SessionSnapshot,
  SessionSummary,
  StoredMessage,
} from '@shared/protocol'
import App from '@renderer/App'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

// Deterministic streaming harness: one scripted turn through the real renderer
// stack (App -> SessionWorkspace -> runtime -> Transcript -> MessageItem), with
// counters for the work a single delta can cause. The numbers are asserted, not
// thresholded, so a regression either way is visible in the diff.
const counters = vi.hoisted(() => ({
  commits: 0,
  markdownParses: 0,
  railMeasures: 0,
  deltaDispatches: 0,
}))

vi.mock('react-markdown', async (importOriginal) => {
  const actual = await importOriginal<{ default: (props: unknown) => unknown }>()
  const { createElement: h } = await import('react')
  return {
    ...actual,
    default: (props: unknown) => {
      counters.markdownParses += 1
      return h(actual.default as never, props as never)
    },
  }
})

vi.mock('@renderer/state/chatReducer', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@renderer/state/chatReducer')>()
  const seen = new WeakSet<object>()
  return {
    ...actual,
    chatReducer: (
      state: Parameters<typeof actual.chatReducer>[0],
      action: Parameters<typeof actual.chatReducer>[1],
    ) => {
      if (action !== null && typeof action === 'object' && !seen.has(action)) {
        seen.add(action)
        if (action.type === 'prompt/delta') counters.deltaDispatches += 1
      }
      return actual.chatReducer(state, action)
    },
  }
})

const FRAME_COUNT = 8
const DELTAS_PER_FRAME = 3
const REQUEST_ID = 'request-stream'

const session: SessionSummary = {
  id: 'session-a',
  title: 'Session A',
  createdAt: '2026-01-01T00:00:00.000Z',
  updatedAt: '2026-01-01T00:00:01.000Z',
}

function stored(
  id: string,
  role: StoredMessage['role'],
  content: string,
): StoredMessage {
  return {
    id,
    role,
    content,
    createdAt: '2026-01-01T00:00:00.000Z',
    status: 'complete',
  }
}

const HISTORY: StoredMessage[] = [
  stored('user-1', 'user', 'What changed in this release?'),
  stored('assistant-1', 'assistant', 'A short answer.'),
]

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

let promptListeners = new Set<(event: PromptEvent) => void>()
// Explicit frame stepping: requestAnimationFrame callbacks queue here and the test
// decides when a frame happens, so delta coalescing is deterministic.
let frameQueue: FrameCallback[] = []

type FrameCallback = (time: number) => void

async function flushFrame(): Promise<void> {
  const callbacks = frameQueue
  frameQueue = []
  await act(async () => {
    for (const callback of callbacks) callback(0)
    for (let index = 0; index < 6; index += 1) await Promise.resolve()
  })
}

function snapshot(messages: StoredMessage[]): SessionSnapshot {
  return { session, messages }
}

async function emit(event: PromptEvent): Promise<void> {
  await act(async () => {
    for (const listener of promptListeners) listener(event)
    for (let index = 0; index < 6; index += 1) await Promise.resolve()
  })
}

let root: Root | null = null
let container: HTMLDivElement | null = null

function transcriptScroller(): HTMLElement {
  const scroller = container!.querySelector<HTMLElement>('.chat-view:not([hidden]) .transcript')
  if (!scroller) throw new Error('missing transcript scroller')
  return scroller
}

function setMetrics(): void {
  const scroller = transcriptScroller()
  Object.defineProperty(scroller, 'scrollHeight', { value: 4000, configurable: true })
  Object.defineProperty(scroller, 'clientHeight', { value: 400, configurable: true })
  Object.defineProperty(scroller, 'scrollTop', { value: 0, writable: true, configurable: true })
}

async function mount(): Promise<HTMLDivElement> {
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
  await act(async () => {
    root?.render(
      <Profiler
        id="app"
        onRender={() => {
          counters.commits += 1
        }}
      >
        <App />
      </Profiler>,
    )
  })
  await act(async () => {
    for (let index = 0; index < 10; index += 1) await Promise.resolve()
  })
  return container
}

function type(value: string): void {
  const field = container!.querySelector<HTMLTextAreaElement>('#composer-input')!
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set
  act(() => {
    setter?.call(field, value)
    field.dispatchEvent(new Event('input', { bubbles: true }))
  })
}

async function pressEnter(): Promise<void> {
  await act(async () => {
    container!
      .querySelector<HTMLTextAreaElement>('#composer-input')!
      .dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    for (let index = 0; index < 10; index += 1) await Promise.resolve()
  })
}

async function runOneTurn(): Promise<void> {
  setMetrics()
  counters.commits = 0
  counters.markdownParses = 0
  counters.railMeasures = 0
  counters.deltaDispatches = 0

  type('Stream a long answer')
  await pressEnter()

  await emit({
    type: 'start',
    requestId: REQUEST_ID,
    sessionId: session.id,
  })
  await flushFrame()
  for (let frame = 0; frame < FRAME_COUNT; frame += 1) {
    for (let delta = 0; delta < DELTAS_PER_FRAME; delta += 1) {
      await emit({
        type: 'delta',
        requestId: REQUEST_ID,
        content: `token-${frame * DELTAS_PER_FRAME + delta} `,
      })
    }
    await flushFrame()
  }
  await emit({
    type: 'done',
    requestId: REQUEST_ID,
    sessionId: session.id,
    metadata: undefined,
  })
  await flushFrame()
}

// Counters captured for one streamed turn of DELTA_COUNT deltas.
// Update together when a measured optimization changes them.
const ONE_TURN = {
  commits: 35,
  markdownParses: 11,
  railMeasures: 3,
  deltaDispatches: 0,
}

beforeEach(() => {
  vi.clearAllMocks()
  promptListeners = new Set()
  counters.commits = 0
  counters.markdownParses = 0
  counters.railMeasures = 0
  counters.deltaDispatches = 0
  const originalRect = Element.prototype.getBoundingClientRect
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (
    this: Element,
  ) {
    if ((this as HTMLElement).dataset?.messageId) counters.railMeasures += 1
    return originalRect.call(this)
  })
  Element.prototype.scrollIntoView = () => {}
  vi.stubGlobal('matchMedia', () => ({
    media: '(max-width: 720px)',
    matches: false,
    addEventListener: () => {},
    removeEventListener: () => {},
  }))
  frameQueue = []
  vi.stubGlobal('requestAnimationFrame', (callback: FrameCallback) => {
    frameQueue.push(callback)
    return frameQueue.length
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
  vi.stubGlobal('innerWidth', 1200)
  vi.stubGlobal('innerHeight', 800)
  api.getIdentity.mockResolvedValue({ nodeId: 'client-node' })
  api.getConfig.mockResolvedValue({ serverTicket: null, serverNodeId: null, relayUrl: null })
  api.getConnectionStatus.mockResolvedValue({ state: 'connected' } satisfies ConnectionStatus)
  api.listSessions.mockResolvedValue([session])
  api.getActiveSession.mockResolvedValue(snapshot(HISTORY))
  api.getNotices.mockResolvedValue([])
  api.promptHistory.mockResolvedValue([])
  api.modelsCatalog.mockResolvedValue({
    providers: [],
    currentModel: 'hermes-test',
    currentProvider: 'test',
  })
  api.serverCommands.mockResolvedValue([])
  api.sendPrompt.mockResolvedValue({ requestId: REQUEST_ID })
  api.cancelPrompt.mockResolvedValue(true)
  api.attachmentSupported.mockResolvedValue(true)
  api.listDownloads.mockResolvedValue([])
  api.activateSession.mockResolvedValue(snapshot(HISTORY))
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

describe('streaming harness', () => {
  it('counts the work one streamed turn causes', async () => {
    const element = await mount()
    expect(element.querySelector('.chat-view:not([hidden])')).not.toBeNull()

    await runOneTurn()

    expect(api.sendPrompt).toHaveBeenCalledWith({
      sessionId: session.id,
      text: 'Stream a long answer',
    })
    expect(container!.querySelector('.chat-view:not([hidden])')).not.toBeNull()

    const measured = {
      commits: counters.commits,
      markdownParses: counters.markdownParses,
      railMeasures: counters.railMeasures,
      deltaDispatches: counters.deltaDispatches,
    }
    expect(measured).toEqual(ONE_TURN)
  })
})
