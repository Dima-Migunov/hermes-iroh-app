import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ConnectionStatus, PromptEvent, SessionSnapshot, SessionSummary, StoredMessage } from 'hermes-app-common'
import App from '@renderer/App'
import { toThreadMessages } from 'hermes-app-common'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const session: SessionSummary = {
  id: 'session-a',
  title: 'Session A',
  createdAt: '2026-01-01T00:00:00.000Z',
  updatedAt: '2026-01-01T00:00:01.000Z',
}

const secondSession: SessionSummary = {
  id: 'session-b',
  title: 'Session B',
  createdAt: '2026-01-01T00:00:02.000Z',
  updatedAt: '2026-01-01T00:00:03.000Z',
}

const thirdSession: SessionSummary = {
  id: 'session-c',
  title: 'Session C',
  createdAt: '2026-01-01T00:00:04.000Z',
  updatedAt: '2026-01-01T00:00:05.000Z',
}

const runtimeReset = vi.hoisted(() => vi.fn())
const runtimeAppend = vi.hoisted(() => vi.fn())
const runtimeStartRun = vi.hoisted(() => vi.fn())
const runtimeCancelRun = vi.hoisted(() => vi.fn())

vi.mock('@assistant-ui/react', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@assistant-ui/react')>()
  const wrappedThreads = new WeakSet<object>()
  return {
    ...actual,
    useLocalRuntime: (model: Parameters<typeof actual.useLocalRuntime>[0]) => {
      const runtime = actual.useLocalRuntime(model)
      if (!wrappedThreads.has(runtime.thread)) {
        const reset = runtime.thread.reset.bind(runtime.thread)
        const append = runtime.thread.append.bind(runtime.thread)
        const startRun = runtime.thread.startRun.bind(runtime.thread)
        const cancelRun = runtime.thread.cancelRun.bind(runtime.thread)
        runtime.thread.reset = (messages) => {
          runtimeReset(messages)
          reset(messages)
        }
        runtime.thread.append = (message) => {
          runtimeAppend(message)
          return append(message)
        }
        runtime.thread.startRun = (options) => {
          runtimeStartRun(options)
          return startRun(options)
        }
        runtime.thread.cancelRun = () => {
          runtimeCancelRun()
          return cancelRun()
        }
        wrappedThreads.add(runtime.thread)
      }
      return runtime
    },
  }
})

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
  filesList: vi.fn(),
  filesCreateDirectory: vi.fn(),
  filesDelete: vi.fn(),
  filesDownload: vi.fn(),
  filesUploadBegin: vi.fn(),
  filesUploadChunk: vi.fn(),
  filesUploadFinish: vi.fn(),
  filesUploadCancel: vi.fn(),
  modelsCatalog: vi.fn(),
  selectModel: vi.fn(),
  listDownloads: vi.fn(),
  startDownload: vi.fn(),
  pauseDownload: vi.fn(),
  resumeDownload: vi.fn(),
  cancelDownload: vi.fn(),
  openDownload: vi.fn(),
  saveDownloadAs: vi.fn(),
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

let viewportWidth = 721
let promptListeners = new Set<(event: PromptEvent) => void>()
const promptListener = (event: PromptEvent): void => {
  for (const listener of promptListeners) listener(event)
}
let connectionListener: ((status: ConnectionStatus) => void) | null = null
let mediaListeners = new Set<(event: MediaQueryListEvent) => void>()

const mediaQueryList = {
  media: '(max-width: 720px)',
  get matches(): boolean {
    return viewportWidth <= 720
  },
  addEventListener: (_type: 'change', listener: (event: MediaQueryListEvent) => void): void => {
    mediaListeners.add(listener)
  },
  removeEventListener: (_type: 'change', listener: (event: MediaQueryListEvent) => void): void => {
    mediaListeners.delete(listener)
  },
}

function resize(width: number): void {
  viewportWidth = width
  for (const listener of mediaListeners) {
    listener({ matches: mediaQueryList.matches } as MediaQueryListEvent)
  }
}

function snapshot(messages: StoredMessage[] = [], selected = session): SessionSnapshot {
  return { session: selected, messages }
}

