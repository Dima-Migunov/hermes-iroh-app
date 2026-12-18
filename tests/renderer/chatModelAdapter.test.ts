import {
  fromThreadMessageLike,
  type ChatModelRunOptions,
  type ChatModelRunResult,
  type ThreadMessageLike,
} from '@assistant-ui/react'
import type { IpcApi } from '@shared/ipc'
import type { PromptEvent } from 'hermes-app-common'
import { describe, expect, it, vi } from 'vitest'
import { createChatModelAdapter } from '@renderer/chatModelAdapter'
import { fromThreadMessages } from 'hermes-app-common'

type PromptBridge = Pick<IpcApi, 'sendPrompt' | 'cancelPrompt' | 'onPromptEvent'>

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function fakeBridge() {
  let handler: ((event: PromptEvent) => void) | null = null
  const unsubscribe = vi.fn()
  const sendPrompt = vi.fn<PromptBridge['sendPrompt']>()
  const cancelPrompt = vi.fn<PromptBridge['cancelPrompt']>()
  const onPromptEvent = vi.fn<PromptBridge['onPromptEvent']>((next) => {
    handler = next
    return unsubscribe
  })
  const api: PromptBridge = { sendPrompt, cancelPrompt, onPromptEvent }

  return {
    api,
    sendPrompt,
    cancelPrompt,
    unsubscribe,
    emit(event: PromptEvent): void {
      if (!handler) throw new Error('The prompt listener was not registered.')
      handler(event)
    },
  }
}

function runOptions(
  content: ThreadMessageLike['content'] = 'hello',
  abortSignal = new AbortController().signal,
): ChatModelRunOptions {
  const user = fromThreadMessageLike(
    { role: 'user', id: 'user-1', content },
    'user-1',
    { type: 'complete', reason: 'unknown' },
  )
  return {
    messages: [user],
    runConfig: {},
    abortSignal,
    context: {} as ChatModelRunOptions['context'],
    unstable_getMessage: () => user,
  }
}

async function collect(
  stream: AsyncGenerator<ChatModelRunResult, void>,
): Promise<ChatModelRunResult[]> {
  const updates: ChatModelRunResult[] = []
  for await (const update of stream) updates.push(update)
  return updates
}

