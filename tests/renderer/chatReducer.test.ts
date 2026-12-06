import { describe, expect, it } from 'vitest'
import type {
  ClientConfig,
  DownloadState,
  ResponseMetadata,
  SessionSnapshot,
  SessionSummary,
  StoredMessage,
  ToolCall,
} from '@shared/protocol'
import {
  applyPromptEventToState,
  chatReducer,
  initialChatState,
  selectActiveMessages,
  type ChatState,
} from '@renderer/state/chatReducer'

const config: ClientConfig = {
  serverTicket: 'ticket',
  serverNodeId: null,
  relayUrl: null,
}

const sessionA: SessionSummary = {
  id: 'session-a',
  title: 'Session A',
  createdAt: '2026-01-01T00:00:00.000Z',
  updatedAt: '2026-01-01T00:00:01.000Z',
}

const sessionB: SessionSummary = {
  id: 'session-b',
  title: 'Session B',
  createdAt: '2026-01-01T00:00:02.000Z',
  updatedAt: '2026-01-01T00:00:02.000Z',
}

function message(overrides: Partial<StoredMessage>): StoredMessage {
  return {
    id: 'message-1',
    role: 'user',
    content: 'hello',
    createdAt: '2026-01-01T00:00:00.000Z',
    status: 'complete',
    ...overrides,
  }
}

function bootstrapped(messages: StoredMessage[] = []): ChatState {
  const snapshot: SessionSnapshot = { session: sessionA, messages }
  return chatReducer(initialChatState, {
    type: 'bootstrap',
    identityNodeId: 'client-node',
    config,
    connection: { state: 'connected' },
    sessions: [sessionA],
    snapshot,
    notices: [],
  })
}

function sent(state: ChatState, text = 'Hi'): ChatState {
  return chatReducer(state, {
    type: 'prompt/sent',
    sessionId: 'session-a',
    text,
    messageId: 'local-user',
    createdAt: '2026-01-01T00:00:03.000Z',
  })
}

function started(state: ChatState, requestId = 'request-1'): ChatState {
  return chatReducer(state, {
    type: 'prompt/start',
    requestId,
    sessionId: 'session-a',
    createdAt: '2026-01-01T00:00:04.000Z',
  })
}