function stored(id: string, content: string): StoredMessage {
  return {
    id,
    role: 'assistant',
    content,
    createdAt: '2026-01-01T00:00:00.000Z',
    status: 'complete',
  }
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

function textarea(element: HTMLElement): HTMLTextAreaElement {
  return element.querySelector<HTMLTextAreaElement>('#composer-input')!
}

function type(element: HTMLElement, value: string): void {
  const field = textarea(element)
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set
  act(() => {
    setter?.call(field, value)
    field.dispatchEvent(new Event('input', { bubbles: true }))
  })
}

async function pressEnter(element: HTMLElement): Promise<void> {
  await act(async () => {
    textarea(element).dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    await Promise.resolve()
    await Promise.resolve()
  })
}

async function flushRuntime(): Promise<void> {
  await act(async () => {
    for (let index = 0; index < 10; index += 1) await Promise.resolve()
  })
}

async function selectSession(element: HTMLElement, title: string): Promise<void> {
  const button = [...element.querySelectorAll<HTMLButtonElement>('.session-button')].find((item) =>
    item.textContent?.includes(title),
  )
  if (!button) throw new Error(`Missing session row: ${title}`)
  await act(async () => {
    button.click()
    await Promise.resolve()
    await Promise.resolve()
  })
}

function visibleWorkspace(element: HTMLElement): HTMLElement {
  return element.querySelector<HTMLElement>('.chat-view:not([hidden])')!
}

function queueTexts(scope: ParentNode): string[] {
  return [...scope.querySelectorAll('.prompt-queue-text')].map((item) => item.textContent ?? '')
}

beforeEach(() => {
  vi.clearAllMocks()
  Element.prototype.scrollIntoView = () => {}
  viewportWidth = 721
  mediaListeners = new Set()
  promptListeners = new Set()
  connectionListener = null
  vi.stubGlobal('matchMedia', vi.fn(() => mediaQueryList))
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
  api.listSessions.mockResolvedValue([session, secondSession])
  api.getActiveSession.mockResolvedValue(snapshot())
  api.getNotices.mockResolvedValue([])
  api.modelsCatalog.mockResolvedValue({
    providers: [
      {
        slug: 'test',
        name: 'Test',
        models: ['hermes-test'],
        totalModels: 1,
        isCurrent: true,
      },
    ],
    currentModel: 'hermes-test',
    currentProvider: 'test',
  })
  api.selectModel.mockResolvedValue('')
  api.sendPrompt.mockResolvedValue({ requestId: 'request-a' })
  api.respondToPrompt.mockResolvedValue(true)
  api.attachmentSupported.mockResolvedValue(true)
  api.cancelPrompt.mockResolvedValue(true)
  api.filesList.mockResolvedValue({
    path: '/home/user',
    parent: null,
    canChangePath: true,
    roots: [
      { label: 'Home', path: '/home/user' },
      { label: 'Served files', path: '/srv/hermes-files' },
    ],
    entries: [
      {
        name: 'report.txt',
        path: '/home/user/report.txt',
        isDirectory: false,
        size: 5,
        mtime: 1700000000,
        mimeType: 'text/plain',
      },
      {
        name: 'notes',
        path: '/home/user/notes',
        isDirectory: true,
        size: null,
        mtime: 1700000000,
        mimeType: null,
      },
    ],
  })
  api.filesUploadBegin.mockResolvedValue('11111111-1111-4111-8111-111111111111')
  api.filesUploadChunk.mockResolvedValue(undefined)
  api.filesUploadFinish.mockResolvedValue({
    name: 'new.txt',
    path: '/home/user/new.txt',
    isDirectory: false,
    size: 3,
    mtime: null,
    mimeType: 'text/plain',
  })
  api.filesUploadCancel.mockResolvedValue(undefined)
  api.createSession.mockResolvedValue(secondSession)
  api.activateSession.mockImplementation(async (id: string) => ({
    session: id === session.id ? session : secondSession,
    messages: [],
  }))
  api.deleteSession.mockResolvedValue({
    sessions: [session, secondSession],
    activeSession: snapshot([], secondSession),
  })
  api.onPromptEvent.mockImplementation((listener: (event: PromptEvent) => void) => {
    promptListeners.add(listener)
    return () => {
      promptListeners.delete(listener)
    }
  })
  api.onConnectionStatus.mockImplementation((listener: (status: ConnectionStatus) => void) => {
    connectionListener = listener
    return () => undefined
  })
  api.onHistoryChanged.mockReturnValue(() => undefined)
  api.onNotice.mockReturnValue(() => undefined)
  api.listDownloads.mockResolvedValue([])
  api.startDownload.mockResolvedValue({
    id: 'file-1',
    toolCallId: 'serve_files',
    name: 'backup.tar',
    mime: 'application/x-tar',
    size: 1024,
    bytes: 0,
    status: 'offered',
  })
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

describe('responsive app state', () => {
  it('uses the 720 px boundary without remounting chat state', async () => {
    const element = await mount()
    const app = element.querySelector<HTMLElement>('.app')!
    const field = textarea(element)
    const composer = element.querySelector<HTMLElement>('.composer')!

    expect(app.classList.contains('app--compact')).toBe(false)

    await act(async () => resize(720))
    expect(app.classList.contains('app--compact')).toBe(true)

    await act(async () => resize(721))
    expect(app.classList.contains('app--compact')).toBe(false)
    expect(textarea(element)).toBe(field)
    expect(element.querySelector('.composer')).toBe(composer)
  })

  it('starts prompts through the runtime and renders streamed answers with metadata', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()

    expect(runtimeAppend).toHaveBeenCalledWith(
      expect.objectContaining({
        role: 'user',
        content: [{ type: 'text', text: 'first prompt' }],
        startRun: false,
      }),
    )
    expect(runtimeStartRun).toHaveBeenCalledOnce()
    expect(api.sendPrompt).toHaveBeenCalledWith({ sessionId: session.id, text: 'first prompt' })

    await act(async () => {
      promptListener?.({ type: 'start', requestId: 'request-a', sessionId: session.id })
      promptListener?.({ type: 'delta', requestId: 'request-a', content: 'hello' })
    })
    await flushRuntime()

    expect(element.querySelector('.message--assistant .markdown')?.textContent).toContain('hello')

    await act(async () => {
      promptListener?.({
        type: 'done',
        requestId: 'request-a',
        sessionId: session.id,
        metadata: {
          schema: 1,
          generated_at: '2026-01-01T00:00:02.000Z',
          latency_ms: 12,
          model: 'hermes-test',
        },
      })
    })
    await flushRuntime()

    expect(element.querySelector('button.copy-button')?.textContent).toBe('Copy answer')
    expect(element.querySelector('.composer-metadata')?.textContent).toContain('hermes-test')
  })

  it('answers a live prompt_user with top-level choices', async () => {
    const element = await mount()
    type(element, 'choose a criterion')
    await pressEnter(element)
    await flushRuntime()

    await act(async () => {
      promptListener?.({ type: 'start', requestId: 'request-a', sessionId: session.id })
      promptListener?.({
        type: 'tool',
        requestId: 'request-a',
        sessionId: session.id,
        id: 'call-1',
        name: 'prompt_user',
        arguments: {
          question: 'Which criterion?',
          choices: ['Population', 'GDP'],
        },
        truncated: false,
        lineIndex: -1,
        mode: 'prompt_user',
      })
      promptListener?.({
        type: 'tool_wait',
        requestId: 'request-a',
        sessionId: session.id,
        uiRequestId: 'ui-1',
        toolCallId: 'call-1',
        responseType: 'answer',
      })
      promptListener?.({
        type: 'delta',
        requestId: 'request-a',
        content: 'Redirected current run.\n',
      })
    })
    await flushRuntime()

    const choices = element.querySelectorAll<HTMLButtonElement>('button[data-aui="button"]')
    expect(choices).toHaveLength(2)
    await act(async () => {
      choices[1]!.click()
    })
    await flushRuntime()

    expect(api.respondToPrompt).toHaveBeenCalledWith({
      requestId: 'ui-1',
      toolCallId: 'call-1',
      responseType: 'answer',
      payload: { value: 'GDP' },
    })
    expect(element.querySelectorAll('input[type="radio"]')).toHaveLength(0)
    expect(element.querySelectorAll('button[data-aui="button"]')).toHaveLength(0)
    expect(element.textContent).toContain('Answered: GDP')

    await act(async () => {
      promptListener?.({
        type: 'error',
        requestId: 'request-a',
        sessionId: session.id,
        code: 'timeout',
        message: 'The server stopped responding for 660 seconds. Reconnect and try again.',
      })
    })
    await flushRuntime()

    expect(element.textContent).toContain('Answered: GDP')
  })

  it('keeps an old unanswered prompt read-only while a new turn runs', async () => {
    api.getActiveSession.mockResolvedValue(
      snapshot([
        {
          id: 'assistant-old',
          role: 'assistant',
          content: '',
          createdAt: '2026-01-01T00:00:00.000Z',
          status: 'interrupted',
          toolCalls: [
            {
              id: 'old-call',
              name: 'prompt_user',
              mode: 'prompt_user',
              arguments: { question: 'Old question?', choices: ['A', 'B'] },
              lineIndex: -1,
            },
          ],
        },
      ]),
    )

    const element = await mount()
    expect(element.querySelectorAll('input[type="radio"]')).toHaveLength(0)
    expect(element.textContent).toContain('Old question?')

    type(element, 'new prompt')
    await pressEnter(element)
    await flushRuntime()

    expect(element.querySelectorAll('input[type="radio"]')).toHaveLength(0)
    expect(element.querySelectorAll('button[data-aui="button"]')).toHaveLength(0)
    expect(element.textContent).toContain('Not answered')
  })

  it('submits an attachment-only prompt with the file part and payload', async () => {
    const element = await mount()
    const input = element.querySelector<HTMLInputElement>('.composer input[type="file"]')
    if (!input) throw new Error('file input not found')
    const file = new File([new Uint8Array([1, 2, 3])], 'notes.txt', { type: 'text/plain' })

    await act(async () => {
      Object.defineProperty(input, 'files', { configurable: true, value: [file] })
      input.dispatchEvent(new Event('change', { bubbles: true }))
      await new Promise((resolve) => setTimeout(resolve, 10))
    })

    expect(element.querySelector('.pending-attachment-name')?.textContent).toBe('notes.txt')
    await pressEnter(element)
    await flushRuntime()

    expect(runtimeAppend).toHaveBeenCalledWith(
      expect.objectContaining({
        role: 'user',
        content: [
          {
            type: 'file',
            id: expect.any(String),
            data: 'AQID',
            mimeType: 'text/plain',
            filename: 'notes.txt',
          },
        ],
        startRun: false,
      }),
    )
    expect(api.sendPrompt).toHaveBeenCalledWith({
      sessionId: session.id,
      text: '',
      attachments: [
        expect.objectContaining({
          kind: 'file',
          name: 'notes.txt',
          mime: 'text/plain',
          size: 3,
          data: 'AQID',
        }),
      ],
    })
    expect(element.querySelector('.pending-attachments')).toBeNull()
  })

  it('caps the prompt queue at eight drafts and explains the limit', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()

    for (let index = 0; index < 8; index += 1) {
      type(element, `queued ${index}`)
      await pressEnter(element)
      await flushRuntime()
    }
    expect(queueTexts(visibleWorkspace(element))).toHaveLength(8)

    type(element, 'overflow')
    await pressEnter(element)
    await flushRuntime()

    expect(queueTexts(visibleWorkspace(element))).toHaveLength(8)
    expect(element.querySelector('.composer-attachment-error')?.textContent).toContain(
      'prompt queue is full',
    )
  })

  it('queues a follow-up while generating without starting a second run', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()

    expect(api.sendPrompt).toHaveBeenCalledTimes(1)

    type(element, 'follow up')
    await pressEnter(element)
    await flushRuntime()

    expect(queueTexts(visibleWorkspace(element))).toEqual(['follow up'])
    expect(textarea(element).value).toBe('')
    expect(api.sendPrompt).toHaveBeenCalledTimes(1)
    expect(runtimeAppend).toHaveBeenCalledTimes(1)
  })

  it('keeps queued drafts in order and removes only the selected one', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()

    type(element, 'second')
    await pressEnter(element)
    await flushRuntime()
    type(element, 'third')
    await pressEnter(element)
    await flushRuntime()

    const workspace = visibleWorkspace(element)
    expect(queueTexts(workspace)).toEqual(['second', 'third'])

    const remove = workspace.querySelector<HTMLButtonElement>('.prompt-queue-remove')
    expect(remove?.getAttribute('aria-label')).toBe('Remove queued message second')

    await act(async () => {
      remove?.click()
      await Promise.resolve()
    })

    expect(queueTexts(workspace)).toEqual(['third'])
  })

  it('keeps queues isolated per session', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()

    type(element, 'queued in a')
    await pressEnter(element)
    await flushRuntime()
    expect(queueTexts(visibleWorkspace(element))).toEqual(['queued in a'])

    await selectSession(element, 'Session B')
    expect(queueTexts(visibleWorkspace(element))).toEqual([])
    expect(
      element.querySelector('[data-session-id="session-a"] .prompt-queue-text')?.textContent,
    ).toBe('queued in a')

    await selectSession(element, 'Session A')
    expect(queueTexts(visibleWorkspace(element))).toEqual(['queued in a'])
  })

  it('starts the first queued draft when the active response completes', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()
    type(element, 'follow up')
    await pressEnter(element)
    await flushRuntime()

    expect(queueTexts(visibleWorkspace(element))).toEqual(['follow up'])

    api.sendPrompt.mockResolvedValueOnce({ requestId: 'request-b' })
    await act(async () => {
      promptListener?.({ type: 'done', requestId: 'request-a', sessionId: session.id })
      await Promise.resolve()
    })
    await flushRuntime()

    expect(queueTexts(visibleWorkspace(element))).toEqual([])
    expect(api.sendPrompt).toHaveBeenCalledTimes(2)
    expect(api.sendPrompt).toHaveBeenLastCalledWith({
      sessionId: session.id,
      text: 'follow up',
    })
    expect(runtimeStartRun).toHaveBeenCalledTimes(2)
  })

  it('starts the next queued draft after a failure', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()
    type(element, 'follow up')
    await pressEnter(element)
    await flushRuntime()

    api.sendPrompt.mockResolvedValueOnce({ requestId: 'request-b' })
    await act(async () => {
      promptListener?.({
        type: 'error',
        requestId: 'request-a',
        sessionId: session.id,
        code: 'server',
        message: 'boom',
      })
      await Promise.resolve()
    })
    await flushRuntime()

    expect(queueTexts(visibleWorkspace(element))).toEqual([])
    expect(api.sendPrompt).toHaveBeenLastCalledWith({
      sessionId: session.id,
      text: 'follow up',
    })
  })

  it('keeps the queue after stop and starts the next draft', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()
    type(element, 'second')
    await pressEnter(element)
    await flushRuntime()
    type(element, 'third')
    await pressEnter(element)
    await flushRuntime()

    api.sendPrompt.mockResolvedValueOnce({ requestId: 'request-b' })
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      await Promise.resolve()
    })
    await flushRuntime()

    expect(runtimeCancelRun).toHaveBeenCalled()
    expect(queueTexts(visibleWorkspace(element))).toEqual(['third'])
    expect(api.sendPrompt).toHaveBeenLastCalledWith({
      sessionId: session.id,
      text: 'second',
    })
  })

  it('retries a queued draft when the server is still busy', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()
    type(element, 'follow up')
    await pressEnter(element)
    await flushRuntime()

    api.sendPrompt.mockRejectedValueOnce({ code: 'busy', message: 'Session is busy.' })
    api.sendPrompt.mockResolvedValueOnce({ requestId: 'request-b' })
    await act(async () => {
      promptListener?.({ type: 'done', requestId: 'request-a', sessionId: session.id })
      await Promise.resolve()
    })
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 300))
    })
    await flushRuntime()

    expect(api.sendPrompt).toHaveBeenCalledTimes(3)
    expect(api.sendPrompt).toHaveBeenLastCalledWith({
      sessionId: session.id,
      text: 'follow up',
    })
  })

  it('does not restore or send queued drafts after a remount', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()
    type(element, 'queued before restart')
    await pressEnter(element)
    await flushRuntime()

    expect(queueTexts(visibleWorkspace(element))).toEqual(['queued before restart'])
    expect(api.sendPrompt).toHaveBeenCalledTimes(1)

    await act(async () => root?.unmount())
    container?.remove()
    root = null
    container = null

    const restarted = await mount()
    await flushRuntime()

    expect(visibleWorkspace(restarted).querySelector('.prompt-queue-text')).toBeNull()
    expect(api.sendPrompt).toHaveBeenCalledTimes(1)
    expect(runtimeAppend).toHaveBeenCalledTimes(1)
  })

  it('cancels an active run through the runtime', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()
    await act(async () => {
      promptListener?.({ type: 'start', requestId: 'request-a', sessionId: session.id })
    })
    await flushRuntime()

    await act(async () => {
      element.querySelector<HTMLButtonElement>('button[aria-label="Stop"]')?.click()
    })
    await flushRuntime()

    expect(runtimeCancelRun).toHaveBeenCalledOnce()
    expect(api.cancelPrompt).toHaveBeenCalledOnce()
    expect(element.querySelector('.message--assistant')).not.toBeNull()
    expect(element.textContent).toContain('Response interrupted before completion.')
  })

  it('opens and closes the command palette without touching an active run', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()
    await act(async () => {
      promptListener?.({ type: 'start', requestId: 'request-a', sessionId: session.id })
    })
    await flushRuntime()

    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, cancelable: true, bubbles: true }),
      )
      await Promise.resolve()
      await Promise.resolve()
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
    expect(document.body.querySelector('[data-slot="dialog-content"]')).not.toBeNull()
    expect(runtimeCancelRun).not.toHaveBeenCalled()

    await act(async () => {
      const input = document.body.querySelector<HTMLInputElement>('[data-slot="command-input"]')!
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(document.body.querySelector('[data-slot="dialog-content"]')).toBeNull()
    expect(runtimeCancelRun).not.toHaveBeenCalled()
    expect(api.cancelPrompt).not.toHaveBeenCalled()
  })

  it('returns to chat when a session is chosen from the palette on the Settings page', async () => {
    const element = await mount()
    const openPalette = async (): Promise<void> => {
      await act(async () => {
        window.dispatchEvent(
          new KeyboardEvent('keydown', {
            key: 'k',
            ctrlKey: true,
            cancelable: true,
            bubbles: true,
          }),
        )
        await new Promise((resolve) => setTimeout(resolve, 0))
      })
    }
    const choose = async (label: string): Promise<void> => {
      const item = [
        ...document.body.querySelectorAll<HTMLElement>('[data-slot="command-item"]'),
      ].find((entry) => entry.textContent?.includes(label))
      await act(async () => {
        item?.click()
        await Promise.resolve()
        await Promise.resolve()
      })
    }

    await openPalette()
    await choose('Settings')
    expect(element.querySelector('#settings-page-heading')).not.toBeNull()

    await openPalette()
    await choose('Session B')
    await flushRuntime()

    expect(element.querySelector('#settings-page-heading')).toBeNull()
    expect(element.querySelector('textarea')).not.toBeNull()
    expect(api.activateSession).toHaveBeenCalledWith('session-b')
  })

  it('waits for a Download click before starting a served file', async () => {
    const element = await mount()
    type(element, 'send me the backup')
    await pressEnter(element)
    await flushRuntime()

    await act(async () => {
      promptListener?.({ type: 'start', requestId: 'request-a', sessionId: session.id })
      promptListener?.({
        type: 'file_ref',
        requestId: 'request-a',
        sessionId: session.id,
        id: 'file-1',
        toolCallId: 'serve_files',
        name: 'backup.tar',
        mime: 'application/x-tar',
        size: 1024,
      })
    })
    await flushRuntime()

    const download = [...element.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === 'Download',
    )
    expect(download).toBeDefined()
    expect(element.textContent).toContain('Available')
    expect(api.startDownload).not.toHaveBeenCalled()
    expect(api.cancelPrompt).not.toHaveBeenCalled()

    await act(async () => {
      download?.click()
      await Promise.resolve()
    })
    expect(api.startDownload).toHaveBeenCalledWith('file-1')
  })

  it('shows a served image preview before download without starting a transfer', async () => {
    const element = await mount()
    type(element, 'send me the image')
    await pressEnter(element)
    await flushRuntime()
    const preview = '/9j/AA=='

    await act(async () => {
      promptListener?.({ type: 'start', requestId: 'request-a', sessionId: session.id })
      promptListener?.({
        type: 'file_ref',
        requestId: 'request-a',
        sessionId: session.id,
        id: 'file-1',
        toolCallId: 'serve_files',
        name: 'photo.png',
        mime: 'image/png',
        size: 1024,
        preview,
      })
    })
    await flushRuntime()

    const rendered = element.querySelector<HTMLImageElement>('img.served-file-preview')
    expect(rendered?.getAttribute('src')).toBe(`data:image/jpeg;base64,${preview}`)
    expect(element.textContent).toContain('Download')
    expect(element.querySelector('button.served-file-thumbnail')).toBeNull()
    expect(api.startDownload).not.toHaveBeenCalled()
  })

  it('shows a rejected submission banner while connected and keeps the user message', async () => {
    api.sendPrompt.mockRejectedValue(
      Object.assign(new Error('connection closed'), { code: 'network' }),
    )
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()

    expect(element.querySelector('.message--assistant')).toBeNull()
    expect(element.querySelector('.error-banner')?.textContent).toContain('connection closed')
    expect(element.textContent).toContain('first prompt')

    const dismiss = [...element.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === 'Dismiss',
    )
    await act(async () => {
      dismiss?.click()
      await Promise.resolve()
    })
    expect(element.querySelector('.error-banner')).toBeNull()
    expect(element.textContent).toContain('first prompt')
  })

  it('preserves the active session, draft, generation, and connection across live resizes', async () => {
    const element = await mount()
    const field = textarea(element)
    const transcript = element.querySelector('.transcript')

    type(element, 'first prompt')
    await pressEnter(element)
    act(() => {
      promptListener?.({ type: 'start', requestId: 'request-a', sessionId: session.id })
      connectionListener?.({ state: 'connecting', message: 'Reconnecting' })
    })
    type(element, 'draft while streaming')

    expect(textarea(element).value).toBe('draft while streaming')
    expect(element.querySelector('.session-row--active')?.textContent).toContain('Session A')
    expect(element.querySelector('button[aria-label="Stop"]')).not.toBeNull()
    expect(element.querySelector('.sidebar-status-label')?.textContent).toBe('Connecting…')

    await act(async () => resize(720))

    expect(element.querySelector('.app')?.classList.contains('app--compact')).toBe(true)
    expect(element.querySelector('.session-row--active')?.textContent).toContain('Session A')
    expect(textarea(element)).toBe(field)
    expect(textarea(element).value).toBe('draft while streaming')
    expect(element.querySelector('.transcript')).toBe(transcript)
    expect(element.querySelector('button[aria-label="Stop"]')).not.toBeNull()
    expect(element.querySelector('.sidebar-status-label')?.textContent).toBe('Connecting…')
    expect(api.getActiveSession).toHaveBeenCalledTimes(1)
    // The shared controller subscribes for previews, and the runtime adapter subscribes for the run.
    expect(api.onPromptEvent).toHaveBeenCalledTimes(2)

    await act(async () => resize(721))

    expect(element.querySelector('.app')?.classList.contains('app--compact')).toBe(false)
    expect(textarea(element)).toBe(field)
    expect(textarea(element).value).toBe('draft while streaming')
    expect(element.querySelector('.transcript')).toBe(transcript)
    expect(element.querySelector('button[aria-label="Stop"]')).not.toBeNull()
    expect(element.querySelector('.sidebar-status-label')?.textContent).toBe('Connecting…')
    expect(api.getActiveSession).toHaveBeenCalledTimes(1)
    expect(api.onPromptEvent).toHaveBeenCalledTimes(2)
  })

  it('keeps a streaming session alive while another session is active', async () => {
    api.sendPrompt.mockResolvedValueOnce({ requestId: 'request-a' })
    const element = await mount()

    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()
    await act(async () => {
      promptListener?.({ type: 'start', requestId: 'request-a', sessionId: session.id })
      promptListener?.({ type: 'delta', requestId: 'request-a', content: 'streaming A' })
    })
    await flushRuntime()

    await selectSession(element, 'Session B')
    expect(element.querySelector('.session-row--active')?.textContent).toContain('Session B')
    expect(
      element.querySelector('[data-session-id="session-a"]')?.hasAttribute('hidden'),
    ).toBe(true)

    await act(async () => {
      promptListener?.({ type: 'delta', requestId: 'request-a', content: ' and more' })
    })
    await flushRuntime()

    await selectSession(element, 'Session A')
    const activeWorkspace = element.querySelector<HTMLElement>('.chat-view:not([hidden])')!
    expect(activeWorkspace.getAttribute('data-session-id')).toBe('session-a')
    expect(activeWorkspace.querySelector('.message--assistant .markdown')?.textContent).toContain(
      'streaming A and more',
    )
    expect(activeWorkspace.querySelector('button[aria-label="Stop"]')).not.toBeNull()
    expect(runtimeCancelRun).not.toHaveBeenCalled()
  })

  it('runs two sessions in parallel, cancels only the active one, and clears each badge', async () => {
    api.sendPrompt
      .mockResolvedValueOnce({ requestId: 'request-a' })
      .mockResolvedValueOnce({ requestId: 'request-b' })
    const element = await mount()

    type(element, 'prompt for A')
    await pressEnter(element)
    await flushRuntime()
    await act(async () => {
      promptListener?.({ type: 'start', requestId: 'request-a', sessionId: session.id })
    })
    await flushRuntime()

    await selectSession(element, 'Session B')
    type(element, 'prompt for B')
    await pressEnter(element)
    await flushRuntime()
    await act(async () => {
      promptListener?.({ type: 'start', requestId: 'request-b', sessionId: secondSession.id })
    })
    await flushRuntime()

    expect(element.querySelectorAll('.session-working')).toHaveLength(2)
    const rowA = [...element.querySelectorAll<HTMLLIElement>('.session-row')].find((row) =>
      row.textContent?.includes('Session A'),
    )!
    expect(rowA.querySelector('.session-button')?.textContent).toContain('Working')

    const escape = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })
    await act(async () => {
      window.dispatchEvent(escape)
      await Promise.resolve()
    })
    await flushRuntime()

    expect(escape.defaultPrevented).toBe(true)
    expect(api.cancelPrompt).toHaveBeenCalledExactlyOnceWith({ sessionId: secondSession.id })
    expect(element.querySelectorAll('.session-working')).toHaveLength(1)
    expect(rowA.querySelector('.session-working')).not.toBeNull()

    await act(async () => {
      promptListener?.({ type: 'done', requestId: 'request-a', sessionId: session.id })
    })
    await flushRuntime()

    expect(element.querySelectorAll('.session-working')).toHaveLength(0)
    expect(api.cancelPrompt).toHaveBeenCalledTimes(1)
  })

  it('clears the working badge after a failed run', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    await flushRuntime()
    act(() => {
      promptListener?.({ type: 'start', requestId: 'request-a', sessionId: session.id })
    })
    await flushRuntime()

    expect(element.querySelectorAll('.session-working')).toHaveLength(1)

    await act(async () => {
      promptListener?.({
        type: 'error',
        requestId: 'request-a',
        sessionId: session.id,
        code: 'internal',
        message: 'boom',
      })
    })
    await flushRuntime()

    expect(element.querySelectorAll('.session-working')).toHaveLength(0)
    expect(api.cancelPrompt).not.toHaveBeenCalled()
  })

  it('keeps a separate composer draft for every visited session', async () => {
    const element = await mount()

    type(element, 'draft for A')
    await selectSession(element, 'Session B')
    expect(textarea(element).value).toBe('')

    type(element, 'draft for B')
    await selectSession(element, 'Session A')
    expect(textarea(element).value).toBe('draft for A')

    await selectSession(element, 'Session B')
    expect(textarea(element).value).toBe('draft for B')
  })
})

