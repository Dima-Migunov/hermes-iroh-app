import { fromThreadMessageLike, type ThreadMessageLike } from '@assistant-ui/react'
import type { StoredAttachment, StoredMessage } from 'hermes-app-common'
import { describe, expect, it } from 'vitest'
import { buildAssistantContent } from '@renderer/threadMessageContent'
import { fromThreadMessages, toThreadMessages } from '@renderer/threadMessages'

function message(overrides: Partial<StoredMessage> = {}): StoredMessage {
  return {
    id: 'assistant-1',
    role: 'assistant',
    content: 'hello',
    createdAt: '2026-01-01T00:00:00.000Z',
    status: 'complete',
    ...overrides,
  }
}

describe('toThreadMessages', () => {
  it('preserves message identity, text, timestamps, and response metadata', () => {
    const metadata = {
      schema: 1,
      generated_at: '2026-01-01T00:00:02.000Z',
      latency_ms: 12,
      model: 'hermes',
    }

    const result = toThreadMessages([
      message({ id: 'user-1', role: 'user', content: 'question' }),
      message({ content: 'answer', metadata }),
    ])

    expect(result).toEqual([
      {
        id: 'user-1',
        role: 'user',
        content: 'question',
        createdAt: new Date('2026-01-01T00:00:00.000Z'),
      },
      {
        id: 'assistant-1',
        role: 'assistant',
        content: [{ type: 'text', text: 'answer' }],
        createdAt: new Date('2026-01-01T00:00:00.000Z'),
        status: { type: 'complete', reason: 'unknown' },
        metadata: { custom: metadata },
      },
    ])
  })

  it('round-trips served file refs through message metadata', () => {
    const files = [
      {
        id: 'file-1',
        toolCallId: 'call-1',
        name: 'backup.tar',
        mime: 'application/x-tar',
        size: 4096,
      },
    ]
    const thread = toThreadMessages([message({ files })])

    expect(thread[0]?.metadata?.custom).toMatchObject({ hermesFiles: files })
    expect(fromThreadMessages(thread)[0]?.files).toEqual(files)
  })

  it('inserts tool parts by line index and preserves tool metadata', () => {
    const result = toThreadMessages([
      message({
        content: 'first\nsecond\nthird',
        toolCalls: [
          {
            id: 'call-third',
            name: 'third',
            arguments: { value: 3 },
            truncated: false,
            lineIndex: 2,
          },
          {
            id: 'call-first',
            name: 'first',
            arguments: { value: 1 },
            truncated: true,
            lineIndex: 0,
          },
        ],
      }),
    ])

    expect(result[0]?.content).toEqual([
      {
        type: 'tool-call',
        toolCallId: 'call-first',
        toolName: 'first',
        args: { value: 1 },
        argsText: '{"value":1}',
        providerMetadata: { hermes: { lineIndex: 0, truncated: true, text: 'first' } },
      },
      { type: 'text', text: '\nsecond\n' },
      {
        type: 'tool-call',
        toolCallId: 'call-third',
        toolName: 'third',
        args: { value: 3 },
        argsText: '{"value":3}',
        providerMetadata: { hermes: { lineIndex: 2, truncated: false, text: 'third' } },
      },
    ])
  })

  it('keeps complete, streaming, interrupted, and failed assistant statuses', () => {
    const result = toThreadMessages([
      message({ id: 'complete', status: 'complete' }),
      message({ id: 'streaming', status: 'streaming' }),
      message({ id: 'interrupted', status: 'interrupted' }),
      message({
        id: 'failed',
        status: 'failed',
        error: { code: 'network', message: 'connection closed' },
      }),
    ])

    expect(result.map((item) => item.status)).toEqual([
      { type: 'complete', reason: 'unknown' },
      { type: 'running' },
      { type: 'incomplete', reason: 'cancelled' },
      {
        type: 'incomplete',
        reason: 'error',
        error: { code: 'network', message: 'connection closed' },
      },
    ])
  })

  it('restores the transcript view from runtime messages', () => {
    const stored: StoredMessage[] = [
      message({ id: 'user-1', role: 'user', content: 'question' }),
      message({
        id: 'assistant-1',
        content: 'before\nafter',
        status: 'interrupted',
        toolCalls: [
          {
            id: 'call-1',
            name: 'search',
            arguments: { query: 'docs' },
            truncated: true,
            lineIndex: 0,
          },
        ],
        metadata: {
          schema: 1,
          generated_at: '2026-01-01T00:00:02.000Z',
          latency_ms: 12,
          model: 'hermes',
        },
      }),
      message({
        id: 'failed',
        status: 'failed',
        error: { code: 'network', message: 'connection closed' },
      }),
    ]

    expect(fromThreadMessages(toThreadMessages(stored))).toEqual(stored)
  })

  const attachments: StoredAttachment[] = [
    { id: 'file-1', kind: 'file', name: 'notes.pdf', mime: 'application/pdf', size: 5 },
    { id: 'image-1', kind: 'image', name: 'shot.png', mime: 'image/png', size: 4 },
  ]

  it('carries user attachment metadata through runtime messages', () => {
    const stored = message({
      id: 'user-1',
      role: 'user',
      content: 'look',
      attachments,
      metadata: {
        schema: 1,
        generated_at: '2026-01-01T00:00:00.000Z',
        latency_ms: 12,
        model: 'hermes',
      },
    })
    const runtime = toThreadMessages([
      stored,
      message({ id: 'user-legacy', role: 'user', content: 'hello' }),
    ])

    expect(runtime[0]?.content).toEqual([
      { type: 'text', text: 'look' },
      {
        type: 'file',
        id: 'file-1',
        filename: 'notes.pdf',
        mimeType: 'application/pdf',
        data: 'file-1',
        sourceType: 'id',
      },
      {
        type: 'file',
        id: 'image-1',
        filename: 'shot.png',
        mimeType: 'image/png',
        data: 'image-1',
        sourceType: 'id',
      },
    ])
    expect(runtime[0]?.metadata).toEqual({
      custom: {
        schema: 1,
        generated_at: '2026-01-01T00:00:00.000Z',
        latency_ms: 12,
        model: 'hermes',
        hermesAttachments: attachments,
      },
    })
    expect(runtime[1]?.metadata).toBeUndefined()
  })

  it('restores attachment metadata across the round trip', () => {
    const stored = message({ id: 'user-1', role: 'user', content: 'look', attachments })

    expect(fromThreadMessages(toThreadMessages([stored]))).toEqual([stored])
  })

  it('keeps attachment ids distinct across messages after a restore', () => {
    const first = message({
      id: 'user-1',
      role: 'user',
      content: 'first',
      attachments: [{ id: 'image-1', kind: 'image', name: 'a.png', mime: 'image/png', size: 4 }],
    })
    const second = message({
      id: 'user-2',
      role: 'user',
      content: 'second',
      attachments: [{ id: 'image-2', kind: 'image', name: 'b.png', mime: 'image/png', size: 4 }],
    })

    const restored = fromThreadMessages(toThreadMessages([first, second]))

    expect(restored[0]?.attachments?.map((attachment) => attachment.id)).toEqual(['image-1'])
    expect(restored[1]?.attachments?.map((attachment) => attachment.id)).toEqual(['image-2'])
  })

  it('collects data-backed image and file parts from runtime user messages', () => {
    const runtime: ThreadMessageLike = {
      id: 'user-runtime',
      role: 'user',
      content: [
        { type: 'text', text: 'look' },
        { type: 'image', image: 'data:image/png;base64,aGVsbG8=', filename: 'shot.png' },
        {
          type: 'file',
          id: 'file-1',
          data: 'aGVsbG8=',
          mimeType: 'application/pdf',
          filename: 'notes.pdf',
        },
        { type: 'image', id: 'remote-image', image: 'https://example.com/remote.png' },
        {
          type: 'file',
          id: 'remote-file',
          data: 'https://example.com/remote.pdf',
          mimeType: 'application/pdf',
          sourceType: 'url',
        },
      ],
    }

    const [stored] = fromThreadMessages([runtime])
    expect(stored?.content).toBe('look')
    expect(stored?.attachments).toEqual([
      { id: 'attachment-user-runtime-1', kind: 'image', name: 'shot.png', mime: 'image/png', size: 5 },
      { id: 'file-1', kind: 'file', name: 'notes.pdf', mime: 'application/pdf', size: 5 },
    ])
  })

  it('ignores malformed metadata and unsupported attachment parts', () => {
    const runtime: ThreadMessageLike = {
      id: 'user-runtime',
      role: 'user',
      content: [
        {
          type: 'file',
          id: 'valid-file',
          data: 'aGVsbG8=',
          mimeType: 'application/pdf',
          filename: 'notes.pdf',
        },
        { type: 'file', data: 'not base64', mimeType: 'application/pdf' },
        { type: 'image', image: 'https://example.com/remote.png' },
      ],
      metadata: {
        custom: {
          hermesAttachments: [
            { id: '../bad', kind: 'file', name: 'bad.pdf', mime: 'application/pdf', size: 5 },
            { id: 'bad-size', kind: 'file', name: 'bad.pdf', mime: 'application/pdf', size: -1 },
          ],
        },
      },
    }

    const [stored] = fromThreadMessages([runtime])
    expect(stored?.attachments).toEqual([
      { id: 'valid-file', kind: 'file', name: 'notes.pdf', mime: 'application/pdf', size: 5 },
    ])
  })

  it('deduplicates metadata and runtime attachments by id', () => {
    const runtime: ThreadMessageLike = {
      id: 'user-runtime',
      role: 'user',
      content: [
        {
          type: 'file',
          id: 'file-1',
          data: 'aGVsbG8=',
          mimeType: 'application/pdf',
          filename: 'runtime.pdf',
        },
        {
          type: 'file',
          id: 'other',
          data: 'aGVsbG8=',
          mimeType: 'text/plain',
          filename: 'other.txt',
        },
      ],
      metadata: { custom: { hermesAttachments: [attachments[0]] } },
    }

    const [stored] = fromThreadMessages([runtime])
    expect(stored?.attachments).toEqual([
      attachments[0],
      { id: 'other', kind: 'file', name: 'other.txt', mime: 'text/plain', size: 5 },
    ])
  })

  it('keeps collected runtime attachments within the shared count limit', () => {
    const content = Array.from({ length: 11 }, (_, index) => ({
      type: 'file' as const,
      id: `file-${index}`,
      data: 'aGVsbG8=',
      mimeType: 'text/plain',
      filename: `file-${index}.txt`,
    }))
    const runtime: ThreadMessageLike = { id: 'user-runtime', role: 'user', content }

    const [stored] = fromThreadMessages([runtime])
    expect(stored?.attachments).toHaveLength(10)
    expect(stored?.attachments?.map((attachment) => attachment.id)).toEqual(
      Array.from({ length: 10 }, (_, index) => `file-${index}`),
    )
  })

  it('keeps a server-missing tool id missing across snapshot conversion', () => {
    const stored = message({
      content: 'Choose an option',
      toolCalls: [
        {
          name: 'present',
          arguments: { _type: 'Button', label: 'Yes' },
          truncated: false,
          lineIndex: 0,
        },
      ],
    })

    const runtime = toThreadMessages([stored])
    expect(runtime[0]?.content).toEqual([
      { type: 'text', text: 'Choose an option' },
      expect.objectContaining({
        type: 'tool-call',
        providerMetadata: { hermes: { lineIndex: 0, truncated: false, idMissing: true } },
      }),
    ])
    expect(fromThreadMessages(runtime)).toEqual([stored])
  })

  it('preserves converted identity for unchanged messages in a long transcript', () => {
    const runtimeMessages = Array.from({ length: 40 }, (_, index) =>
      fromThreadMessageLike(
        {
          id: `message-${index}`,
          role: index % 2 === 0 ? 'user' : 'assistant',
          content: `message ${index}`,
        },
        `message-${index}`,
        { type: 'complete', reason: 'unknown' },
      ),
    )
    const first = fromThreadMessages(runtimeMessages)
    const last = runtimeMessages.at(-1)!
    const second = fromThreadMessages([
      ...runtimeMessages.slice(0, -1),
      { ...last, content: [{ type: 'text', text: 'updated answer' }] },
    ])

    for (let index = 0; index < first.length - 1; index += 1) {
      expect(second[index]).toBe(first[index])
    }
    expect(second.at(-1)).not.toBe(first.at(-1))
  })
  it('round-trips bounded UI result, interactions, and spec state', () => {
    const stored = [
      message({
        id: 'assistant-ui',
        content: 'Choose\n',
        toolCalls: [
          {
            id: 'call-ui',
            name: 'prompt_user',
            arguments: { question: 'Continue?' },
            lineIndex: -1,
            mode: 'prompt_user',
            title: 'Choose',
            display: 'inline',
            result: { value: 'Yes' },
            interactions: { entries: [{ type: 'action', payload: { $input: 'Yes' } }] },
            uiState: { city: 'Paris' },
          },
        ],
      }),
    ]

    const thread = toThreadMessages(stored)
    const back = fromThreadMessages(thread)

    expect(back[0]?.toolCalls?.[0]).toMatchObject({
      id: 'call-ui',
      name: 'prompt_user',
      lineIndex: -1,
      mode: 'prompt_user',
      title: 'Choose',
      display: 'inline',
      result: { value: 'Yes' },
      interactions: { entries: [{ type: 'action', payload: { $input: 'Yes' } }] },
      uiState: { city: 'Paris' },
    })
    expect(back[0]?.content).toBe('Choose\n')
  })

  it('round-trips an unbound UI call content offset', () => {
    const stored = [
      message({
        id: 'assistant-offset',
        content: 'Before\nAfter\n',
        toolCalls: [
          {
            id: 'call-ui',
            name: 'prompt_user',
            arguments: { question: 'Continue?' },
            lineIndex: -1,
            contentOffset: 'Before\n'.length,
            mode: 'prompt_user',
          },
        ],
      }),
    ]

    const back = fromThreadMessages(toThreadMessages(stored))
    expect(back[0]?.toolCalls?.[0]?.contentOffset).toBe('Before\n'.length)
  })
})

