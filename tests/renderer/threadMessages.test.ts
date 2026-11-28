import { fromThreadMessageLike } from '@assistant-ui/react'
import type { StoredMessage } from '@shared/protocol'
import { describe, expect, it } from 'vitest'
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
      { type: 'text', text: 'first\n' },
      {
        type: 'tool-call',
        toolCallId: 'call-first',
        toolName: 'first',
        args: { value: 1 },
        argsText: '{"value":1}',
        providerMetadata: { hermes: { lineIndex: 0, truncated: true } },
      },
      { type: 'text', text: 'second\nthird' },
      {
        type: 'tool-call',
        toolCallId: 'call-third',
        toolName: 'third',
        args: { value: 3 },
        argsText: '{"value":3}',
        providerMetadata: { hermes: { lineIndex: 2, truncated: false } },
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
})