describe('chatReducer transcript assembly', () => {
  it('assembles ordered deltas in place', () => {
    let state = bootstrapped()
    state = sent(state)
    state = chatReducer(state, { type: 'prompt/request', requestId: 'request-1' })
    state = started(state)
    state = chatReducer(state, {
      type: 'prompt/delta',
      requestId: 'request-1',
      chunks: ['Hel', 'lo'],
      createdAt: '2026-01-01T00:00:05.000Z',
    })
    state = chatReducer(state, {
      type: 'prompt/delta',
      requestId: 'request-1',
      chunks: ['!'],
      createdAt: '2026-01-01T00:00:06.000Z',
    })

    const messages = selectActiveMessages(state)
    expect(messages.map((entry) => entry.role)).toEqual(['user', 'assistant'])
    expect(messages[0]?.content).toBe('Hi')
    expect(messages[1]?.content).toBe('Hello!')
    expect(messages[1]?.status).toBe('streaming')
    expect(state.generating).toBe(true)

    state = chatReducer(state, {
      type: 'prompt/done',
      requestId: 'request-1',
      sessionId: 'session-a',
    })

    expect(selectActiveMessages(state)[1]?.status).toBe('complete')
    expect(state.generating).toBe(false)
    expect(state.activeRequestId).toBeNull()
  })

  it('ignores deltas for a stale request id', () => {
    let state = bootstrapped()
    state = sent(state)
    state = started(state)
    state = chatReducer(state, {
      type: 'prompt/delta',
      requestId: 'request-1',
      chunks: ['kept'],
      createdAt: '2026-01-01T00:00:05.000Z',
    })

    const stale = chatReducer(state, {
      type: 'prompt/delta',
      requestId: 'other-request',
      chunks: ['ignored'],
      createdAt: '2026-01-01T00:00:06.000Z',
    })

    expect(selectActiveMessages(stale)[1]?.content).toBe('kept')
  })

  it('keeps deltas and metadata in the owning transcript after a session switch', () => {
    let state = bootstrapped()
    state = sent(state)
    state = started(state)
    state = chatReducer(state, {
      type: 'prompt/delta',
      requestId: 'request-1',
      chunks: ['from A'],
      createdAt: '2026-01-01T00:00:05.000Z',
    })

    state = chatReducer(state, {
      type: 'sessions/set',
      sessions: [sessionA, sessionB],
    })
    state = chatReducer(state, {
      type: 'prompt/delta',
      requestId: 'request-1',
      chunks: [' still A'],
      createdAt: '2026-01-01T00:00:06.000Z',
    })
    const metadata: ResponseMetadata = {
      schema: 1,
      generated_at: '2026-11-21T12:00:00.000Z',
      latency_ms: 812,
      model: 'gpt-5.1',
    }
    state = chatReducer(state, {
      type: 'prompt/done',
      requestId: 'request-1',
      sessionId: 'session-a',
      metadata,
    })

    expect(state.transcripts['session-a']?.map((entry) => entry.content)).toEqual([
      'Hi',
      'from A still A',
    ])
    expect(state.transcripts['session-a']?.[1]?.metadata).toEqual(metadata)
    expect(state.transcripts['session-b']).toBeUndefined()
    expect(state.activeSessionId).toBe('session-a')
  })

  it('ignores terminal events whose session id disagrees with the request', () => {
    let state = bootstrapped()
    state = sent(state)
    state = started(state)

    const mismatched = chatReducer(state, {
      type: 'prompt/done',
      requestId: 'request-1',
      sessionId: 'session-b',
    })

    expect(mismatched).toBe(state)
    expect(mismatched.generating).toBe(true)
  })

  it('does not append a second assistant message for a repeated start', () => {
    let state = bootstrapped()
    state = sent(state)
    state = started(state)
    state = started(state)

    expect(state.transcripts['session-a']).toHaveLength(2)
    expect(state.transcripts['session-a']?.[1]?.role).toBe('assistant')
  })
})

