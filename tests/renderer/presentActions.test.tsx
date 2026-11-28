import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { StoredMessage, ToolCall } from '@shared/protocol'
import { MessageItem } from '@renderer/components/MessageItem'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const noop = async (): Promise<void> => undefined
let root: Root | null = null
let container: HTMLDivElement | null = null

function renderPresent(
  call: ToolCall,
  options: { generating?: boolean; onAnswer?: (id: string, value: unknown) => boolean } = {},
): void {
  if (!root) {
    container = document.createElement('div')
    document.body.append(container)
    root = createRoot(container)
  }
  const message: StoredMessage = {
    id: 'assistant-1',
    role: 'assistant',
    content: 'Choose an option',
    createdAt: '2026-01-01T00:00:00.000Z',
    status: 'complete',
    toolCalls: [call],
  }
  act(() => {
    root?.render(
      <MessageItem
        message={message}
        onCopy={noop}
        generating={options.generating}
        onAnswer={options.onAnswer}
      />,
    )
  })
}

beforeEach(() => {
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    },
  )
})

afterEach(async () => {
  await act(async () => root?.unmount())
  container?.remove()
  root = null
  container = null
  vi.unstubAllGlobals()
})

describe('present actions', () => {
  it('dispatches a button value once for its tool call', () => {
    const onAnswer = vi.fn(() => true)
    renderPresent(
      {
        id: 'present-1',
        name: 'present',
        arguments: {
          _type: 'Button',
          label: 'Yes',
          _action: { type: 'answer', value: 'Yes' },
        },
        lineIndex: 0,
      },
      { onAnswer },
    )

    const button = container!.querySelector<HTMLButtonElement>('button[data-aui="button"]')!
    act(() => {
      button.click()
      button.click()
    })

    expect(onAnswer).toHaveBeenCalledExactlyOnceWith('present-1', 'Yes')
  })

  it('dispatches every named form value under the form input', () => {
    const onAnswer = vi.fn(() => true)
    renderPresent(
      {
        id: 'present-2',
        name: 'present',
        arguments: {
          _type: 'Form',
          _action: { type: 'answer' },
          children: [
            { _type: 'Input', name: 'city', label: 'City' },
            {
              _type: 'Select',
              name: 'guests',
              label: 'Guests',
              options: [
                { label: 'One', value: '1' },
                { label: 'Two', value: '2' },
              ],
            },
            { _type: 'Button', label: 'Send', submit: true },
          ],
        },
        lineIndex: 0,
      },
      { onAnswer },
    )

    const city = container!.querySelector<HTMLInputElement>('input[name="city"]')!
    const guests = container!.querySelector<HTMLSelectElement>('select[name="guests"]')!
    city.value = 'Paris'
    guests.value = '2'
    act(() => {
      container!
        .querySelector<HTMLFormElement>('form[data-aui="form"]')!
        .dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })

    expect(onAnswer).toHaveBeenCalledExactlyOnceWith('present-2', { city: 'Paris', guests: '2' })
  })

  it('disables all controls and ignores actions while a run is active', () => {
    const onAnswer = vi.fn(() => true)
    renderPresent(
      {
        id: 'present-3',
        name: 'present',
        arguments: {
          _type: 'Form',
          _action: { type: 'answer' },
          children: [
            { _type: 'Input', name: 'city' },
            { _type: 'Button', label: 'Send', submit: true },
          ],
        },
        lineIndex: 0,
      },
      { generating: true, onAnswer },
    )

    expect(container!.querySelector<HTMLFieldSetElement>('.generative-ui__controls')?.disabled).toBe(
      true,
    )
    expect(container!.querySelector<HTMLInputElement>('input[name="city"]')?.matches(':disabled')).toBe(
      true,
    )
    const button = container!.querySelector<HTMLButtonElement>('button[data-aui="button"]')!
    expect(button.matches(':disabled')).toBe(true)
    act(() => button.click())
    expect(onAnswer).not.toHaveBeenCalled()
  })

  it('does not dispatch an answer without a tool call id', () => {
    const onAnswer = vi.fn(() => true)
    renderPresent(
      {
        name: 'present',
        arguments: {
          _type: 'Button',
          label: 'Yes',
          _action: { type: 'answer', value: 'Yes' },
        },
        lineIndex: 0,
      },
      { onAnswer },
    )

    const controls = container!.querySelector<HTMLFieldSetElement>('.generative-ui__controls')!
    const button = container!.querySelector<HTMLButtonElement>('button[data-aui="button"]')!
    expect(controls.disabled).toBe(true)
    expect(button.matches(':disabled')).toBe(true)
    expect(container!.querySelector('.generative-ui__note')?.textContent).toContain(
      'server did not provide a tool call ID',
    )
    act(() => button.click())
    expect(onAnswer).not.toHaveBeenCalled()
  })
})