describe('empty-state suggestions', () => {
  it('shows chips on a message-less session and fills the composer without sending', async () => {
    const element = await mount()
    const workspace = visibleWorkspace(element)

    const chips = [...workspace.querySelectorAll<HTMLButtonElement>('.suggestion-chip')]
    expect(chips.length).toBeGreaterThanOrEqual(3)
    expect(chips.length).toBeLessThanOrEqual(4)

    const label = chips[0].textContent ?? ''
    await act(async () => {
      chips[0].click()
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(textarea(element).value).toBe(label)
    expect(document.activeElement).toBe(textarea(element))
    expect(runtimeAppend).not.toHaveBeenCalled()
    expect(runtimeStartRun).not.toHaveBeenCalled()
  })

  it('hides the chips once the session has a message', async () => {
    api.getActiveSession.mockResolvedValue(snapshot([stored('m1', 'A first message')]))
    const element = await mount()

    expect(element.querySelectorAll('.suggestion-chip').length).toBe(0)
  })

  it('renders two-line session rows without a preview', async () => {
    const element = await mount()
    type(element, 'What changed today?')
    await pressEnter(element)
    await flushRuntime()

    await act(async () => {
      promptListener?.({ type: 'start', requestId: 'request-preview', sessionId: session.id })
      promptListener?.({ type: 'delta', requestId: 'request-preview', content: 'Here is ' })
    })
    await flushRuntime()

    const row = element.querySelector<HTMLLIElement>('.session-row')!
    const button = row.querySelector<HTMLButtonElement>('.session-button')!
    const lines = [...button.children]

    expect(lines.map((line) => line.className)).toEqual(['session-title-row', 'session-meta'])
    expect(button.querySelector('.session-preview')).toBeNull()
    expect(button.querySelector('.session-title-row > .session-title')?.textContent).toBe(
      'Session A',
    )
    expect(button.querySelector('.session-meta > .session-time')?.textContent).not.toBe('')
    expect(button.querySelector('.session-meta')?.lastElementChild?.className).toBe(
      'session-working',
    )
  })
})

describe('compact drawer accessibility', () => {
  async function openDrawer(element: HTMLElement): Promise<HTMLElement> {
    await act(async () => resize(720))
    const toggle = element.querySelector<HTMLButtonElement>('.sidebar-toggle')!
    await act(async () => {
      toggle.focus()
      toggle.click()
    })
    return element.querySelector<HTMLElement>('#app-sidebar')!
  }

  it('marks the workspace inert while the compact drawer is open', async () => {
    const element = await mount()
    const drawer = await openDrawer(element)

    expect(drawer.getAttribute('role')).toBe('dialog')
    expect(drawer.getAttribute('aria-modal')).toBe('true')
    expect(element.querySelector<HTMLElement>('.workspace')?.hasAttribute('inert')).toBe(true)
    expect(drawer.contains(document.activeElement)).toBe(true)

    await act(async () => element.querySelector<HTMLButtonElement>('.sidebar-backdrop')!.click())

    expect(element.querySelector<HTMLElement>('.workspace')?.hasAttribute('inert')).toBe(false)
  })

  it('contains Tab and Shift+Tab within the open drawer', async () => {
    const element = await mount()
    const drawer = await openDrawer(element)
    const settings = drawer.querySelector<HTMLButtonElement>('button[aria-label="Settings"]')!
    const theme = drawer.querySelector<HTMLButtonElement>('button[aria-label^="Theme:"]')!
    const first = drawer.querySelector<HTMLButtonElement>('.sidebar-toggle')!

    await act(async () => theme.focus())
    const tab = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true })
    await act(async () => {
      theme.dispatchEvent(tab)
    })
    expect(tab.defaultPrevented).toBe(true)
    expect(document.activeElement).toBe(first)

    await act(async () => first.focus())
    const shiftTab = new KeyboardEvent('keydown', {
      key: 'Tab',
      shiftKey: true,
      bubbles: true,
      cancelable: true,
    })
    await act(async () => {
      first.dispatchEvent(shiftTab)
    })
    expect(shiftTab.defaultPrevented).toBe(true)
    expect(document.activeElement).toBe(theme)
    expect(document.activeElement).not.toBe(settings)
  })

  it('leaves Escape for browser/default behavior while idle without closing the drawer', async () => {
    const element = await mount()
    const drawer = await openDrawer(element)
    const escape = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })

    await act(async () => {
      drawer.dispatchEvent(escape)
    })

    expect(escape.defaultPrevented).toBe(false)
    expect(api.cancelPrompt).not.toHaveBeenCalled()
    expect(drawer.getAttribute('aria-modal')).toBe('true')
  })

  it('cancels an active response on Escape without closing the compact drawer', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    act(() => {
      promptListener?.({ type: 'start', requestId: 'request-a', sessionId: session.id })
    })
    const drawer = await openDrawer(element)
    const escape = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })

    await act(async () => {
      window.dispatchEvent(escape)
      await Promise.resolve()
    })

    expect(escape.defaultPrevented).toBe(true)
    expect(api.cancelPrompt).toHaveBeenCalledTimes(1)
    expect(drawer.getAttribute('aria-modal')).toBe('true')
  })

  it('contains drawer focus while generation keeps session actions available', async () => {
    const element = await mount()
    type(element, 'first prompt')
    await pressEnter(element)
    act(() => {
      promptListener?.({ type: 'start', requestId: 'request-a', sessionId: session.id })
    })
    const drawer = await openDrawer(element)
    const theme = drawer.querySelector<HTMLButtonElement>('button[aria-label^="Theme:"]')!
    const first = drawer.querySelector<HTMLButtonElement>('.sidebar-toggle')!
    const tab = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true })

    await act(async () => {
      theme.focus()
      theme.dispatchEvent(tab)
    })

    const sessionButton = drawer.querySelector<HTMLButtonElement>('.session-button')!
    expect(sessionButton.disabled).toBe(false)
    expect(sessionButton.textContent).toContain('Working')
    expect(drawer.querySelector<HTMLButtonElement>('.new-chat-button')?.disabled).toBe(false)
    expect(tab.defaultPrevented).toBe(true)
    expect(document.activeElement).toBe(first)
  })

  it('restores focus to the toggle after toggle and backdrop closes', async () => {
    const element = await mount()
    const drawer = await openDrawer(element)
    const toggle = drawer.querySelector<HTMLButtonElement>('.sidebar-toggle')!

    await act(async () => toggle.click())
    expect(document.activeElement).toBe(toggle)

    await act(async () => toggle.click())
    await act(async () => element.querySelector<HTMLButtonElement>('.sidebar-backdrop')!.click())
    expect(document.activeElement).toBe(toggle)
  })

  it('returns focus to the composer after creating or selecting a session', async () => {
    const element = await mount()
    let drawer = await openDrawer(element)

    await act(async () => {
      drawer.querySelector<HTMLButtonElement>('.new-chat-button')!.click()
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(document.activeElement).toBe(textarea(element))
    expect(element.querySelector('.session-row--active')?.textContent).toContain('Session B')

    drawer = element.querySelector<HTMLElement>('#app-sidebar')!
    await act(async () => drawer.querySelector<HTMLButtonElement>('.sidebar-toggle')!.click())
    await act(async () => {
      const second = [...drawer.querySelectorAll<HTMLButtonElement>('.session-button')].find(
        (button) => button.textContent?.includes('Session A'),
      )!
      second.click()
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(document.activeElement).toBe(textarea(element))
    expect(element.querySelector('.session-row--active')?.textContent).toContain('Session A')
  })

  it('resets the runtime thread with only the selected session history', async () => {
    const first = stored('message-a', 'Only session A')
    const second = stored('message-b', 'Only session B')
    const restored = stored('message-b-restored', 'Restored session B')
    api.getActiveSession.mockResolvedValue(snapshot([first]))
    api.activateSession.mockResolvedValue(snapshot([second], secondSession))
    api.createSession.mockResolvedValue(thirdSession)
    api.deleteSession.mockResolvedValue({
      sessions: [session, secondSession],
      activeSession: snapshot([restored], secondSession),
    })

    const element = await mount()
    expect(runtimeReset).toHaveBeenLastCalledWith(toThreadMessages([first]))

    let drawer = await openDrawer(element)
    await act(async () => {
      const button = [...drawer.querySelectorAll<HTMLButtonElement>('.session-button')].find(
        (item) => item.textContent?.includes('Session B'),
      )!
      button.click()
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(runtimeReset).toHaveBeenLastCalledWith(toThreadMessages([second]))

    drawer = await openDrawer(element)
    await act(async () => {
      drawer.querySelector<HTMLButtonElement>('.new-chat-button')!.click()
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(runtimeReset).toHaveBeenLastCalledWith([])

    drawer = await openDrawer(element)
    const activeRow = drawer.querySelector<HTMLLIElement>('.session-row--active')!
    await act(async () => {
      activeRow.querySelector<HTMLButtonElement>('.session-actions-trigger')!.click()
    })
    await act(async () => {
      activeRow.querySelector<HTMLButtonElement>('[aria-label="Delete session"]')!.click()
    })
    await act(async () => {
      activeRow.querySelector<HTMLButtonElement>('.session-delete-confirm-button')!.click()
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(runtimeReset).toHaveBeenLastCalledWith(toThreadMessages([restored]))

    runtimeReset.mockClear()
    drawer = await openDrawer(element)
    const inactiveRow = [...drawer.querySelectorAll<HTMLLIElement>('.session-row')].find(
      (row) => row.textContent?.includes('Session A'),
    )!
    await act(async () => {
      inactiveRow.querySelector<HTMLButtonElement>('.session-actions-trigger')!.click()
    })
    await act(async () => {
      inactiveRow.querySelector<HTMLButtonElement>('[aria-label="Delete session"]')!.click()
    })
    await act(async () => {
      inactiveRow.querySelector<HTMLButtonElement>('.session-delete-confirm-button')!.click()
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(runtimeReset).not.toHaveBeenCalled()
  })

  it('moves focus to the Settings heading after drawer navigation', async () => {
    const element = await mount()
    const drawer = await openDrawer(element)

    await act(async () => drawer.querySelector<HTMLButtonElement>('.settings-action')!.click())

    const heading = element.querySelector<HTMLHeadingElement>('#settings-page-heading')!
    expect(heading).not.toBeNull()
    expect(document.activeElement).toBe(heading)
    expect(element.querySelector<HTMLElement>('.workspace')?.hasAttribute('inert')).toBe(false)
    expect(element.querySelector('.session-row--active')).toBeNull()
  })
})

describe('files view', () => {
  async function openFiles(element: HTMLElement): Promise<void> {
    await act(async () => {
      element.querySelector<HTMLButtonElement>('.files-action')!.click()
      await Promise.resolve()
      await Promise.resolve()
    })
  }

  it('opens Files without a Back button, clears session selection, and returns to chat via a session', async () => {
    const element = await mount()
    type(element, 'unsent draft')
    await openFiles(element)

    const heading = element.querySelector<HTMLHeadingElement>('#files-page-heading')!
    expect(heading).not.toBeNull()
    expect(document.activeElement).toBe(heading)
    const action = element.querySelector<HTMLButtonElement>('.files-action')!
    expect(action.getAttribute('aria-current')).toBe('page')
    expect(
      [...element.querySelectorAll<HTMLButtonElement>('button')].some(
        (button) => button.textContent === 'Back',
      ),
    ).toBe(false)
    expect(element.querySelector('.session-row--active')).toBeNull()
    expect(element.querySelector('.session-button--active')).toBeNull()
    expect(element.querySelector('.session-button[aria-current="true"]')).toBeNull()
    expect(api.filesList).toHaveBeenCalledWith(undefined)
    expect(element.textContent).toContain('report.txt')
    expect(element.textContent).toContain('notes')

    await selectSession(element, 'Session A')

    expect(element.querySelector('#files-page-heading')).toBeNull()
    expect(action.getAttribute('aria-current')).toBeNull()
    expect(element.querySelector('.session-row--active')?.textContent).toContain('Session A')
    expect(textarea(element).value).toBe('unsent draft')
    expect(document.activeElement).toBe(textarea(element))
  })

  it('switches roots using the listing roots metadata', async () => {
    const servedListing = {
      path: '/srv/hermes-files',
      parent: null,
      canChangePath: false,
      roots: [
        { label: 'Home', path: '/home/user' },
        { label: 'Served files', path: '/srv/hermes-files' },
      ],
      entries: [
        {
          name: 'shared.pdf',
          path: '/srv/hermes-files/shared.pdf',
          isDirectory: false,
          size: 10,
          mtime: null,
          mimeType: 'application/pdf',
        },
      ],
    }
    api.filesList.mockResolvedValueOnce(await api.filesList.getMockImplementation()!.call(undefined))
    api.filesList.mockResolvedValueOnce(servedListing)
    const element = await mount()
    await openFiles(element)

    const rootButton = [...element.querySelectorAll<HTMLButtonElement>('.files-root-button')].find(
      (button) => button.textContent === 'Served files',
    )!
    expect(rootButton).not.toBeUndefined()
    await act(async () => {
      rootButton.click()
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(api.filesList).toHaveBeenLastCalledWith('/srv/hermes-files')
    expect(element.querySelector<HTMLInputElement>('.files-path-input')).toBeNull()
    expect(element.textContent).toContain('shared.pdf')
  })

  it('leaves Files on session select, new chat, and Settings', async () => {
    const element = await mount()
    await openFiles(element)
    await selectSession(element, 'Session B')
    expect(api.activateSession).toHaveBeenCalledWith('session-b')
    expect(element.querySelector('#files-page-heading')).toBeNull()
    expect(element.querySelector('.session-row--active')?.textContent).toContain('Session B')

    await openFiles(element)
    expect(element.querySelector('.session-row--active')).toBeNull()
    await act(async () => {
      element.querySelector<HTMLButtonElement>('.new-chat-button')!.click()
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(api.createSession).toHaveBeenCalled()
    expect(element.querySelector('#files-page-heading')).toBeNull()

    await openFiles(element)
    await act(async () => {
      element.querySelector<HTMLButtonElement>('.settings-action')!.click()
      await Promise.resolve()
    })
    expect(element.querySelector('#settings-page-heading')).not.toBeNull()
    expect(element.querySelector('#files-page-heading')).toBeNull()
    expect(element.querySelector('.session-row--active')).toBeNull()
    await act(async () => {
      const back = [...element.querySelectorAll<HTMLButtonElement>('button')].find(
        (button) => button.textContent === 'Back',
      )!
      back.click()
      await Promise.resolve()
    })
    expect(element.querySelector('#settings-page-heading')).toBeNull()
    expect(element.querySelector('#files-page-heading')).toBeNull()
    expect(element.querySelector('.session-row--active')).not.toBeNull()
    expect(element.querySelector('textarea')).not.toBeNull()
  })

  it('closes the compact drawer and focuses the heading when opening Files', async () => {
    const element = await mount()
    await act(async () => resize(720))
    await act(async () => {
      element.querySelector<HTMLButtonElement>('.sidebar-toggle')!.click()
      await Promise.resolve()
    })
    expect(element.querySelector<HTMLElement>('.workspace')?.hasAttribute('inert')).toBe(true)

    await openFiles(element)

    expect(element.querySelector<HTMLElement>('.workspace')?.hasAttribute('inert')).toBe(false)
    expect(element.querySelector('#app-sidebar')?.classList.contains('sidebar--rail')).toBe(true)
    const heading = element.querySelector<HTMLHeadingElement>('#files-page-heading')!
    expect(document.activeElement).toBe(heading)
  })

  it('shows the unsupported-server error without crashing chat', async () => {
    api.filesList.mockRejectedValueOnce(new Error('File management is not supported by this server.'))
    const element = await mount()
    await openFiles(element)

    const alert = element.querySelector<HTMLElement>('[role="alert"]')
    expect(alert?.textContent).toContain('File management is not supported by this server.')
    await selectSession(element, 'Session A')
    expect(element.querySelector('#files-page-heading')).toBeNull()
    expect(element.querySelector('.session-row--active')?.textContent).toContain('Session A')
    expect(element.querySelector('textarea')).not.toBeNull()
  })

  it('uploads a selected file through sequential chunk commands and reloads', async () => {
    const element = await mount()
    await openFiles(element)
    const input = element.querySelector<HTMLInputElement>('.files-file-input')!
    const file = new File([new Uint8Array([1, 2, 3])], 'new.txt')
    Object.defineProperty(input, 'files', { value: [file], configurable: true })
    await act(async () => {
      input.dispatchEvent(new Event('change', { bubbles: true }))
      for (let index = 0; index < 20 && api.filesUploadFinish.mock.calls.length === 0; index += 1) {
        await new Promise((resolve) => setTimeout(resolve, 0))
      }
    })

    expect(api.filesUploadBegin).toHaveBeenCalledWith('/home/user/new.txt', 3)
    expect(api.filesUploadChunk).toHaveBeenCalledWith(
      '11111111-1111-4111-8111-111111111111',
      'AQID',
    )
    expect(api.filesUploadFinish).toHaveBeenCalledWith('11111111-1111-4111-8111-111111111111')
    expect(api.filesList.mock.calls.length).toBeGreaterThanOrEqual(2)
    expect(element.textContent).toContain('Uploaded new.txt.')
  })

  it('downloads a file and shows the saved local path without bytes', async () => {
    api.filesDownload.mockResolvedValue('/home/user/Downloads/report.txt')
    const element = await mount()
    await openFiles(element)
    await act(async () => {
      element.querySelector<HTMLButtonElement>('button[aria-label="Download report.txt"]')!.click()
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(api.filesDownload).toHaveBeenCalledWith('/home/user/report.txt')
    expect(element.textContent).toContain('Saved report.txt to /home/user/Downloads/report.txt')
  })
})