describe('chatReducer tool calls', () => {
  function toolCall(overrides: Partial<ToolCall> = {}): ToolCall {
    return {
      id: 'call-1',
      name: 'search',
      arguments: { query: 'docs' },
      truncated: false,
      lineIndex: 0,
      ...overrides,
    }
  }

  function streaming(): ChatState {
    let state = bootstrapped()
    state = sent(state)
    state = chatReducer(state, { type: 'prompt/request', requestId: 'request-1' })
    state = started(state)
    return chatReducer(state, {
      type: 'prompt/delta',
      requestId: 'request-1',
      chunks: ['searching\n'],
      createdAt: '2026-01-01T00:00:05.000Z',
    })
  }

  function withTool(state: ChatState, call: ToolCall): ChatState {
    return chatReducer(state, {
      type: 'prompt/tool',
      requestId: 'request-1',
      sessionId: 'session-a',
      toolCall: call,
      createdAt: '2026-01-01T00:00:06.000Z',
    })
  }

  it('appends the first tool call to the active assistant message', () => {
    const state = withTool(streaming(), toolCall())

    expect(selectActiveMessages(state)[1]?.toolCalls).toEqual([toolCall()])
  })

  it('appends successive tool calls in arrival order', () => {
    let state = withTool(streaming(), toolCall())
    state = withTool(state, toolCall({ id: 'call-2', name: 'read', lineIndex: 2 }))

    expect(selectActiveMessages(state)[1]?.toolCalls).toEqual([
      toolCall(),
      toolCall({ id: 'call-2', name: 'read', lineIndex: 2 }),
    ])
  })

  it('creates the assistant message when the tool call arrives before start', () => {
    let state = bootstrapped()
    state = sent(state)
    state = withTool(state, toolCall())

    const assistant = selectActiveMessages(state)[1]
    expect(assistant).toMatchObject({ id: 'assistant-request-1', status: 'streaming' })
    expect(assistant?.toolCalls).toEqual([toolCall()])
  })

  it('deduplicates a tool call carrying an id that is already present', () => {
    const state = withTool(streaming(), toolCall())
    const repeated = withTool(state, toolCall({ name: 'duplicate' }))

    expect(repeated).toBe(state)
    expect(selectActiveMessages(repeated)[1]?.toolCalls).toEqual([toolCall()])
  })

  it('ignores a tool call for a stale request id', () => {
    const state = streaming()
    const stale = chatReducer(state, {
      type: 'prompt/tool',
      requestId: 'other-request',
      sessionId: 'session-a',
      toolCall: toolCall(),
      createdAt: '2026-01-01T00:00:06.000Z',
    })

    expect(stale).toBe(state)
    expect(selectActiveMessages(stale)[1]?.toolCalls).toBeUndefined()
  })

  it('keeps tool calls when the response completes', () => {
    let state = withTool(streaming(), toolCall())
    state = chatReducer(state, {
      type: 'prompt/done',
      requestId: 'request-1',
      sessionId: 'session-a',
    })

    expect(selectActiveMessages(state)[1]).toMatchObject({
      status: 'complete',
      content: 'searching\n',
      toolCalls: [toolCall()],
    })
  })

  it('keeps tool calls when the response is cancelled', () => {
    let state = withTool(streaming(), toolCall())
    state = chatReducer(state, {
      type: 'prompt/cancelled',
      requestId: 'request-1',
      sessionId: 'session-a',
    })

    expect(selectActiveMessages(state)[1]).toMatchObject({
      status: 'interrupted',
      content: 'searching\n',
      toolCalls: [toolCall()],
    })
  })

  it('keeps tool calls when the response fails', () => {
    let state = withTool(streaming(), toolCall())
    state = chatReducer(state, {
      type: 'prompt/error',
      requestId: 'request-1',
      sessionId: 'session-a',
      code: 'server',
      message: 'server exploded',
    })

    expect(selectActiveMessages(state)[1]).toMatchObject({
      status: 'failed',
      content: 'searching\n',
      toolCalls: [toolCall()],
    })
  })
})

describe('chatReducer response metadata', () => {
  const metadata: ResponseMetadata = {
    schema: 1,
    generated_at: '2026-11-21T12:00:00.000Z',
    latency_ms: 812,
    model: 'gpt-5.1',
    provider: 'openai',
    usage: { input_tokens: 1200, output_tokens: 300, total_tokens: 1500 },
    session_usage: { total_tokens: 12600, context_percent: 6.6 },
    balance: { remaining_usd: 12.5, paid_access: true },
  }

  function streaming(): ChatState {
    let state = bootstrapped()
    state = sent(state)
    state = chatReducer(state, { type: 'prompt/request', requestId: 'request-1' })
    state = started(state)
    return chatReducer(state, {
      type: 'prompt/delta',
      requestId: 'request-1',
      chunks: ['Hello'],
      createdAt: '2026-01-01T00:00:05.000Z',
    })
  }

  it('attaches done metadata to the completed assistant message', () => {
    let state = streaming()
    state = chatReducer(state, {
      type: 'prompt/done',
      requestId: 'request-1',
      sessionId: 'session-a',
      metadata,
    })

    expect(selectActiveMessages(state)[1]).toMatchObject({
      status: 'complete',
      content: 'Hello',
      metadata,
    })
  })

  it('keeps metadata absent when the response is cancelled', () => {
    let state = streaming()
    state = chatReducer(state, {
      type: 'prompt/cancelled',
      requestId: 'request-1',
      sessionId: 'session-a',
    })

    expect(selectActiveMessages(state)[1]?.metadata).toBeUndefined()
  })

  it('keeps metadata absent when the response fails', () => {
    let state = streaming()
    state = chatReducer(state, {
      type: 'prompt/error',
      requestId: 'request-1',
      sessionId: 'session-a',
      code: 'server',
      message: 'server exploded',
    })

    expect(selectActiveMessages(state)[1]?.metadata).toBeUndefined()
  })

  it('ignores a late done carrying metadata after a terminal outcome', () => {
    let state = streaming()
    state = chatReducer(state, {
      type: 'prompt/cancelled',
      requestId: 'request-1',
      sessionId: 'session-a',
    })
    const cancelled = state
    state = chatReducer(state, {
      type: 'prompt/done',
      requestId: 'request-1',
      sessionId: 'session-a',
      metadata,
    })

    expect(state).toBe(cancelled)
    expect(selectActiveMessages(state)[1]?.metadata).toBeUndefined()
  })
})

