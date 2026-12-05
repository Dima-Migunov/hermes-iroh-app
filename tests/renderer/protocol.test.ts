import { describe, expect, expectTypeOf, it } from 'vitest'
import {
  ALPN_PROTOCOL,
  HELLO_PROTOCOL_VERSION,
  type UiResponseFrame,
  type HelloFrame,
  type ServerFrame,
  type UiResponseType,
  type UiToolDisplay,
  type UiToolMetadata,
  type UiToolMode,
} from '@shared/protocol'

describe('shared protocol types', () => {
  it('exposes the ALPN-2 and hello protocol-3 constants', () => {
    expect(ALPN_PROTOCOL).toBe('iroh-channel/2')
    expect(HELLO_PROTOCOL_VERSION).toBe(3)
    expectTypeOf<HelloFrame>().toEqualTypeOf<{
      type: 'hello'
      protocol: 3
      commands?: true
    }>()
  })

  it('models optional UI tool metadata', () => {
    expectTypeOf<UiToolMode>().toEqualTypeOf<'present' | 'prompt_user' | 'render_spec'>()
    expectTypeOf<UiToolDisplay>().toEqualTypeOf<'inline' | 'standalone'>()
    expectTypeOf<UiToolMetadata>().toEqualTypeOf<{
      mode: UiToolMode
      title?: string
      display?: UiToolDisplay
    }>()

    const ui: UiToolMetadata = { mode: 'prompt_user', title: 'Pick one', display: 'standalone' }
    const tool: ServerFrame = {
      type: 'tool',
      name: 'prompt_user',
      arguments: {},
      mode: ui.mode,
      title: ui.title,
      display: ui.display,
      request_id: 'ui-1',
    }
    expect(tool).toMatchObject({ mode: 'prompt_user', display: 'standalone' })
  })

  it('models tool_wait and tool_result server frames', () => {
    const wait: ServerFrame = {
      type: 'tool_wait',
      request_id: 'ui-1',
      tool_call_id: 'call-1',
      mode: 'prompt_user',
      response_type: 'answer',
    }
    const result: ServerFrame = {
      type: 'tool_result',
      request_id: 'ui-1',
      tool_call_id: 'call-1',
      mode: 'prompt_user',
      result: { value: 'yes' },
    }

    expect(wait.type).toBe('tool_wait')
    expect(result.type).toBe('tool_result')
  })

  it('models a bounded ui_response client frame', () => {
    expectTypeOf<UiResponseType>().toEqualTypeOf<'answer' | 'spec_validation'>()
    expectTypeOf<UiResponseFrame>().toEqualTypeOf<{
      type: 'ui_response'
      request_id: string
      tool_call_id: string
      response_type: UiResponseType
      payload: Record<string, unknown>
    }>()

    const answer: UiResponseFrame = {
      type: 'ui_response',
      request_id: 'req-1',
      tool_call_id: 'call-1',
      response_type: 'answer',
      payload: { value: 'yes' },
    }
    expect(answer.response_type).toBe('answer')
  })
})
