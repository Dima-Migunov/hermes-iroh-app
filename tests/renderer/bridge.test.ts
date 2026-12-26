import { describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { bridge } from '@renderer/bridge'

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}))

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(),
}))

const DOCUMENTED_MEMBERS = [
  'activateSession',
  'attachmentRead',
  'attachmentSupported',
  'cancelDownload',
  'cancelPrompt',
  'checkForUpdate',
  'clipboardReadImage',
  'connect',
  'copyText',
  'createSession',
  'deleteDownload',
  'deleteSession',
  'disconnect',
  'filesCreateDirectory',
  'filesDelete',
  'filesDownload',
  'filesList',
  'filesUploadBegin',
  'filesUploadCancel',
  'filesUploadChunk',
  'filesUploadFinish',
  'getActiveSession',
  'getConfig',
  'getConnectionStatus',
  'getIdentity',
  'getNotices',
  'getSession',
  'installUpdate',
  'listDownloads',
  'listSessions',
  'modelsCatalog',
  'onConnectionStatus',
  'onDownloadState',
  'onHistoryChanged',
  'onNotice',
  'onPromptEvent',
  'onUpdaterState',
  'openDownload',
  'openReleasePage',
  'pauseDownload',
  'previewDownload',
  'promptHistory',
  'renameSession',
  'respondToPrompt',
  'restartForUpdate',
  'resumeDownload',
  'saveConfig',
  'saveDownloadAs',
  'selectModel',
  'sendPrompt',
  'serverCommands',
  'startDownload',
]