describe('chatReducer session handling', () => {
  it('keeps transcripts isolated per session', () => {
    let state = bootstrapped([message({ id: 'a-1', content: 'session A message' })])

    state = chatReducer(state, {
      type: 'session/activated',
      snapshot: {
        session: sessionB,
        messages: [message({ id: 'b-1', content: 'session B message' })],
      },
    })

    expect(state.activeSessionId).toBe('session-b')
    expect(selectActiveMessages(state).map((entry) => entry.content)).toEqual([
      'session B message',
    ])

    state = chatReducer(state, {
      type: 'session/activated',
      snapshot: {
        session: sessionA,
        messages: [message({ id: 'a-1', content: 'session A message' })],
      },
    })

    expect(selectActiveMessages(state).map((entry) => entry.content)).toEqual([
      'session A message',
    ])
  })

  it('blocks switching sessions while a prompt is generating', () => {
    let state = bootstrapped()
    state = sent(state)
    state = started(state)

    state = chatReducer(state, {
      type: 'session/activated',
      snapshot: { session: sessionB, messages: [] },
    })

    expect(state.activeSessionId).toBe('session-a')

    state = chatReducer(state, {
      type: 'prompt/done',
      requestId: 'request-1',
      sessionId: 'session-a',
    })
    state = chatReducer(state, {
      type: 'session/activated',
      snapshot: { session: sessionB, messages: [] },
    })

    expect(state.activeSessionId).toBe('session-b')
  })

  it('blocks creating a session while a prompt is generating', () => {
    let state = bootstrapped()
    state = sent(state)
    state = started(state)

    const blocked = chatReducer(state, { type: 'session/created', session: sessionB })

    expect(blocked).toBe(state)
    expect(blocked.activeSessionId).toBe('session-a')
  })

  it('refreshes the session list without changing the active session', () => {
    let state = bootstrapped()
    state = chatReducer(state, { type: 'sessions/set', sessions: [sessionB, sessionA] })

    expect(state.sessions.map((entry) => entry.id)).toEqual(['session-b', 'session-a'])
    expect(state.activeSessionId).toBe('session-a')

    state = chatReducer(state, { type: 'sessions/set', sessions: [sessionB] })
    expect(state.activeSessionId).toBe('session-a')
  })

  it('makes a new session active with an empty transcript', () => {
    let state = bootstrapped([message({})])
    state = chatReducer(state, { type: 'session/created', session: sessionB })

    expect(state.activeSessionId).toBe('session-b')
    expect(selectActiveMessages(state)).toEqual([])
    expect(state.sessions[0]?.id).toBe('session-b')
  })

  it('replaces a renamed summary without reordering or changing the active session', () => {
    let state = bootstrapped([message({ id: 'a-1', content: 'session A message' })])
    state = chatReducer(state, { type: 'sessions/set', sessions: [sessionB, sessionA] })

    const renamed: SessionSummary = {
      ...sessionA,
      title: 'Renamed session',
      customTitle: true,
    }
    state = chatReducer(state, { type: 'session/renamed', session: renamed })

    expect(state.sessions.map((session) => session.id)).toEqual(['session-b', 'session-a'])
    expect(state.sessions[1]).toEqual(renamed)
    expect(state.activeSessionId).toBe('session-a')
    expect(selectActiveMessages(state)).toEqual([
      message({ id: 'a-1', content: 'session A message' }),
    ])
  })

  it('removes the deleted transcript and caches the returned active transcript', () => {
    let state = bootstrapped([message({ id: 'a-1', content: 'session A message' })])
    state = chatReducer(state, {
      type: 'session/activated',
      snapshot: {
        session: sessionB,
        messages: [message({ id: 'b-1', content: 'session B message' })],
      },
    })

    state = chatReducer(state, {
      type: 'session/deleted',
      result: {
        sessions: [sessionA],
        activeSession: {
          session: sessionA,
          messages: [message({ id: 'a-1', content: 'session A message' })],
        },
        agentSessionDeleted: true,
      },
    })

    expect(state.sessions.map((session) => session.id)).toEqual(['session-a'])
    expect(state.activeSessionId).toBe('session-a')
    expect(state.transcripts['session-b']).toBeUndefined()
    expect(state.transcriptOrder).not.toContain('session-b')
    expect(selectActiveMessages(state).map((entry) => entry.content)).toEqual([
      'session A message',
    ])
  })

  it('keeps the remaining active transcript when an inactive session is deleted', () => {
    let state = bootstrapped()
    state = chatReducer(state, { type: 'sessions/set', sessions: [sessionB, sessionA] })
    state = chatReducer(state, {
      type: 'session/activated',
      snapshot: {
        session: sessionB,
        messages: [message({ id: 'b-1', content: 'session B message' })],
      },
    })

    state = chatReducer(state, {
      type: 'session/deleted',
      result: {
        sessions: [sessionB],
        activeSession: {
          session: sessionB,
          messages: [message({ id: 'b-1', content: 'session B message' })],
        },
        agentSessionDeleted: true,
      },
    })

    expect(state.sessions.map((session) => session.id)).toEqual(['session-b'])
    expect(state.activeSessionId).toBe('session-b')
    expect(state.transcripts['session-a']).toBeUndefined()
    expect(selectActiveMessages(state)[0]?.content).toBe('session B message')
  })

  it('activates the empty fallback session after deleting the last session', () => {
    const fallback: SessionSummary = {
      id: 'session-new',
      title: 'New chat',
      createdAt: '2026-01-01T00:00:03.000Z',
      updatedAt: '2026-01-01T00:00:03.000Z',
    }
    let state = bootstrapped([message({})])
    state = chatReducer(state, {
      type: 'session/deleted',
      result: {
        sessions: [fallback],
        activeSession: { session: fallback, messages: [] },
        agentSessionDeleted: true,
      },
    })

    expect(state.sessions).toEqual([fallback])
    expect(state.activeSessionId).toBe('session-new')
    expect(state.transcripts['session-a']).toBeUndefined()
    expect(selectActiveMessages(state)).toEqual([])
  })
})