describe('buildAssistantContent', () => {
  it('replaces a progress line with its row instead of repeating it', () => {
    const content = 'before\n⌨ Running the command\nafter'

    expect(
      buildAssistantContent(
        content,
        [
          {
            id: 'call-progress',
            name: 'exec',
            arguments: { command: 'hermes --version' },
            truncated: false,
            lineIndex: 1,
          },
        ],
        'request-1',
      ),
    ).toEqual([
      { type: 'text', text: 'before\n' },
      expect.objectContaining({
        type: 'tool-call',
        providerMetadata: {
          hermes: { lineIndex: 1, truncated: false, text: '⌨ Running the command' },
        },
      }),
      { type: 'text', text: '\nafter' },
    ])
  })

  it('inserts an unbound UI call at its recorded content offset', () => {
    const content = 'Before\nAfter\n'
    const parts = buildAssistantContent(
      content,
      [
        {
          id: 'call-ui',
          name: 'prompt_user',
          arguments: { question: 'Continue?' },
          lineIndex: -1,
          contentOffset: 'Before\n'.length,
          mode: 'prompt_user',
        },
      ],
      'request-1',
    )

    expect(parts).toEqual([
      { type: 'text', text: 'Before\n' },
      expect.objectContaining({ type: 'tool-call', toolCallId: 'call-ui' }),
      { type: 'text', text: 'After\n' },
    ])
  })
})