describe('renderer bridge', () => {
  it('exposes exactly the documented frozen members', () => {
    expect(Object.isFrozen(bridge)).toBe(true)
    expect(Object.keys(bridge).sort()).toEqual(DOCUMENTED_MEMBERS)
    expect((bridge as unknown as Record<string, unknown>).invoke).toBeUndefined()
  })

  it('dispatches documented calls on their commands', async () => {
    vi.mocked(invoke).mockResolvedValue({ ok: true })

    await bridge.getIdentity()
    await bridge.getConnectionStatus()
    await bridge.listSessions()

    expect(vi.mocked(invoke).mock.calls.map((call) => call[0])).toEqual([
      'identity_get',
      'connection_status',
      'sessions_list',
    ])
  })

  it('dispatches prompt history as a read-only command', async () => {
    vi.mocked(invoke).mockResolvedValue(['one', 'two'])

    await expect(bridge.promptHistory()).resolves.toEqual(['one', 'two'])
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('prompt_history', undefined)
  })

  it('dispatches session renames with trimmed titles and deletions by id', async () => {
    vi.mocked(invoke).mockResolvedValue({})

    await bridge.renameSession('session-1', '  Renamed session  ')
    await bridge.deleteSession('session-1')

    expect(vi.mocked(invoke)).toHaveBeenNthCalledWith(1, 'sessions_rename', {
      sessionId: 'session-1',
      title: 'Renamed session',
    })
    expect(vi.mocked(invoke)).toHaveBeenNthCalledWith(2, 'sessions_delete', {
      sessionId: 'session-1',
    })
  })

  it('rejects empty rename fields before dispatch', async () => {
    vi.mocked(invoke).mockClear()

    await expect(bridge.renameSession('', 'Title')).rejects.toBeInstanceOf(TypeError)
    await expect(bridge.renameSession('session-1', '   ')).rejects.toBeInstanceOf(TypeError)
    await expect(bridge.deleteSession('')).rejects.toBeInstanceOf(TypeError)
    expect(vi.mocked(invoke)).not.toHaveBeenCalled()
  })

  it('dispatches model catalog reads and selections with validated arguments', async () => {
    vi.mocked(invoke).mockResolvedValue({})

    await bridge.modelsCatalog('session-1')
    await bridge.selectModel('session-1', 'gpt-5.1', 'openai')
    await bridge.selectModel('session-1', 'gpt-5.1', 'openai', 'thinking')

    expect(vi.mocked(invoke)).toHaveBeenNthCalledWith(1, 'models_catalog', {
      sessionId: 'session-1',
    })
    expect(vi.mocked(invoke)).toHaveBeenNthCalledWith(2, 'model_select', {
      sessionId: 'session-1',
      model: 'gpt-5.1',
      provider: 'openai',
      mode: null,
    })
    expect(vi.mocked(invoke)).toHaveBeenNthCalledWith(3, 'model_select', {
      sessionId: 'session-1',
      model: 'gpt-5.1',
      provider: 'openai',
      mode: 'thinking',
    })
  })

  it('rejects an empty model mode before dispatch', async () => {
    vi.mocked(invoke).mockClear()

    await expect(
      bridge.selectModel('session-1', 'gpt-5.1', 'openai', ''),
    ).rejects.toBeInstanceOf(TypeError)
    expect(vi.mocked(invoke)).not.toHaveBeenCalled()
  })

  it('rejects empty model catalog and selection arguments before dispatch', async () => {
    vi.mocked(invoke).mockClear()

    await expect(bridge.modelsCatalog('')).rejects.toBeInstanceOf(TypeError)
    await expect(bridge.selectModel('', 'gpt-5.1', 'openai')).rejects.toBeInstanceOf(TypeError)
    await expect(bridge.selectModel('session-1', '', 'openai')).rejects.toBeInstanceOf(TypeError)
    await expect(bridge.selectModel('session-1', 'gpt-5.1', '')).rejects.toBeInstanceOf(TypeError)
    expect(vi.mocked(invoke)).not.toHaveBeenCalled()
  })

  it('dispatches prompt cancellation with no arguments', async () => {
    vi.mocked(invoke).mockResolvedValue(true)

    await expect(bridge.cancelPrompt()).resolves.toBe(true)
    expect(vi.mocked(invoke)).toHaveBeenCalledWith('prompt_cancel', undefined)
  })

  it('dispatches targeted prompt cancellation as the payload argument', async () => {
    vi.mocked(invoke).mockResolvedValue(true)

    await expect(bridge.cancelPrompt({ sessionId: 'session-a' })).resolves.toBe(true)
    expect(vi.mocked(invoke)).toHaveBeenCalledWith('prompt_cancel', {
      payload: { sessionId: 'session-a' },
    })
  })

  it('rejects an empty cancellation target before dispatch', async () => {
    vi.mocked(invoke).mockClear()

    await expect(bridge.cancelPrompt({ sessionId: '' })).rejects.toBeInstanceOf(TypeError)
    expect(vi.mocked(invoke)).not.toHaveBeenCalled()
  })

  it('rejects malformed configuration before dispatch', async () => {
    vi.mocked(invoke).mockClear()

    await expect(
      bridge.saveConfig({ serverTicket: 3 } as unknown as Parameters<typeof bridge.saveConfig>[0]),
    ).rejects.toBeInstanceOf(TypeError)
    await expect(
      bridge.saveConfig({} as unknown as Parameters<typeof bridge.saveConfig>[0]),
    ).rejects.toBeInstanceOf(TypeError)
    expect(vi.mocked(invoke)).not.toHaveBeenCalled()
  })

  it('dispatches a valid configuration as the payload argument', async () => {
    vi.mocked(invoke).mockResolvedValue({ ok: true })
    const config = { serverTicket: 'ticket-value', serverNodeId: null, relayUrl: null }

    await bridge.saveConfig(config)

    expect(vi.mocked(invoke)).toHaveBeenCalledWith('config_save', { payload: config })
  })

  it('converts a structured command error into an Error with a code', async () => {
    vi.mocked(invoke).mockRejectedValue({
      code: 'configuration',
      message: 'A server target is required.',
    })

    const caught = await bridge.connect().catch((error: unknown) => error)
    const error = caught as Error & { code?: string }

    expect(error.message).toBe('A server target is required.')
    expect(error.code).toBe('configuration')
  })

  it('passes through string command errors', async () => {
    vi.mocked(invoke).mockRejectedValue('The server is offline.')

    await expect(bridge.connect()).rejects.toThrow('The server is offline.')
  })

  it('rejects malformed prompt submissions before dispatch', async () => {
    vi.mocked(invoke).mockClear()

    await expect(
      bridge.sendPrompt({ sessionId: 's1' } as unknown as Parameters<typeof bridge.sendPrompt>[0]),
    ).rejects.toBeInstanceOf(TypeError)
    await expect(
      bridge.sendPrompt({ sessionId: 's1', text: 5 } as unknown as Parameters<
        typeof bridge.sendPrompt
      >[0]),
    ).rejects.toBeInstanceOf(TypeError)
    expect(vi.mocked(invoke)).not.toHaveBeenCalled()
  })

  it('preserves valid prompt attachments and omits them for text-only prompts', async () => {
    vi.mocked(invoke).mockReset().mockResolvedValue({})
    const attachment = {
      id: 'a1',
      kind: 'file' as const,
      name: 'notes.pdf',
      mime: 'application/pdf',
      size: 5,
      data: 'aGVsbG8=',
    }

    await bridge.sendPrompt({ sessionId: 's1', text: 'look', attachments: [attachment] })
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('prompt_send', {
      payload: { sessionId: 's1', text: 'look', attachments: [attachment] },
    })

    vi.mocked(invoke).mockClear()
    await bridge.sendPrompt({ sessionId: 's2', text: 'hello' })
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('prompt_send', {
      payload: { sessionId: 's2', text: 'hello' },
    })
  })

  it('rejects invalid prompt attachments before dispatch', async () => {
    vi.mocked(invoke).mockClear()
    const attachment = {
      id: 'a1',
      kind: 'file',
      name: 'notes.pdf',
      mime: 'application/pdf',
      size: 5,
      data: 'aGVsbG8=',
    }
    const invalidAttachments: unknown[] = [
      'not-an-array',
      [{ ...attachment, id: '../escape' }],
      [{ ...attachment, kind: 'video' }],
      [{ ...attachment, name: '../escape' }],
      [{ ...attachment, mime: '' }],
      [{ ...attachment, size: 0 }],
      [{ ...attachment, data: 5 }],
      [attachment, { ...attachment, name: 'duplicate.pdf' }],
      Array.from({ length: 11 }, (_, index) => ({ ...attachment, id: `a${index}` })),
      [
        { ...attachment, id: 'a1', size: 9 * 1024 * 1024 },
        { ...attachment, id: 'a2', size: 9 * 1024 * 1024 },
        { ...attachment, id: 'a3', size: 9 * 1024 * 1024 },
      ],
    ]

    for (const attachments of invalidAttachments) {
      await expect(
        bridge.sendPrompt({
          sessionId: 's1',
          text: 'look',
          attachments,
        } as unknown as Parameters<typeof bridge.sendPrompt>[0]),
      ).rejects.toBeInstanceOf(TypeError)
    }
    expect(vi.mocked(invoke)).not.toHaveBeenCalled()
  })

  it('dispatches attachment capability and read commands', async () => {
    vi.mocked(invoke).mockReset().mockResolvedValueOnce(true)
    await expect(bridge.attachmentSupported()).resolves.toBe(true)
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('attachment_supported', undefined)

    vi.mocked(invoke).mockResolvedValueOnce('aGVsbG8=')
    await expect(bridge.attachmentRead('s1', 'a1')).resolves.toBe('aGVsbG8=')
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('attachment_read', {
      sessionId: 's1',
      attachmentId: 'a1',
    })

    vi.mocked(invoke).mockClear()
    await expect(bridge.attachmentRead('s1', '../escape')).rejects.toBeInstanceOf(TypeError)
    expect(vi.mocked(invoke)).not.toHaveBeenCalled()
  })

  it('dispatches clipboard image reads and preserves nullable results', async () => {
    vi.mocked(invoke).mockReset()
    const image = { mime: 'image/png', data: 'aGVsbG8=' }
    vi.mocked(invoke).mockResolvedValueOnce(image)
    await expect(bridge.clipboardReadImage()).resolves.toEqual(image)
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('clipboard_read_image', undefined)

    vi.mocked(invoke).mockResolvedValueOnce(null)
    await expect(bridge.clipboardReadImage()).resolves.toBeNull()
  })

  it('dispatches updater commands and the updater state channel', async () => {
    vi.mocked(invoke).mockReset()
    const available = {
      phase: 'available',
      currentVersion: '0.14.0',
      version: '0.15.0',
      releaseUrl: 'https://github.com/Dima-Migunov/hermes-iroh-app/releases/latest',
    }
    vi.mocked(invoke).mockResolvedValueOnce(available)
    await expect(bridge.checkForUpdate()).resolves.toEqual(available)
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('updater_check', undefined)

    vi.mocked(invoke).mockResolvedValueOnce(available)
    await expect(bridge.installUpdate()).resolves.toEqual(available)
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('updater_install', undefined)

    vi.mocked(invoke).mockResolvedValueOnce(undefined)
    await expect(bridge.restartForUpdate()).resolves.toBeUndefined()
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('updater_restart', undefined)

    vi.mocked(invoke).mockResolvedValueOnce(undefined)
    await expect(bridge.openReleasePage()).resolves.toBeUndefined()
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('updater_open_release_page', undefined)
  })

  it('rejects invalid session ids and clipboard values before dispatch', async () => {
    vi.mocked(invoke).mockClear()

    await expect(bridge.activateSession('')).rejects.toBeInstanceOf(TypeError)
    await expect(bridge.copyText(null as unknown as string)).rejects.toBeInstanceOf(TypeError)
    expect(vi.mocked(invoke)).not.toHaveBeenCalled()
  })

  it('subscribes to every event channel with a synchronous unsubscribe', async () => {
    const stops = new Map<string, ReturnType<typeof vi.fn>>()
    const handlers = new Map<string, (event: { payload: unknown }) => void>()

    vi.mocked(listen).mockImplementation(async (event: string, handler: any) => {
      const stop = vi.fn()
      stops.set(event, stop)
      handlers.set(event, handler)
      return stop
    })

    const promptHandler = vi.fn()
    const statusHandler = vi.fn()
    const historyHandler = vi.fn()
    const noticeHandler = vi.fn()
    const updaterHandler = vi.fn()

    const unsubscribePrompt = bridge.onPromptEvent(promptHandler)
    const unsubscribeStatus = bridge.onConnectionStatus(statusHandler)
    const unsubscribeHistory = bridge.onHistoryChanged(historyHandler)
    const unsubscribeNotice = bridge.onNotice(noticeHandler)
    const unsubscribeUpdater = bridge.onUpdaterState(updaterHandler)

    await Promise.resolve()

    expect([...handlers.keys()].sort()).toEqual(
      [
        'app:notice',
        'connection:status-changed',
        'history:changed',
        'prompt:event',
        'updater:state',
      ].sort(),
    )

    handlers.get('prompt:event')?.({ payload: { type: 'done', requestId: 'r1', sessionId: 's1' } })
    expect(promptHandler).toHaveBeenCalledWith({
      type: 'done',
      requestId: 'r1',
      sessionId: 's1',
    })

    const toolEvent = {
      type: 'tool',
      requestId: 'r1',
      sessionId: 's1',
      id: 'call-1',
      name: 'search',
      arguments: { query: 'docs' },
      truncated: true,
      lineIndex: 2,
    }
    handlers.get('prompt:event')?.({ payload: toolEvent })
    expect(promptHandler).toHaveBeenLastCalledWith(toolEvent)

    unsubscribePrompt()
    expect(stops.get('prompt:event')).toHaveBeenCalledTimes(1)

    unsubscribeStatus()
    unsubscribeHistory()
    unsubscribeNotice()
    unsubscribeUpdater()
    expect(stops.get('connection:status-changed')).toHaveBeenCalledTimes(1)
    expect(stops.get('history:changed')).toHaveBeenCalledTimes(1)
    expect(stops.get('app:notice')).toHaveBeenCalledTimes(1)
    expect(stops.get('updater:state')).toHaveBeenCalledTimes(1)
  })

  it('unsubscribes even when listen resolves after the caller disposed it', async () => {
    const deferred: { resolve?: (stop: () => void) => void } = {}
    const stop = vi.fn()

    vi.mocked(listen).mockReturnValue(
      new Promise<() => void>((resolve) => {
        deferred.resolve = resolve
      }),
    )

    const unsubscribe = bridge.onPromptEvent(() => undefined)
    unsubscribe()

    deferred.resolve?.(stop)
    await Promise.resolve()
    await Promise.resolve()

    expect(stop).toHaveBeenCalledTimes(1)
  })

  it('rejects a non-function subscription handler', () => {
    expect(() => bridge.onPromptEvent(null as unknown as () => void)).toThrowError(TypeError)
  })

  it('validates and dispatches a UI response', async () => {
    vi.mocked(invoke).mockResolvedValue(true)

    await expect(
      bridge.respondToPrompt({
        requestId: 'ui-1',
        toolCallId: 'call-1',
        responseType: 'answer',
        payload: { value: 'yes' },
      }),
    ).resolves.toBe(true)
    expect(vi.mocked(invoke)).toHaveBeenCalledWith('prompt_respond', {
      payload: {
        requestId: 'ui-1',
        toolCallId: 'call-1',
        responseType: 'answer',
        payload: { value: 'yes' },
      },
    })

    await expect(
      bridge.respondToPrompt({
        requestId: '',
        toolCallId: 'call-1',
        responseType: 'answer',
        payload: {},
      }),
    ).rejects.toThrow(TypeError)
    await expect(
      bridge.respondToPrompt({
        requestId: 'ui-1',
        toolCallId: 'call-1',
        responseType: 'spec_validation',
        payload: 'nope' as unknown as Record<string, unknown>,
      }),
    ).rejects.toThrow(TypeError)
  })

  it('starts a download by file id', async () => {
    vi.mocked(invoke).mockClear()
    vi.mocked(invoke).mockResolvedValue({})

    await bridge.startDownload('file-1')

    expect(invoke).toHaveBeenCalledWith('download_start', {
      payload: { fileId: 'file-1' },
    })
  })

  it('reads a download preview by validated file id', async () => {
    vi.mocked(invoke).mockClear()
    vi.mocked(invoke).mockResolvedValue('AAAA')

    await expect(bridge.previewDownload('file-1')).resolves.toBe('AAAA')

    expect(invoke).toHaveBeenCalledWith('download_preview', {
      payload: { fileId: 'file-1' },
    })
    await expect(bridge.previewDownload('../escape')).rejects.toThrow(TypeError)
  })

  it('deletes a completed download by validated file id', async () => {
    vi.mocked(invoke).mockClear()
    vi.mocked(invoke).mockResolvedValue({})

    await bridge.deleteDownload('file-1')

    expect(invoke).toHaveBeenCalledWith('download_delete', {
      payload: { fileId: 'file-1' },
    })
    await expect(bridge.deleteDownload('../escape')).rejects.toThrow(TypeError)
  })

  it('forwards protocol-3 tool_wait and tool_result events unchanged', async () => {
    const handlers = new Map<string, (event: { payload: unknown }) => void>()
    vi.mocked(listen).mockImplementation(async (event: string, handler: any) => {
      handlers.set(event, handler)
      return () => undefined
    })

    const promptHandler = vi.fn()
    bridge.onPromptEvent(promptHandler)
    await Promise.resolve()

    const events = [
      {
        type: 'tool_wait',
        requestId: 'r1',
        sessionId: 's1',
        uiRequestId: 'ui-1',
        toolCallId: 'call-1',
        responseType: 'answer',
      },
      {
        type: 'tool_result',
        requestId: 'r1',
        sessionId: 's1',
        uiRequestId: 'ui-1',
        toolCallId: 'call-1',
        result: { value: 'yes' },
      },
    ]
    for (const payload of events) {
      handlers.get('prompt:event')?.({ payload })
    }

    expect(promptHandler.mock.calls.map((call) => call[0])).toEqual(events)
  })

  it('lists files through the validated shared listing parser with roots', async () => {
    vi.mocked(invoke).mockReset()
    const wireListing = {
      type: 'files_list',
      path: '/home/user',
      parent: null,
      can_change_path: true,
      roots: [
        { label: 'Home', path: '/home/user' },
        { label: 'Served files', path: '/srv/hermes-files' },
        { label: '', path: '/bad' },
      ],
      entries: [
        {
          name: 'docs',
          path: '/home/user/docs',
          is_directory: true,
          size: null,
          mtime: 1700000000,
          mime_type: null,
        },
        {
          name: 'report.txt',
          path: '/home/user/report.txt',
          is_directory: false,
          broken_link: true,
          size: 5,
          mtime: 1700000000,
          mime_type: 'text/plain',
        },
        { name: 'broken-entry', path: '/bad', is_directory: 'no' },
      ],
      truncated: true,
    }
    vi.mocked(invoke).mockResolvedValueOnce(wireListing)

    const listing = await bridge.filesList()
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('files_list', { path: null })
    expect(listing).toEqual({
      path: '/home/user',
      parent: null,
      canChangePath: true,
      roots: [
        { label: 'Home', path: '/home/user' },
        { label: 'Served files', path: '/srv/hermes-files' },
      ],
      entries: [
        {
          name: 'docs',
          path: '/home/user/docs',
          isDirectory: true,
          size: null,
          mtime: 1700000000,
          mimeType: null,
        },
        {
          name: 'report.txt',
          path: '/home/user/report.txt',
          isDirectory: false,
          brokenLink: true,
          size: 5,
          mtime: 1700000000,
          mimeType: 'text/plain',
        },
      ],
      truncated: true,
    })

    vi.mocked(invoke).mockClear()
    vi.mocked(invoke).mockResolvedValueOnce({
      path: '/srv',
      parent: '/',
      canChangePath: false,
      roots: [{ label: 'Served files', path: '/srv' }],
      entries: [],
    })
    await expect(bridge.filesList('/srv')).resolves.toMatchObject({ path: '/srv', parent: '/' })
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('files_list', { path: '/srv' })
  })

  it('rejects malformed file listings and invalid file arguments before dispatch', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValueOnce({ path: 5, entries: [], roots: [] })
    await expect(bridge.filesList()).rejects.toBeInstanceOf(TypeError)

    vi.mocked(invoke).mockClear()
    for (const invalid of ['', 'bad\0path', 'x'.repeat(4097), 5]) {
      await expect(
        bridge.filesList(invalid as unknown as string | undefined),
      ).rejects.toBeInstanceOf(TypeError)
    }
    await expect(
      bridge.filesCreateDirectory(''),
    ).rejects.toBeInstanceOf(TypeError)
    await expect(bridge.filesDelete('', true)).rejects.toBeInstanceOf(TypeError)
    await expect(bridge.filesDownload('')).rejects.toBeInstanceOf(TypeError)
    await expect(
      bridge.filesDelete('/a', 'yes' as unknown as boolean),
    ).rejects.toBeInstanceOf(TypeError)
    expect(vi.mocked(invoke)).not.toHaveBeenCalled()
  })

  it('validates directory creation, deletion, and download replies', async () => {
    vi.mocked(invoke).mockReset()
    const entry = {
      name: 'notes',
      path: '/home/user/notes',
      isDirectory: true,
      size: null,
      mtime: null,
      mimeType: null,
    }
    vi.mocked(invoke).mockResolvedValueOnce(entry)
    await expect(bridge.filesCreateDirectory('/home/user/notes')).resolves.toEqual(entry)
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('files_create_directory', {
      path: '/home/user/notes',
    })

    vi.mocked(invoke).mockResolvedValueOnce(undefined)
    await expect(bridge.filesDelete('/home/user/notes', true)).resolves.toBeUndefined()
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('files_delete', {
      path: '/home/user/notes',
      recursive: true,
    })

    vi.mocked(invoke).mockResolvedValueOnce('/home/user/Downloads/report.txt')
    await expect(bridge.filesDownload('/home/user/report.txt')).resolves.toBe(
      '/home/user/Downloads/report.txt',
    )
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('files_download', {
      path: '/home/user/report.txt',
    })

    vi.mocked(invoke).mockResolvedValueOnce({ name: 'broken' })
    await expect(bridge.filesCreateDirectory('/x')).rejects.toBeInstanceOf(TypeError)
    vi.mocked(invoke).mockResolvedValueOnce(null)
    await expect(bridge.filesDownload('/x')).rejects.toBeInstanceOf(TypeError)
  })

  it('dispatches bounded upload chunks and validates upload sessions', async () => {
    vi.mocked(invoke).mockReset()
    const uploadId = '11111111-1111-4111-8111-111111111111'
    vi.mocked(invoke).mockResolvedValueOnce(uploadId)
    await expect(bridge.filesUploadBegin('/home/user/new.txt', 5)).resolves.toBe(uploadId)
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('files_upload_begin', {
      path: '/home/user/new.txt',
      size: 5,
    })

    vi.mocked(invoke).mockResolvedValueOnce(undefined)
    await expect(bridge.filesUploadChunk(uploadId, 'aGVsbG8=')).resolves.toBeUndefined()
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('files_upload_chunk', {
      uploadId,
      data: 'aGVsbG8=',
    })

    vi.mocked(invoke).mockResolvedValueOnce({
      name: 'new.txt',
      path: '/home/user/new.txt',
      isDirectory: false,
      size: 5,
      mtime: null,
      mimeType: 'text/plain',
    })
    await expect(bridge.filesUploadFinish(uploadId)).resolves.toMatchObject({ name: 'new.txt' })
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('files_upload_finish', { uploadId })

    vi.mocked(invoke).mockResolvedValueOnce(undefined)
    await expect(bridge.filesUploadCancel(uploadId)).resolves.toBeUndefined()
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('files_upload_cancel', { uploadId })

    vi.mocked(invoke).mockClear()
    for (const size of [0, -1, 1.5, true, '5', 100 * 1024 * 1024 + 1]) {
      await expect(
        bridge.filesUploadBegin('/a', size as unknown as number),
      ).rejects.toBeInstanceOf(TypeError)
    }
    for (const id of ['', 'not-a-uuid', 'f'.repeat(65)]) {
      await expect(bridge.filesUploadChunk(id, 'aGVsbG8=')).rejects.toBeInstanceOf(TypeError)
      await expect(bridge.filesUploadFinish(id)).rejects.toBeInstanceOf(TypeError)
      await expect(bridge.filesUploadCancel(id)).rejects.toBeInstanceOf(TypeError)
    }
    for (const data of [
      '',
      'aGVsbG8',
      'aGVs bG8=',
      'aGVsbG8-',
      'A===',
      'AAAA====',
      'A'.repeat(4 * Math.ceil((1024 * 1024 + 1) / 3)),
    ]) {
      await expect(bridge.filesUploadChunk(uploadId, data)).rejects.toBeInstanceOf(TypeError)
    }
    expect(vi.mocked(invoke)).not.toHaveBeenCalled()
  })
})