describe('chatReducer cancellation', () => {
  it('marks the streaming assistant interrupted and ends generation without an error', () => {
    let state = bootstrapped()
    state = sent(state)
    state = chatReducer(state, { type: 'prompt/request', requestId: 'request-1' })
    state = started(state)
    state = chatReducer(state, {
      type: 'prompt/delta',
      requestId: 'request-1',
      chunks: ['partial'],
      createdAt: '2026-01-01T00:00:05.000Z',
    })
    state = chatReducer(state, {
      type: 'prompt/cancelled',
      requestId: 'request-1',
      sessionId: 'session-a',
    })

    const [user, assistant] = selectActiveMessages(state)
    expect(user?.status).toBe('complete')
    expect(assistant).toMatchObject({ status: 'interrupted', content: 'partial' })
    expect(state.generating).toBe(false)
    expect(state.activeRequestId).toBeNull()
    expect(state.error).toBeNull()

    state = sent(state, 'again')
    expect(state.generating).toBe(true)
  })

  it('ends generation without adding an assistant message when cancelled before start', () => {
    let state = bootstrapped()
    state = sent(state)
    state = chatReducer(state, {
      type: 'prompt/cancelled',
      requestId: 'request-1',
      sessionId: 'session-a',
    })

    expect(selectActiveMessages(state)).toHaveLength(1)
    expect(selectActiveMessages(state)[0]).toMatchObject({
      role: 'user',
      status: 'complete',
    })
    expect(state.generating).toBe(false)
    expect(state.error).toBeNull()
  })

  it('ignores a late delta after cancellation', () => {
    let state = bootstrapped()
    state = sent(state)
    state = started(state)
    state = chatReducer(state, {
      type: 'prompt/delta',
      requestId: 'request-1',
      chunks: ['kept'],
      createdAt: '2026-01-01T00:00:05.000Z',
    })
    state = chatReducer(state, {
      type: 'prompt/cancelled',
      requestId: 'request-1',
      sessionId: 'session-a',
    })

    const cancelled = state
    state = chatReducer(state, {
      type: 'prompt/delta',
      requestId: 'request-1',
      chunks: ['late'],
      createdAt: '2026-01-01T00:00:06.000Z',
    })

    expect(state).toBe(cancelled)
    expect(selectActiveMessages(state)[1]?.content).toBe('kept')
  })
})

