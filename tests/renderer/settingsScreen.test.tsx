import { act, type ReactElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it } from 'vitest'
import type { ConnectionStatus } from 'hermes-app-common'
import type { ClientConfig } from '@shared/protocol'
import { SettingsScreen } from '@renderer/components/SettingsScreen'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const noop = async (): Promise<void> => undefined

const configured: ClientConfig = {
  serverTicket: 'ticket-abc',
  serverNodeId: 'node-xyz',
  relayUrl: 'https://relay.example',
}

const unconfigured: ClientConfig = {
  serverTicket: null,
  serverNodeId: null,
  relayUrl: null,
}

async function saveConfig(value: ClientConfig): Promise<ClientConfig> {
  return value
}

let root: Root | null = null
let container: HTMLDivElement | null = null

afterEach(() => {
  act(() => root?.unmount())
  container?.remove()
  root = null
  container = null
})

function screen(
  status: ConnectionStatus = { state: 'disconnected' },
  config: ClientConfig = unconfigured,
): ReactElement {
  return (
    <SettingsScreen
      identity="client-node-id"
      config={config}
      status={status}
      onSaveConnect={saveConfig}
      onCopy={noop}
      onBack={() => undefined}
    />
  )
}

function markup(
  status: ConnectionStatus = { state: 'disconnected' },
  config: ClientConfig = unconfigured,
): string {
  return renderToStaticMarkup(screen(status, config))
}

describe('SettingsScreen', () => {
  it('exposes every connection control when no ticket is saved', () => {
    const html = markup()

    expect(html).toContain('>Settings</h2>')
    expect(html).toContain('id="server-ticket"')
    expect(html).toContain('id="server-node-id"')
    expect(html).toContain('id="relay-url"')
    expect(html).toContain('client-node-id')
    expect(html).toContain('>Copy NodeId</button>')
    expect(html).toContain('Save &amp; connect')
  })

  it('shows the connection state in the Connection block header', () => {
    const html = markup({ state: 'error', message: 'Handshake failed' })

    expect(html).toContain('status-dot--error')
    expect(html).toContain('>Error</span>')
    expect(html).toContain('Handshake failed')
  })

  it('starts collapsed with a saved ticket while the status stays visible', () => {
    const html = markup({ state: 'connected', rttMs: 42 }, configured)

    expect(html).toContain('hidden=""')
    expect(html).toContain('>Connected 42ms</span>')
    expect(html).toContain('id="server-ticket"')
  })

  it('toggles the block from the header and keeps the fields mounted', async () => {
    container = document.createElement('div')
    document.body.append(container)
    root = createRoot(container)
    await act(async () => {
      root?.render(screen({ state: 'disconnected' }, configured))
    })

    const toggle = container.querySelector<HTMLButtonElement>('.panel-toggle')
    expect(toggle?.getAttribute('aria-expanded')).toBe('false')

    await act(async () => {
      toggle?.click()
    })

    expect(toggle?.getAttribute('aria-expanded')).toBe('true')
    expect(container.querySelector('#connection-panel-content')?.hasAttribute('hidden')).toBe(
      false,
    )
    expect(
      container.querySelector<HTMLInputElement>('input#server-ticket')?.value,
    ).toBe('ticket-abc')
  })
})
