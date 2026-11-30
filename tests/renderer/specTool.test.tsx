import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import SpecTool from '@renderer/spec/SpecTool'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

let root: Root | null = null
let container: HTMLDivElement | null = null

function renderSpec(
  args: Record<string, unknown>,
  respond = vi.fn(async () => true),
  recordResult = vi.fn(),
): { respond: ReturnType<typeof vi.fn>; recordResult: ReturnType<typeof vi.fn> } {
  if (!root) {
    container = document.createElement('div')
    document.body.append(container)
    root = createRoot(container)
  }
  act(() => {
    root?.render(
      <SpecTool
        toolCallId="call-1"
        args={args}
        respond={respond}
        recordResult={recordResult}
      />,
    )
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

describe('render_spec', () => {
  it('renders a valid spec and returns a successful validation result once', async () => {
    const { respond, recordResult } = renderSpec({
      spec: {
        root: 'root',
        elements: {
          root: { type: 'Text', props: { value: 'Hello spec' } },
        },
      },
    })
    await act(async () => Promise.resolve())

    expect(container!.textContent).toContain('Hello spec')
    expect(respond).toHaveBeenCalledExactlyOnceWith(
      'call-1',
      'spec_validation',
      expect.objectContaining({ ok: true, issues: [] }),
    )
    expect(recordResult).toHaveBeenCalledExactlyOnceWith(
      'call-1',
      expect.objectContaining({ ok: true, issues: [] }),
    )
  })

  it('returns issue codes and paths for an invalid spec', async () => {
    const { respond } = renderSpec({
      spec: {
        root: 'root',
        elements: {
          root: { type: 'MissingComponent', props: {} },
        },
      },
    })
    await act(async () => Promise.resolve())

    const [, , payload] = respond.mock.calls[0] as [string, string, Record<string, unknown>]
    expect(payload.ok).toBe(false)
    expect(payload.issues).toEqual(
      expect.arrayContaining([expect.objectContaining({ code: 'unknown-type' })]),
    )
    expect(payload.feedback).toContain('MissingComponent')
  })

  it('applies JSON Patch operations before validating', async () => {
    const { respond } = renderSpec({
      patches: [
        { op: 'add', path: '/root', value: 'root' },
        {
          op: 'add',
          path: '/elements/root',
          value: { type: 'Text', props: { value: 'Patched' } },
        },
      ],
    })
    await act(async () => Promise.resolve())

    expect(container!.textContent).toContain('Patched')
    expect(respond).toHaveBeenCalledWith(
      'call-1',
      'spec_validation',
      expect.objectContaining({ ok: true, issues: [] }),
    )
  })

  it('reports a malformed patch without breaking the turn', async () => {
    const { respond } = renderSpec({ patches: 'not-json' })
    await act(async () => Promise.resolve())

    const [, , payload] = respond.mock.calls[0] as [string, string, Record<string, unknown>]
    expect(payload.ok).toBe(false)
    expect(payload.issues).toEqual(
      expect.arrayContaining([expect.objectContaining({ code: 'invalid-patch' })]),
    )
  })
  it('supports conditions, repeat, formulas, bindings, and setState events', async () => {
    const recordInteraction = vi.fn(async () => undefined)
    const respond = vi.fn(async () => true)
    if (!root) {
      container = document.createElement('div')
      document.body.append(container)
      root = createRoot(container)
    }
    act(() => {
      root?.render(
        <SpecTool
          toolCallId="call-1"
          args={{
            spec: {
              root: 'root',
              state: {
                show: true,
                count: 2,
                name: 'Ada',
                items: [{ label: 'A' }, { label: 'B' }],
              },
              elements: {
                root: { type: 'Col', children: ['total', 'items', 'name', 'bump'] },
                total: {
                  type: 'Text',
                  props: { value: { $calc: "'Total: ' + ${/count} * 2" } },
                  visible: { $state: '/show' },
                },
                items: {
                  type: 'Col',
                  children: ['item'],
                  repeat: { path: '/items' },
                },
                item: {
                  type: 'Text',
                  props: { value: { $template: 'Item ${$item/label}' } },
                },
                name: {
                  type: 'Input',
                  props: { label: 'Name', value: { $bindState: '/name' } },
                },
                bump: {
                  type: 'Button',
                  props: { label: 'Bump' },
                  on: {
                    press: {
                      action: 'setState',
                      params: { path: '/count', value: { $calc: '${/count} + 1' } },
                    },
                  },
                },
              },
            },
          }}
          respond={respond}
          recordResult={vi.fn()}
          recordInteraction={recordInteraction}
        />,
      )
    })
    await act(async () => Promise.resolve())

    expect(container!.textContent).toContain('Total: 4')
    expect(container!.textContent).toContain('Item A')
    expect(container!.textContent).toContain('Item B')
    const input = container!.querySelector<HTMLInputElement>('input')!
    expect(input.value).toBe('Ada')
    act(() => {
      container!.querySelector<HTMLButtonElement>('button[data-aui="button"]')!.click()
    })
    await act(async () => new Promise((resolve) => setTimeout(resolve, 300)))
    expect(container!.textContent).toMatch(/Total: [56]/)
    expect(container!.textContent).not.toContain('Total: 4')
    expect(recordInteraction).toHaveBeenCalled()
  })

  it('rejects an unknown host action during validation', async () => {
    const { respond } = renderSpec({
      spec: {
        root: 'root',
        elements: {
          root: {
            type: 'Button',
            props: { label: 'Go' },
            on: { press: { action: 'dangerous' } },
          },
        },
      },
    })
    await act(async () => Promise.resolve())

    const [, , payload] = respond.mock.calls[0] as [string, string, Record<string, unknown>]
    expect(payload.ok).toBe(false)
    expect(payload.issues).toEqual(
      expect.arrayContaining([expect.objectContaining({ code: 'unknown-action' })]),
    )
  })

})