describe('chatReducer completion without an assistant message', () => {
  it('clears generation and leaves the transcript untouched on a bare done', () => {
    let state = bootstrapped()
    state = sent(state)
    state = chatReducer(state, { type: 'prompt/request', requestId: 'request-1' })

    state = chatReducer(state, {
      type: 'prompt/done',
      requestId: 'request-1',
      sessionId: 'session-a',
      metadata: {
        schema: 1,
        generated_at: '2026-11-21T12:00:00.000Z',
        latency_ms: 812,
        model: 'gpt-5.1',
      },
    })

    const messages = selectActiveMessages(state)
    expect(messages).toHaveLength(1)
    expect(messages[0]).toMatchObject({ role: 'user', status: 'complete' })
    expect(messages[0]?.metadata).toBeUndefined()
    expect(state.generating).toBe(false)
    expect(state.activeAssistantId).toBeNull()
  })

  it('never applies an error status to a user message on a bare done', () => {
    let state = bootstrapped()
    state = sent(state)
    state = chatReducer(state, {
      type: 'prompt/done',
      requestId: 'request-1',
      sessionId: 'session-a',
    })

    const [user] = selectActiveMessages(state)
    expect(user).toMatchObject({ role: 'user', status: 'complete' })
    expect(user?.error).toBeUndefined()
  })
})

