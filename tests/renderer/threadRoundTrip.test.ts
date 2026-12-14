import { describe, expect, it } from 'vitest'
import type { StoredMessage } from 'hermes-app-common'
import { fromThreadMessages, toThreadMessages } from '@renderer/threadMessages'

// The live transcript is converted up to the assistant-ui runtime and back down on every
// streamed update. These tests pin the fields that must survive that round trip, so a
// dropped field fails here instead of silently disappearing from a saved transcript.

function roundTrip(message: StoredMessage): StoredMessage {
  const [converted] = fromThreadMessages(toThreadMessages([message]))
  if (!converted) throw new Error('message was dropped')
  return converted
}

const ASSISTANT: StoredMessage = {
  id: 'assistant-1',
  role: 'assistant',
  content: 'First line\nsecond line with a tool\nthird line',
  createdAt: '2026-01-01T00:00:01.000Z',
  status: 'complete',
  metadata: {
    schema: 1,
    generated_at: '2026-01-01T00:00:02.000Z',
    latency_ms: 42,
  },
  toolCalls: [
    {
      id: 'call-1',
      name: 'read_file',
      arguments: { path: 'a.txt' },
      truncated: false,
      lineIndex: 1,
      contentOffset: 11,
      mode: 'prompt_user',
      title: 'Read a.txt',
      display: 'standalone',
      result: { ok: true },
    },
    {
      id: 'call-2',
      name: 'write_file',
      arguments: { path: 'b.txt' },
      truncated: true,
      lineIndex: 2,
      contentOffset: 39,
    },
  ],
  files: [
    { id: 'file-1', toolCallId: 'call-1', name: 'a.txt', mime: 'text/plain', size: 12 },
    { id: 'file-2', toolCallId: 'call-2', name: 'b.bin', mime: 'application/octet-stream', size: 64 },
  ],
}

const USER_WITH_ATTACHMENTS: StoredMessage = {
  id: 'user-1',
  role: 'user',
  content: 'look at these',
  createdAt: '2026-01-01T00:00:00.000Z',
  status: 'complete',
  attachments: [
    { id: 'attachment-1', kind: 'image', name: 'photo.png', mime: 'image/png', size: 128 },
    { id: 'attachment-2', kind: 'file', name: 'notes.pdf', mime: 'application/pdf', size: 256 },
  ],
}

describe('transcript round trip', () => {
  it('keeps assistant text, tool calls at offsets, files, and metadata', () => {
    const restored = roundTrip(ASSISTANT)

    expect(restored.content).toBe(ASSISTANT.content)
    expect(restored.toolCalls).toEqual(ASSISTANT.toolCalls)
    expect(restored.files).toEqual(ASSISTANT.files)
    expect(restored.metadata).toEqual(ASSISTANT.metadata)
    expect(restored.status).toBe('complete')
  })

  it('keeps a failed status and its error', () => {
    const failed: StoredMessage = {
      id: 'assistant-2',
      role: 'assistant',
      content: 'partial answer',
      createdAt: '2026-01-01T00:00:03.000Z',
      status: 'failed',
      error: { code: 'server', message: 'The gateway dropped the stream.' },
    }

    const restored = roundTrip(failed)

    expect(restored.status).toBe('failed')
    expect(restored.error).toEqual(failed.error)
    expect(restored.content).toBe('partial answer')
  })

  it('keeps an interrupted status', () => {
    const interrupted: StoredMessage = {
      id: 'assistant-3',
      role: 'assistant',
      content: 'before cancel',
      createdAt: '2026-01-01T00:00:04.000Z',
      status: 'interrupted',
    }

    expect(roundTrip(interrupted).status).toBe('interrupted')
  })

  it('keeps user attachments and text', () => {
    const restored = roundTrip(USER_WITH_ATTACHMENTS)

    expect(restored.attachments).toEqual(USER_WITH_ATTACHMENTS.attachments)
    expect(restored.content).toBe(USER_WITH_ATTACHMENTS.content)
  })
})