describe('createChatModelAdapter', () => {
  it('finishes a run when animation frames never fire', async () => {
    vi.useFakeTimers()
    try {
      const raf = vi.fn(() => 1)
      vi.stubGlobal('requestAnimationFrame', raf)
      const bridge = fakeBridge()
      bridge.sendPrompt.mockResolvedValue({ requestId: 'request-1' })
      const adapter = createChatModelAdapter(bridge.api, 'session-a')

      const updates = collect(adapter.run(runOptions()))
      bridge.emit({ requestId: 'request-1', type: 'start', sessionId: 'session-a' })
      bridge.emit({ requestId: 'request-1', type: 'delta', content: 'still here' })
      bridge.emit({ requestId: 'request-1', type: 'done', sessionId: 'session-a' })

      // The frame callback never runs; the fallback timer must release the stream.
      await vi.advanceTimersByTimeAsync(500)

      expect(raf).toHaveBeenCalled()
      expect((await updates).at(-1)).toEqual({
        content: [{ type: 'text', text: 'still here' }],
        status: { type: 'complete', reason: 'stop' },
      })
    } finally {
      vi.useRealTimers()
      vi.unstubAllGlobals()
    }
  })

  it('subscribes before send and yields cumulative text through done', async () => {
    const bridge = fakeBridge()
    const submission = deferred<{ requestId: string }>()
    bridge.sendPrompt.mockReturnValue(submission.promise)
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const stream = adapter.run(runOptions())
    const first = stream.next()

    bridge.emit({ requestId: 'request-1', type: 'start', sessionId: 'session-a' })
    bridge.emit({ requestId: 'request-1', type: 'delta', content: 'hel' })
    bridge.emit({ requestId: 'request-1', type: 'delta', content: 'lo' })
    bridge.emit({ requestId: 'request-1', type: 'done', sessionId: 'session-a' })
    submission.resolve({ requestId: 'request-1' })

    const firstResult = await first
    expect(firstResult.done).toBe(false)
    const updates = [firstResult.value as ChatModelRunResult]
    for await (const update of stream) updates.push(update)

    expect(bridge.sendPrompt).toHaveBeenCalledWith({ sessionId: 'session-a', text: 'hello' })
    // Two deltas queued before the first paint collapse into one update.
    expect(updates).toEqual([
      { content: [], status: { type: 'running' } },
      { content: [{ type: 'text', text: 'hello' }], status: { type: 'running' } },
      {
        content: [{ type: 'text', text: 'hello' }],
        status: { type: 'complete', reason: 'stop' },
      },
    ])
    expect(bridge.unsubscribe).toHaveBeenCalledOnce()
  })

  it('streams served file refs into the message metadata without tickets', async () => {
    const bridge = fakeBridge()
    bridge.sendPrompt.mockResolvedValue({ requestId: 'request-1' })
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const updatesPromise = collect(adapter.run(runOptions()))

    bridge.emit({
      requestId: 'request-1',
      type: 'file_ref',
      sessionId: 'session-a',
      id: 'file-1',
      toolCallId: 'call-1',
      name: 'backup.tar',
      mime: 'application/x-tar',
      size: 4096,
    })
    bridge.emit({ requestId: 'request-1', type: 'delta', content: 'sent' })
    bridge.emit({ requestId: 'request-1', type: 'done', sessionId: 'session-a' })

    const updates = await updatesPromise
    const fileUpdate = updates.find(
      (update) => update.metadata?.custom?.hermesFiles !== undefined,
    )
    expect(fileUpdate?.metadata?.custom).toEqual({
      hermesFiles: [
        {
          id: 'file-1',
          toolCallId: 'call-1',
          name: 'backup.tar',
          mime: 'application/x-tar',
          size: 4096,
        },
      ],
    })
    // Later text and the terminal frame must keep the card, not clear it.
    expect(updates[updates.length - 1].metadata?.custom).toEqual({
      hermesFiles: [
        {
          id: 'file-1',
          toolCallId: 'call-1',
          name: 'backup.tar',
          mime: 'application/x-tar',
          size: 4096,
        },
      ],
    })
    expect(JSON.stringify(updates)).not.toContain('ticket')
  })

  it('forwards a live file offer preview and keeps it on later updates', async () => {
    const bridge = fakeBridge()
    bridge.sendPrompt.mockResolvedValue({ requestId: 'request-1' })
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const updatesPromise = collect(adapter.run(runOptions()))
    const preview = '/9j/AA=='

    bridge.emit({
      requestId: 'request-1',
      type: 'file_ref',
      sessionId: 'session-a',
      id: 'file-1',
      toolCallId: 'call-1',
      name: 'photo.png',
      mime: 'image/png',
      size: 2048,
      preview,
    })
    bridge.emit({ requestId: 'request-1', type: 'delta', content: 'sent' })
    bridge.emit({ requestId: 'request-1', type: 'done', sessionId: 'session-a' })

    const updates = await updatesPromise
    const expected = {
      hermesFiles: [
        {
          id: 'file-1',
          toolCallId: 'call-1',
          name: 'photo.png',
          mime: 'image/png',
          size: 2048,
          preview,
        },
      ],
    }
    const fileUpdate = updates.find(
      (update) => update.metadata?.custom?.hermesFiles !== undefined,
    )
    expect(fileUpdate?.metadata?.custom).toEqual(expected)
    expect(updates[updates.length - 1].metadata?.custom).toEqual(expected)
    expect(JSON.stringify(updates)).not.toContain('ticket')
  })

  it('preserves response metadata on the completed turn', async () => {
    const bridge = fakeBridge()
    bridge.sendPrompt.mockResolvedValue({ requestId: 'request-1' })
    const metadata = {
      schema: 1,
      generated_at: '2026-11-28T12:00:00Z',
      latency_ms: 42,
      model: 'hermes',
      usage: { input_tokens: 10, output_tokens: 5, total_tokens: 15 },
    }
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const updatesPromise = collect(adapter.run(runOptions()))

    bridge.emit({ requestId: 'request-1', type: 'delta', content: 'answer' })
    bridge.emit({
      requestId: 'request-1',
      type: 'done',
      sessionId: 'session-a',
      metadata,
    })

    expect((await updatesPromise).at(-1)).toEqual({
      content: [{ type: 'text', text: 'answer' }],
      status: { type: 'complete', reason: 'stop' },
      metadata: { custom: metadata },
    })
  })

  it('inserts tool parts after their text line and preserves tool arrival order', async () => {
    const bridge = fakeBridge()
    bridge.sendPrompt.mockResolvedValue({ requestId: 'request-1' })
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const updatesPromise = collect(adapter.run(runOptions()))

    bridge.emit({ requestId: 'request-1', type: 'delta', content: 'before\n' })
    bridge.emit({
      requestId: 'request-1',
      type: 'tool',
      sessionId: 'session-a',
      id: 'call-1',
      name: 'search',
      arguments: { query: 'docs' },
      truncated: false,
      lineIndex: 0,
    })
    bridge.emit({
      requestId: 'request-1',
      type: 'tool',
      sessionId: 'session-a',
      id: 'call-2',
      name: 'fetch',
      arguments: { url: 'https://example.com' },
      truncated: true,
      lineIndex: 0,
    })
    bridge.emit({ requestId: 'request-1', type: 'delta', content: 'after\n' })
    bridge.emit({ requestId: 'request-1', type: 'done', sessionId: 'session-a' })

    const updates = await updatesPromise
    expect(updates.at(-1)).toEqual({
      content: [
        {
          type: 'tool-call',
          toolCallId: 'call-1',
          toolName: 'search',
          args: { query: 'docs' },
          argsText: '{"query":"docs"}',
          providerMetadata: { hermes: { lineIndex: 0, truncated: false, text: 'before' } },
        },
        { type: 'text', text: '\n' },
        {
          type: 'tool-call',
          toolCallId: 'call-2',
          toolName: 'fetch',
          args: { url: 'https://example.com' },
          argsText: '{"url":"https://example.com"}',
          providerMetadata: { hermes: { lineIndex: 0, truncated: true } },
        },
        { type: 'text', text: 'after\n' },
      ],
      status: { type: 'complete', reason: 'stop' },
    })
  })

  it('keeps a server-missing tool id missing after a live snapshot conversion', async () => {
    const bridge = fakeBridge()
    bridge.sendPrompt.mockResolvedValue({ requestId: 'request-1' })
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const updatesPromise = collect(adapter.run(runOptions()))

    bridge.emit({
      requestId: 'request-1',
      type: 'tool',
      sessionId: 'session-a',
      name: 'present',
      arguments: { _type: 'Button', label: 'Yes' },
      truncated: false,
      lineIndex: 0,
    })
    bridge.emit({ requestId: 'request-1', type: 'done', sessionId: 'session-a' })

    const update = (await updatesPromise).at(-1)!
    expect(update.content?.[0]).toMatchObject({
      providerMetadata: { hermes: { idMissing: true } },
    })
    const restored = fromThreadMessages([
      {
        id: 'assistant-1',
        role: 'assistant',
        content: update.content ?? [],
        status: update.status,
        createdAt: new Date('2026-01-01T00:00:00.000Z'),
      },
    ])
    expect(restored[0]?.toolCalls?.[0]?.id).toBeUndefined()
  })

  it('finishes a cancelled turn without an error', async () => {
    const bridge = fakeBridge()
    bridge.sendPrompt.mockResolvedValue({ requestId: 'request-1' })
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const updatesPromise = collect(adapter.run(runOptions()))

    bridge.emit({ requestId: 'request-1', type: 'delta', content: 'partial' })
    bridge.emit({ requestId: 'request-1', type: 'cancelled', sessionId: 'session-a' })

    const updates = await updatesPromise
    expect(updates.at(-1)).toEqual({
      content: [{ type: 'text', text: 'partial' }],
      status: { type: 'incomplete', reason: 'cancelled' },
    })
    expect(bridge.cancelPrompt).not.toHaveBeenCalled()
    expect(bridge.unsubscribe).toHaveBeenCalledOnce()
  })

  it('throws backend errors with their code and unsubscribes', async () => {
    const bridge = fakeBridge()
    bridge.sendPrompt.mockResolvedValue({ requestId: 'request-1' })
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const updatesPromise = collect(adapter.run(runOptions()))

    bridge.emit({
      requestId: 'request-1',
      type: 'error',
      sessionId: 'session-a',
      code: 'network',
      message: 'connection closed',
    })

    await expect(updatesPromise).rejects.toMatchObject({
      message: 'connection closed',
      code: 'network',
    })
    expect(bridge.unsubscribe).toHaveBeenCalledOnce()
  })

  it('cancels the backend prompt when the run is aborted', async () => {
    const bridge = fakeBridge()
    bridge.cancelPrompt.mockResolvedValue(true)
    bridge.sendPrompt.mockResolvedValue({ requestId: 'request-1' })
    const controller = new AbortController()
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const stream = adapter.run(runOptions('hello', controller.signal))
    const first = stream.next()

    bridge.emit({ requestId: 'request-1', type: 'delta', content: 'partial' })
    expect((await first).value).toEqual({
      content: [{ type: 'text', text: 'partial' }],
      status: { type: 'running' },
    })

    controller.abort()
    expect((await stream.next()).value).toEqual({
      content: [{ type: 'text', text: 'partial' }],
      status: { type: 'incomplete', reason: 'cancelled' },
    })
    expect((await stream.next()).done).toBe(true)
    expect(bridge.cancelPrompt).toHaveBeenCalledOnce()
    expect(bridge.cancelPrompt).toHaveBeenCalledWith({ sessionId: 'session-a' })
    expect(bridge.unsubscribe).toHaveBeenCalledOnce()
  })

  it('does not submit a pre-aborted run', async () => {
    const bridge = fakeBridge()
    bridge.cancelPrompt.mockResolvedValue(true)
    const controller = new AbortController()
    controller.abort()
    const adapter = createChatModelAdapter(bridge.api, 'session-a')

    const updates = await collect(adapter.run(runOptions('hello', controller.signal)))

    expect(updates).toEqual([
      { content: [], status: { type: 'incomplete', reason: 'cancelled' } },
    ])
    expect(bridge.sendPrompt).not.toHaveBeenCalled()
    expect(bridge.cancelPrompt).not.toHaveBeenCalled()
    expect(bridge.unsubscribe).toHaveBeenCalledOnce()
  })

  it('waits for submission before cancelling an aborted run', async () => {
    const bridge = fakeBridge()
    const submission = deferred<{ requestId: string }>()
    bridge.sendPrompt.mockReturnValue(submission.promise)
    bridge.cancelPrompt.mockResolvedValue(true)
    const controller = new AbortController()
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const stream = adapter.run(runOptions('hello', controller.signal))
    const first = stream.next()

    controller.abort()
    expect(bridge.cancelPrompt).not.toHaveBeenCalled()
    submission.resolve({ requestId: 'request-1' })

    expect((await first).value).toEqual({
      content: [],
      status: { type: 'incomplete', reason: 'cancelled' },
    })
    expect((await stream.next()).done).toBe(true)
    expect(bridge.cancelPrompt).toHaveBeenCalledOnce()
    expect(bridge.cancelPrompt).toHaveBeenCalledWith({ sessionId: 'session-a' })
    expect(bridge.unsubscribe).toHaveBeenCalledOnce()
  })

  it('extracts data-backed image and file parts into the prompt payload', async () => {
    const bridge = fakeBridge()
    bridge.sendPrompt.mockResolvedValue({ requestId: 'request-1' })
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const settled = collect(
      adapter.run(
        runOptions([
          { type: 'text', text: 'look' },
          {
            type: 'image',
            image: 'data:image/png;base64,aGVsbG8=',
            filename: 'shot.png',
          },
          {
            type: 'file',
            id: 'file-1',
            data: 'aGVsbG8=',
            mimeType: 'application/pdf',
            filename: 'notes.pdf',
          },
          { type: 'image', image: 'https://example.com/remote.png' },
          {
            type: 'file',
            data: 'aGVsbG8=',
            mimeType: 'application/pdf',
            filename: 'remote.pdf',
            sourceType: 'url',
          },
        ]),
      ),
    ).then(
      (updates) => ({ updates }),
      (error) => ({ error }),
    )

    bridge.emit({ requestId: 'request-1', type: 'done', sessionId: 'session-a' })
    expect(await settled).not.toHaveProperty('error')
    expect(bridge.sendPrompt).toHaveBeenCalledWith({
      sessionId: 'session-a',
      text: 'look',
      attachments: [
        {
          id: 'attachment-user-1-1',
          kind: 'image',
          name: 'shot.png',
          mime: 'image/png',
          size: 5,
          data: 'aGVsbG8=',
        },
        {
          id: 'file-1',
          kind: 'file',
          name: 'notes.pdf',
          mime: 'application/pdf',
          size: 5,
          data: 'aGVsbG8=',
        },
      ],
    })
  })

  it('allows an attachment-only prompt with empty text', async () => {
    const bridge = fakeBridge()
    bridge.sendPrompt.mockResolvedValue({ requestId: 'request-1' })
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const settled = collect(
      adapter.run(
        runOptions([
          {
            type: 'file',
            id: 'file-1',
            data: 'aGVsbG8=',
            mimeType: 'application/pdf',
            filename: 'notes.pdf',
          },
        ]),
      ),
    ).then(
      (updates) => ({ updates }),
      (error) => ({ error }),
    )

    bridge.emit({ requestId: 'request-1', type: 'done', sessionId: 'session-a' })
    expect(await settled).not.toHaveProperty('error')
    expect(bridge.sendPrompt).toHaveBeenCalledWith({
      sessionId: 'session-a',
      text: '',
      attachments: [
        {
          id: 'file-1',
          kind: 'file',
          name: 'notes.pdf',
          mime: 'application/pdf',
          size: 5,
          data: 'aGVsbG8=',
        },
      ],
    })
  })

  it('still rejects blank text without attachments before sending', async () => {
    const bridge = fakeBridge()
    const adapter = createChatModelAdapter(bridge.api, 'session-a')

    await expect(collect(adapter.run(runOptions('   ')))).rejects.toThrow()
    expect(bridge.sendPrompt).not.toHaveBeenCalled()
  })

  it('retries a transient busy submission after 200 ms', async () => {
    vi.useFakeTimers()
    try {
      const bridge = fakeBridge()
      bridge.sendPrompt
        .mockRejectedValueOnce(Object.assign(new Error('busy'), { code: 'busy' }))
        .mockResolvedValueOnce({ requestId: 'request-1' })
      const adapter = createChatModelAdapter(bridge.api, 'session-a')
      const settled = collect(adapter.run(runOptions())).then(
        (updates) => ({ updates }),
        (error) => ({ error }),
      )

      await vi.advanceTimersByTimeAsync(0)
      expect(bridge.sendPrompt).toHaveBeenCalledOnce()
      await vi.advanceTimersByTimeAsync(199)
      expect(bridge.sendPrompt).toHaveBeenCalledOnce()
      await vi.advanceTimersByTimeAsync(1)
      expect(bridge.sendPrompt).toHaveBeenCalledTimes(2)

      bridge.emit({ requestId: 'request-1', type: 'done', sessionId: 'session-a' })
      expect(await settled).not.toHaveProperty('error')
      expect(bridge.sendPrompt).toHaveBeenCalledTimes(2)
    } finally {
      vi.useRealTimers()
    }
  })

  it('retries an immediate follow-up prompt after stopping a response', async () => {
    vi.useFakeTimers()
    try {
      const bridge = fakeBridge()
      bridge.cancelPrompt.mockResolvedValue(true)
      bridge.sendPrompt
        .mockResolvedValueOnce({ requestId: 'request-1' })
        .mockRejectedValueOnce(Object.assign(new Error('busy'), { code: 'busy' }))
        .mockRejectedValueOnce(Object.assign(new Error('busy'), { code: 'busy' }))
        .mockResolvedValueOnce({ requestId: 'request-2' })
      const firstController = new AbortController()
      const firstAdapter = createChatModelAdapter(bridge.api, 'session-a')
      const firstStream = firstAdapter.run(
        runOptions('first', firstController.signal),
      )
      const firstUpdate = firstStream.next()
      await vi.advanceTimersByTimeAsync(0)
      bridge.emit({ requestId: 'request-1', type: 'start', sessionId: 'session-a' })
      expect((await firstUpdate).value).toEqual({
        content: [],
        status: { type: 'running' },
      })

      firstController.abort()
      expect((await firstStream.next()).value).toEqual({
        content: [],
        status: { type: 'incomplete', reason: 'cancelled' },
      })
      expect((await firstStream.next()).done).toBe(true)
      expect(bridge.cancelPrompt).toHaveBeenCalledWith({ sessionId: 'session-a' })

      const followUpAdapter = createChatModelAdapter(bridge.api, 'session-a')
      const settled = collect(followUpAdapter.run(runOptions('follow-up'))).then(
        (updates) => ({ updates }),
        (error) => ({ error }),
      )

      await vi.advanceTimersByTimeAsync(0)
      expect(bridge.sendPrompt).toHaveBeenCalledTimes(2)
      await vi.advanceTimersByTimeAsync(200)
      expect(bridge.sendPrompt).toHaveBeenCalledTimes(3)
      await vi.advanceTimersByTimeAsync(200)
      expect(bridge.sendPrompt).toHaveBeenCalledTimes(4)

      bridge.emit({ requestId: 'request-2', type: 'done', sessionId: 'session-a' })
      const result = await settled
      expect(result).not.toHaveProperty('error')
      if (!('updates' in result)) throw result.error
      expect(result.updates.at(-1)).toEqual({
        content: [],
        status: { type: 'complete', reason: 'stop' },
      })
    } finally {
      vi.useRealTimers()
    }
  })

  it('fails after the initial busy attempt and thirty retries', async () => {
    vi.useFakeTimers()
    try {
      const bridge = fakeBridge()
      bridge.sendPrompt.mockRejectedValue(
        Object.assign(new Error('busy'), { code: 'busy' }),
      )
      const adapter = createChatModelAdapter(bridge.api, 'session-a')
      const settled = collect(adapter.run(runOptions())).then(
        (updates) => ({ updates }),
        (error) => ({ error }),
      )

      await vi.advanceTimersByTimeAsync(31 * 200)
      const result = await settled
      expect(result).toHaveProperty('error')
      if ('error' in result) expect(result.error).toMatchObject({ code: 'busy' })
      expect(bridge.sendPrompt).toHaveBeenCalledTimes(31)
      expect(bridge.unsubscribe).toHaveBeenCalledOnce()
    } finally {
      vi.useRealTimers()
    }
  })

  it('does not retry non-busy submission errors', async () => {
    const bridge = fakeBridge()
    bridge.sendPrompt.mockRejectedValue(
      Object.assign(new Error('network'), { code: 'network' }),
    )
    const adapter = createChatModelAdapter(bridge.api, 'session-a')

    await expect(collect(adapter.run(runOptions()))).rejects.toMatchObject({
      code: 'network',
    })
    expect(bridge.sendPrompt).toHaveBeenCalledOnce()
    expect(bridge.unsubscribe).toHaveBeenCalledOnce()
  })

  it('stops busy retries when aborted during the delay', async () => {
    vi.useFakeTimers()
    try {
      const bridge = fakeBridge()
      bridge.sendPrompt.mockRejectedValue(
        Object.assign(new Error('busy'), { code: 'busy' }),
      )
      const controller = new AbortController()
      const adapter = createChatModelAdapter(bridge.api, 'session-a')
      const settled = collect(
        adapter.run(runOptions('hello', controller.signal)),
      )

      await vi.advanceTimersByTimeAsync(0)
      expect(bridge.sendPrompt).toHaveBeenCalledOnce()
      controller.abort()

      expect(await settled).toEqual([
        {
          content: [],
          status: { type: 'incomplete', reason: 'cancelled' },
        },
      ])
      expect(bridge.sendPrompt).toHaveBeenCalledOnce()
      expect(bridge.cancelPrompt).not.toHaveBeenCalled()
      expect(bridge.unsubscribe).toHaveBeenCalledOnce()
    } finally {
      vi.useRealTimers()
    }
  })
  it('pauses on tool_wait, keeps the generator open, and resumes the same prompt', async () => {
    const bridge = fakeBridge()
    const submission = deferred<{ requestId: string }>()
    bridge.sendPrompt.mockReturnValue(submission.promise)
    const onToolWait = vi.fn()
    const onToolResult = vi.fn()
    const adapter = createChatModelAdapter(bridge.api, 'session-a', {
      onToolWait,
      onToolResult,
    })
    const updatesPromise = collect(adapter.run(runOptions()))

    bridge.emit({ requestId: 'request-1', type: 'start', sessionId: 'session-a' })
    bridge.emit({
      requestId: 'request-1',
      type: 'tool',
      sessionId: 'session-a',
      id: 'call-1',
      name: 'prompt_user',
      arguments: { question: 'Continue?' },
      truncated: false,
      lineIndex: -1,
      mode: 'prompt_user',
      title: 'Choose',
      display: 'inline',
      uiRequestId: 'ui-1',
    })
    bridge.emit({
      requestId: 'request-1',
      type: 'tool_wait',
      sessionId: 'session-a',
      uiRequestId: 'ui-1',
      toolCallId: 'call-1',
      responseType: 'answer',
    })
    submission.resolve({ requestId: 'request-1' })

    await new Promise((resolve) => setTimeout(resolve, 0))
    adapter.recordToolResult('call-1', { value: 'Yes' })
    bridge.emit({
      requestId: 'request-1',
      type: 'tool_result',
      sessionId: 'session-a',
      uiRequestId: 'ui-1',
      toolCallId: 'call-1',
    })
    bridge.emit({ requestId: 'request-1', type: 'delta', content: 'Done' })
    bridge.emit({ requestId: 'request-1', type: 'done', sessionId: 'session-a' })

    const updates = await updatesPromise
    expect(updates.some((update) => update.status?.type === 'requires-action')).toBe(true)
    expect(updates.some((update) => JSON.stringify(update.content).includes('prompt_user'))).toBe(
      true,
    )
    const final = updates.at(-1)!
    expect(final.status).toEqual({ type: 'complete', reason: 'stop' })
    expect(JSON.stringify(final.content)).toContain('"result":{"value":"Yes"}')
    expect(onToolWait).toHaveBeenCalledOnce()
    expect(onToolResult).toHaveBeenCalledOnce()
    expect(bridge.sendPrompt).toHaveBeenCalledOnce()
    expect(bridge.sendPrompt).toHaveBeenCalledWith({ sessionId: 'session-a', text: 'hello' })
  })

  it('yields the recorded answer immediately while the UI is still waiting', async () => {
    const bridge = fakeBridge()
    const submission = deferred<{ requestId: string }>()
    bridge.sendPrompt.mockReturnValue(submission.promise)
    const adapter = createChatModelAdapter(bridge.api, 'session-a')
    const updates: ChatModelRunResult[] = []
    const run = (async () => {
      for await (const update of adapter.run(runOptions())) updates.push(update)
    })()

    bridge.emit({ requestId: 'request-1', type: 'start', sessionId: 'session-a' })
    bridge.emit({
      requestId: 'request-1',
      type: 'tool',
      sessionId: 'session-a',
      id: 'call-1',
      name: 'prompt_user',
      arguments: { question: 'Continue?', choices: ['Yes', 'No'] },
      truncated: false,
      lineIndex: -1,
      mode: 'prompt_user',
    })
    bridge.emit({
      requestId: 'request-1',
      type: 'tool_wait',
      sessionId: 'session-a',
      uiRequestId: 'ui-1',
      toolCallId: 'call-1',
      responseType: 'answer',
    })
    submission.resolve({ requestId: 'request-1' })
    await new Promise((resolve) => setTimeout(resolve, 0))

    const before = updates.length
    adapter.recordToolResult('call-1', { value: 'Yes' })
    await new Promise((resolve) => setTimeout(resolve, 0))

    expect(updates.length).toBeGreaterThan(before)
    const answered = updates.at(-1)!
    expect(answered.status).toEqual({ type: 'running' })
    expect(JSON.stringify(answered.content)).toContain('"result":{"value":"Yes"}')

    bridge.emit({ requestId: 'request-1', type: 'done', sessionId: 'session-a' })
    await run
  })

  it('reports the end of a run once', async () => {
    const bridge = fakeBridge()
    const submission = deferred<{ requestId: string }>()
    bridge.sendPrompt.mockReturnValue(submission.promise)
    const onRunEnd = vi.fn()
    const adapter = createChatModelAdapter(bridge.api, 'session-a', { onRunEnd })
    const updates = collect(adapter.run(runOptions()))

    bridge.emit({ requestId: 'request-1', type: 'start', sessionId: 'session-a' })
    submission.resolve({ requestId: 'request-1' })
    bridge.emit({ requestId: 'request-1', type: 'done', sessionId: 'session-a' })

    await updates
    expect(onRunEnd).toHaveBeenCalledOnce()
    expect(onRunEnd).toHaveBeenCalledWith('request-1')
  })
})