describe('chatReducer terminal failures', () => {
  it('marks the user and assistant messages failed, then re-enables prompting', () => {
    let state = bootstrapped()
    state = sent(state)
    state = started(state)
    state = chatReducer(state, {
      type: 'prompt/delta',
      requestId: 'request-1',
      chunks: ['partial'],
      createdAt: '2026-01-01T00:00:05.000Z',
    })
    state = chatReducer(state, {
      type: 'prompt/error',
      requestId: 'request-1',
      sessionId: 'session-a',
      code: 'server',
      message: 'server exploded',
    })

    const [user, assistant] = selectActiveMessages(state)
    expect(user).toMatchObject({
      role: 'user',
      status: 'failed',
      error: { code: 'server', message: 'server exploded' },
    })
    expect(assistant).toMatchObject({ role: 'assistant', status: 'failed' })
    expect(state.error).toEqual({ code: 'server', message: 'server exploded' })
    expect(state.generating).toBe(false)

    state = sent(state, 'try again')
    expect(state.generating).toBe(true)
    expect(state.error).toBeNull()
  })

  it('dismisses a surfaced error', () => {
    let state = bootstrapped()
    state = { ...state, error: { code: 'timeout', message: 'timed out' } }
    state = chatReducer(state, { type: 'error/dismiss' })

    expect(state.error).toBeNull()
  })

  it('adds notices once and dismisses them by index', () => {
    let state = bootstrapped()
    const notice = { level: 'warning' as const, message: 'history could not be loaded' }

    state = chatReducer(state, { type: 'notice/add', notice })
    state = chatReducer(state, { type: 'notice/add', notice })
    expect(state.notices).toHaveLength(1)

    const id = state.notices[0]?.id
    expect(id).toBeTruthy()
    state = chatReducer(state, { type: 'notice/dismiss', id: id! })
    expect(state.notices).toHaveLength(0)
  })

  it('adds repeated info notices separately but still deduplicates warnings', () => {
    let state = bootstrapped()
    const info = { level: 'info' as const, message: 'Downloaded notes.txt' }

    state = chatReducer(state, { type: 'notice/add', notice: info })
    state = chatReducer(state, { type: 'notice/add', notice: info })
    expect(state.notices).toHaveLength(2)
    expect(state.notices[0]?.id).not.toBe(state.notices[1]?.id)

    const warning = { level: 'warning' as const, message: 'same warning' }
    state = chatReducer(state, { type: 'notice/add', notice: warning })
    state = chatReducer(state, { type: 'notice/add', notice: warning })
    expect(state.notices.filter((notice) => notice.message === 'same warning')).toHaveLength(1)
  })

  it('merges bootstrap notices with notices that already arrived', () => {
    const arrived = { level: 'warning' as const, message: 'live notice' }
    let state = chatReducer(initialChatState, { type: 'notice/add', notice: arrived })

    state = chatReducer(state, {
      type: 'bootstrap',
      identityNodeId: 'client-node',
      config,
      connection: { state: 'connected' },
      sessions: [sessionA],
      snapshot: { session: sessionA, messages: [] },
      notices: [{ level: 'warning', message: 'startup warning' }],
    })

    expect(state.notices.map((notice) => notice.message)).toEqual([
      'live notice',
      'startup warning',
    ])
  })
})

