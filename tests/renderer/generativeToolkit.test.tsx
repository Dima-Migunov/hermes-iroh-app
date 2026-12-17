import { act, createElement, type ComponentType } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ToolCallMessagePartProps } from '@assistant-ui/react'
import { GenerativeUiAvailabilityContext } from 'hermes-app-common'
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

function renderInactivePrompt(args: Record<string, unknown>, result?: unknown): void {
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
      createElement(
        GenerativeUiAvailabilityContext.Provider,
        { value: new Set<string>() },
        createElement(Render, {
          ...partProps(args),
          status: { type: 'complete' },
          ...(result === undefined ? {} : { result }),
        }),
      ),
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

  it('adds a submit action to a simple prompt with choices', async () => {
    const { respond } = renderPrompt({
      question: 'Which country?',
      components: [
        {
          _type: 'RadioGroup',
          name: 'q0',
          defaultValue: 'США',
          options: [
            { label: 'США', value: 'США' },
            { label: 'Россия', value: 'Россия' },
          ],
        },
      ],
    })

    const submit = container!.querySelector<HTMLButtonElement>('button[data-aui="button"]')
    expect(submit).not.toBeNull()

    await act(async () => {
      submit!.click()
      await Promise.resolve()
    })

    expect(respond).toHaveBeenCalledExactlyOnceWith('call-1', 'answer', {
      value: { q0: 'США' },
    })
  })

  it('turns a question with top-level choices into one-click buttons', async () => {
    const { respond } = renderPrompt({
      question: 'Топ-10 стран — по какому критерию?',
      choices: ['Население', 'ВВП', 'Площадь'],
    })
    const buttons = container!.querySelectorAll<HTMLButtonElement>('button[data-aui="button"]')
    expect(buttons).toHaveLength(3)
    expect(container!.querySelector('input[type="radio"]')).toBeNull()

    await act(async () => {
      buttons[1]!.click()
      await Promise.resolve()
    })

    expect(respond).toHaveBeenCalledExactlyOnceWith('call-1', 'answer', {
      value: 'ВВП',
    })
  })

  it('turns numbered options embedded in the question into one-click buttons', async () => {
    const { respond } = renderPrompt({
      question: 'Что обновляем? 1 — только ОС (apt upgrade), 2 — ОС + Hermes',
    })
    const buttons = container!.querySelectorAll<HTMLButtonElement>('button[data-aui="button"]')
    expect(buttons).toHaveLength(2)
    expect(buttons[0]!.textContent).toContain('только ОС (apt upgrade)')

    await act(async () => {
      buttons[1]!.click()
      await Promise.resolve()
    })

    expect(respond).toHaveBeenCalledExactlyOnceWith('call-1', 'answer', {
      value: 'ОС + Hermes',
    })
  })

  it('keeps a free-text question as an input with Send', () => {
    renderPrompt({ question: 'Как тебя зовут?' })
    expect(container!.querySelector('input[name="answer"]')).not.toBeNull()
    expect(container!.querySelector('button[data-aui="button"]')).not.toBeNull()
  })

  it('renders an expired simple prompt as static text', () => {
    renderInactivePrompt({ question: 'Which country?', choices: ['USA', 'Russia'] })
    expect(container!.querySelector('input[type="radio"]')).toBeNull()
    expect(container!.querySelector('button[data-aui="button"]')).toBeNull()
    expect(container!.textContent).toContain('Which country?')
    expect(container!.textContent).toContain('USA')
    expect(container!.textContent).toContain('Russia')
  })

  it('renders an answered simple prompt as static text', () => {
    renderInactivePrompt(
      { question: 'Which country?', choices: ['USA', 'Russia'] },
      { value: { choice: 'Russia' } },
    )
    expect(container!.querySelector('input[type="radio"]')).toBeNull()
    expect(container!.textContent).toContain('Answered: Russia')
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

  it('renders an answered component prompt as static text', () => {
    renderInactivePrompt(
      {
        question: 'Continue?',
        components: [
          { _type: 'Button', label: 'Yes', _action: { type: 'answer', value: 'Yes' } },
        ],
      },
      { value: 'Yes' },
    )

    expect(container!.querySelector('[data-aui="static-prompt"]')).not.toBeNull()
    expect(container!.querySelector('button[data-aui="button"]')).toBeNull()
    expect(container!.textContent).toContain('Continue?')
    expect(container!.textContent).toContain('Answered: Yes')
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
