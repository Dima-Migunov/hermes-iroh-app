import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { renderToStaticMarkup } from 'react-dom/server'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Composer } from '@renderer/components/Composer'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const send = async (): Promise<boolean> => true
const stop = (): void => undefined

function render(extra: Record<string, unknown> = {}): string {
  return renderToStaticMarkup(
    <Composer
      disabled={false}
      generating={false}
      onSend={send}
      onStop={stop}
      onOpenModelPicker={() => undefined}
      {...extra}
    />,
  )
}

function buttonMarkup(html: string): string {
  const start = html.indexOf('composer-model-button')
  const buttonStart = html.lastIndexOf('<button', start)
  const buttonEnd = html.indexOf('</button>', start)
  return html.slice(buttonStart, buttonEnd)
}

let root: Root | null = null
let container: HTMLDivElement | null = null

afterEach(() => {
  act(() => root?.unmount())
  container?.remove()
  root = null
  container = null
})

describe('Composer model control', () => {
  it('shows the active model and provider', () => {
    const html = render({ model: 'Qwen/Qwen3.7-Flash', modelProvider: 'qwen' })

    expect(html).toContain('composer-model-button')
    expect(html).toContain('Qwen/Qwen3.7-Flash')
    expect(html).toContain('composer-model-provider')
    expect(html).toContain('>qwen</span>')
  })

  it('shows the active mode next to the model name', () => {
    const html = render({
      model: 'gpt-5.1',
      modelProvider: 'openai',
      modelMode: 'thinking',
    })

    expect(html).toContain('composer-model-mode')
    expect(html).toContain('>thinking</span>')
    expect(html).toContain(
      'Select model, current gpt-5.1 (thinking) from openai',
    )
  })

  it('omits the mode label when no mode is reported', () => {
    const html = render({ model: 'gpt-5.1', modelProvider: 'openai' })

    expect(html).not.toContain('composer-model-mode')
  })

  it('sits after the plus control in the field footer', () => {
    const html = render({
      model: 'hy4-flash',
      modelProvider: 'opencode-go',
      metadata: {
        schema: 1,
        generated_at: '2026-12-05T12:00:00.000Z',
        latency_ms: 1000,
        model: 'hy4-flash',
        provider: 'opencode-go',
      },
    })
    const footer = html.indexOf('composer-field-footer')
    const attach = html.indexOf('composer-attach-button')
    const metadata = html.indexOf('composer-metadata')
    const control = html.indexOf('composer-model-button')

    expect(attach).toBeGreaterThan(footer)
    expect(metadata).toBeGreaterThan(attach)
    expect(control).toBeGreaterThan(metadata)
  })

  it('shows a neutral label until a catalog is read', () => {
    const html = render()

    expect(html).toContain('composer-model-button')
    expect(html).toContain('Select model')
  })

  it('is hidden when the server lacks the catalog or no opener is provided', () => {
    expect(render({ modelSupported: false })).not.toContain('composer-model-button')
    expect(render({ onOpenModelPicker: undefined })).not.toContain(
      'composer-model-button',
    )
  })

  it('is disabled while generating, disconnected, or without a session', () => {
    expect(buttonMarkup(render({ modelDisabled: true }))).toContain('disabled')
    expect(buttonMarkup(render({ disabled: true }))).toContain('disabled')
  })

  it('opens the picker from the control', async () => {
    const onOpenModelPicker = vi.fn()
    container = document.createElement('div')
    document.body.append(container)
    root = createRoot(container)

    await act(async () => {
      root?.render(
        <Composer
          disabled={false}
          generating={false}
          onSend={send}
          onStop={stop}
          model="gpt-5.1"
          modelProvider="openai"
          onOpenModelPicker={onOpenModelPicker}
        />,
      )
    })

    await act(async () => {
      container
        ?.querySelector<HTMLButtonElement>('.composer-model-button')
        ?.click()
      await Promise.resolve()
    })

    expect(onOpenModelPicker).toHaveBeenCalledTimes(1)
  })
})