describe('chatReducer session previews', () => {
  it('seeds the preview from the bootstrapped snapshot', () => {
    const state = chatReducer(initialChatState, {
      type: 'bootstrap',
      identityNodeId: 'client-node',
      config,
      connection: { state: 'connected' },
      sessions: [sessionA],
      snapshot: {
        session: sessionA,
        messages: [message({ role: 'assistant', content: 'An earlier answer' })],
      },
      notices: [],
    })

    expect(state.sessionPreviews).toEqual({ 'session-a': 'An earlier answer' })
  })

  it('records the sent text and grows it with streamed deltas', () => {
    let state = bootstrapped()
    state = chatReducer(state, { type: 'preview/sent', sessionId: 'session-a', text: 'How\nlong?' })
    expect(state.sessionPreviews['session-a']).toBe('How long?')

    state = chatReducer(state, {
      type: 'preview/prompt-event',
      event: { requestId: 'request-1', type: 'start', sessionId: 'session-a' },
    })
    expect(state.sessionPreviews['session-a']).toBe('How long?')

    state = chatReducer(state, {
      type: 'preview/prompt-event',
      event: { requestId: 'request-1', type: 'delta', content: 'Working ' },
    })
    state = chatReducer(state, {
      type: 'preview/prompt-event',
      event: { requestId: 'request-1', type: 'delta', content: 'on it.' },
    })
    expect(state.sessionPreviews['session-a']).toBe('Working on it.')
  })

  it('keeps deltas of parallel sessions in their own rows', () => {
    let state = bootstrapped()
    state = chatReducer(state, {
      type: 'preview/prompt-event',
      event: { requestId: 'request-a', type: 'start', sessionId: 'session-a' },
    })
    state = chatReducer(state, {
      type: 'preview/prompt-event',
      event: { requestId: 'request-b', type: 'start', sessionId: 'session-b' },
    })
    state = chatReducer(state, {
      type: 'preview/prompt-event',
      event: { requestId: 'request-a', type: 'delta', content: 'Answer A' },
    })
    state = chatReducer(state, {
      type: 'preview/prompt-event',
      event: { requestId: 'request-b', type: 'delta', content: 'Answer B' },
    })

    expect(state.sessionPreviews['session-a']).toBe('Answer A')
    expect(state.sessionPreviews['session-b']).toBe('Answer B')
  })

  it('drops the in-flight buffer when the response reaches a terminal outcome', () => {
    let state = bootstrapped()
    state = chatReducer(state, {
      type: 'preview/prompt-event',
      event: { requestId: 'request-a', type: 'start', sessionId: 'session-a' },
    })
    state = chatReducer(state, {
      type: 'preview/prompt-event',
      event: { requestId: 'request-a', type: 'delta', content: 'Partial' },
    })
    state = chatReducer(state, {
      type: 'preview/prompt-event',
      event: { requestId: 'request-a', type: 'done', sessionId: 'session-a' },
    })

    expect(state.inFlightPreviews).toEqual({})
    expect(state.previewRequestSession).toEqual({})
    expect(state.sessionPreviews['session-a']).toBe('Partial')
  })

  it('appends a served file reference once and keeps live download state', () => {
    let state = bootstrapped()
    state = sent(state)
    state = started(state)
    const file = {
      id: 'file-1',
      toolCallId: 'call-1',
      name: 'backup.tar',
      mime: 'application/x-tar',
      size: 4096,
    }
    for (let index = 0; index < 2; index += 1) {
      state = chatReducer(state, {
        type: 'prompt/file_ref',
        requestId: 'request-1',
        sessionId: 'session-a',
        file,
        createdAt: '2026-01-01T00:00:05.000Z',
      })
    }

    expect(selectActiveMessages(state)[1]?.files).toEqual([file])

    const download: DownloadState = {
      id: 'file-1',
      toolCallId: 'call-1',
      name: 'backup.tar',
      mime: 'application/x-tar',
      size: 4096,
      bytes: 1024,
      status: 'downloading',
      path: 'relay',
    }
    state = chatReducer(state, { type: 'download/state', download })
    expect(state.downloads['file-1']).toEqual(download)

    state = chatReducer(state, {
      type: 'downloads/set',
      downloads: [{ ...download, status: 'complete', bytes: 4096 }],
    })
    expect(state.downloads['file-1']?.status).toBe('complete')
  })

  it('routes a file_ref prompt event to the active assistant message', () => {
    let state = bootstrapped()
    state = sent(state)
    state = started(state)
    state = applyPromptEventToState(
      state,
      {
        requestId: 'request-1',
        type: 'file_ref',
        sessionId: 'session-a',
        id: 'file-1',
        toolCallId: 'call-1',
        name: 'backup.tar',
        mime: 'application/x-tar',
        size: 4096,
      },
      '2026-01-01T00:00:05.000Z',
    )

    expect(selectActiveMessages(state)[1]?.files).toEqual([
      {
        id: 'file-1',
        toolCallId: 'call-1',
        name: 'backup.tar',
        mime: 'application/x-tar',
        size: 4096,
      },
    ])
  })

  it('clears previews for sessions removed by a delete', () => {
    let state = bootstrapped()
    state = chatReducer(state, {
      type: 'preview/prompt-event',
      event: { requestId: 'request-b', type: 'start', sessionId: 'session-b' },
    })
    state = chatReducer(state, {
      type: 'preview/prompt-event',
      event: { requestId: 'request-b', type: 'delta', content: 'Answer B' },
    })

    state = chatReducer(state, {
      type: 'session/deleted',
      result: {
        sessions: [sessionA],
        activeSession: { session: sessionA, messages: [] },
        agentSessionDeleted: true,
      },
    })

    expect(state.sessionPreviews).toEqual({})
    expect('session-b' in state.sessionPreviews).toBe(false)
  })
})
