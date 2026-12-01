import { act, createElement, type ComponentType } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ToolCallMessagePartProps } from '@assistant-ui/react'
import { createGenerativeToolkit } from '@renderer/generativeUi'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

let root: Root | null = null
let container: HTMLDivElement | null = null

function partProps(
  args: Record<string, unknown>,
  options: { toolCallId?: string; addResult?: (result: unknown) => void } = {},
): ToolCallMessagePartProps {
  return {
    type: 'tool-call',
    toolCallId: options.toolCallId ?? 'call-1',
    toolName: 'prompt_user',
    args,
    argsText: JSON.stringify(args),
    status: { type: 'requires-action', reason: 'interrupt' },
    addResult: options.addResult ?? (() => undefined),
    resume: () => undefined,
    respondToApproval: async () => undefined,
  } as unknown as ToolCallMessagePartProps
}

function renderPrompt(
  args: Record<string, unknown>,
  options: {
    respond?: (toolCallId: string, responseType: string, payload: Record<string, unknown>) => Promise<boolean>
    recordResult?: (toolCallId: string, result: unknown) => void
    addResult?: (result: unknown) => void
  } = {},
): { respond: ReturnType<typeof vi.fn>; recordResult: ReturnType<typeof vi.fn> } {
  const respond = vi.fn(options.respond ?? (async () => true))
  const recordResult = vi.fn(options.recordResult ?? (() => undefined))
  const { toolkit } = createGenerativeToolkit({ respond, recordResult })
  const Render = toolkit.prompt_user.render as ComponentType<any>
  if (!root) {
    container = document.createElement('div')
    document.body.append(container)
    root = createRoot(container)
  }
  act(() => {
    root?.render(createElement(Render, partProps(args, { addResult: options.addResult })))
  })
  return { respond, recordResult }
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

describe('generative prompt_user toolkit', () => {
  it('sends a button value once and records the confirmed result', async () => {
    const addResult = vi.fn()
    const { respond, recordResult } = renderPrompt(
      {
        question: 'Continue?',
        components: [
          { _type: 'Button', label: 'Yes', _action: { type: 'answer', value: 'Yes' } },
        ],
      },
      { addResult },
    )
    const button = container!.querySelector<HTMLButtonElement>('button[data-aui="button"]')!

    await act(async () => {
      button.click()
      button.click()
      await Promise.resolve()
    })

    expect(respond).toHaveBeenCalledExactlyOnceWith('call-1', 'answer', { value: 'Yes' })
    expect(recordResult).toHaveBeenCalledExactlyOnceWith('call-1', { value: 'Yes' })
    expect(addResult).toHaveBeenCalledExactlyOnceWith({ value: 'Yes' })
  })

  it('sends a form object with every named field', async () => {
    const { respond } = renderPrompt({
      question: 'Book it',
      components: [
        {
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
      ],
    })
    const city = container!.querySelector<HTMLInputElement>('input[name="city"]')!
    const guests = container!.querySelector<HTMLSelectElement>('select[name="guests"]')!

    await act(async () => {
      city.value = 'Paris'
      city.dispatchEvent(new Event('input', { bubbles: true }))
      guests.value = '2'
      guests.dispatchEvent(new Event('change', { bubbles: true }))
      container!.querySelector<HTMLButtonElement>('button[data-aui="button"]')!.click()
      await Promise.resolve()
    })

    expect(respond).toHaveBeenCalledExactlyOnceWith('call-1', 'answer', {
      value: { city: 'Paris', guests: '2' },
    })
  })

  it('does not record a result when the server rejects the response', async () => {
    const addResult = vi.fn()
    const { respond, recordResult } = renderPrompt(
      {
        question: 'Continue?',
        components: [
          { _type: 'Button', label: 'Yes', _action: { type: 'answer', value: 'Yes' } },
        ],
      },
      { respond: async () => false, addResult },
    )

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('button[data-aui="button"]')!.click()
      await Promise.resolve()
    })

    expect(respond).toHaveBeenCalledOnce()
    expect(recordResult).not.toHaveBeenCalled()
    expect(addResult).not.toHaveBeenCalled()
  })

  it('disables the answered block after a stored result', () => {
    const { toolkit } = createGenerativeToolkit({
      respond: async () => true,
      recordResult: () => undefined,
    })
    const Render = toolkit.prompt_user.render as ComponentType<any>
    if (!root) {
      container = document.createElement('div')
      document.body.append(container)
      root = createRoot(container)
    }
    act(() => {
      root?.render(
        createElement(Render, {
          ...partProps({
            question: 'Continue?',
            components: [
              { _type: 'Button', label: 'Yes', _action: { type: 'answer', value: 'Yes' } },
            ],
          }),
          status: { type: 'complete' },
          result: { value: 'Yes' },
        }),
      )
    })

    expect(container!.querySelector('[data-aui="answered"]')).not.toBeNull()
    expect(container!.textContent).toContain('Answered: Yes')
    const button = container!.querySelector<HTMLButtonElement>('button[data-aui="button"]')!
    expect(button.closest('fieldset')?.disabled).toBe(true)
  })
  it('keeps present display-only even when an answer action is clicked', async () => {
    const respond = vi.fn(async () => true)
    const { toolkit } = createGenerativeToolkit({ respond, recordResult: vi.fn() })
    const Render = toolkit.present.render as ComponentType<any>
    if (!root) {
      container = document.createElement('div')
      document.body.append(container)
      root = createRoot(container)
    }
    act(() => {
      root?.render(
        createElement(Render, {
          ...partProps({
            components: [
              { _type: 'Button', label: 'Yes', _action: { type: 'answer', value: 'Yes' } },
            ],
          }),
          toolName: 'present',
          args: {
            components: [
              { _type: 'Button', label: 'Yes', _action: { type: 'answer', value: 'Yes' } },
            ],
          },
        }),
      )
    })

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('button[data-aui="button"]')!.click()
      await Promise.resolve()
    })
    expect(respond).not.toHaveBeenCalled()
  })

  it('dispose clears submitted tool calls', async () => {
    const respond = vi.fn(async () => true)
    const { toolkit, dispose } = createGenerativeToolkit({ respond, recordResult: vi.fn() })
    const Render = toolkit.prompt_user.render as ComponentType<any>
    const args = {
      question: 'Continue?',
      components: [
        { _type: 'Button', label: 'Yes', _action: { type: 'answer', value: 'Yes' } },
      ],
    }
    if (!root) {
      container = document.createElement('div')
      document.body.append(container)
      root = createRoot(container)
    }
    const renderPrompt = (): void => {
      act(() => {
        root?.render(createElement(Render, partProps(args)))
      })
    }
    const clickAnswer = async (): Promise<void> => {
      await act(async () => {
        container!.querySelector<HTMLButtonElement>('button[data-aui="button"]')!.click()
        await Promise.resolve()
      })
    }

    renderPrompt()
    await clickAnswer()
    expect(respond).toHaveBeenCalledTimes(1)

    await clickAnswer()
    expect(respond).toHaveBeenCalledTimes(1)

    dispose()
    renderPrompt()
    await clickAnswer()
    expect(respond).toHaveBeenCalledTimes(2)
  })
})
