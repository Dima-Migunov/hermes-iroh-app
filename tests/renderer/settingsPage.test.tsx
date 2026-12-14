import { act, type ReactElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it } from 'vitest'
import type { ConnectionStatus } from 'hermes-app-common'
import type { ClientConfig } from '@shared/protocol'
import { SettingsPage } from '@renderer/components/SettingsPage'
import { setPreference } from 'hermes-app-common'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const noop = async (): Promise<void> => undefined

const config: ClientConfig = {
  serverTicket: 'ticket-abc',
  serverNodeId: 'node-xyz',
  relayUrl: 'https://relay.example',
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
  setPreference('system')
  localStorage.clear()
})

function page(status: ConnectionStatus = { state: 'disconnected' }): ReactElement {
  return (
    <SettingsPage
      identityNodeId="client-node-id"
      config={config}
      status={status}
      onSaveConnect={saveConfig}
      onCopy={noop}
      onBack={() => undefined}
    />
  )
}

function render(status: ConnectionStatus = { state: 'disconnected' }): string {
  return renderToStaticMarkup(page(status))
}

describe('SettingsPage', () => {
  it('exposes every connection control', () => {
    const html = render()

    expect(html).toContain('>Settings</h2>')
    expect(html).toContain('>Back</button>')
    expect(html).toContain('id="server-ticket"')
    expect(html).toContain('id="server-node-id"')
    expect(html).toContain('id="relay-url"')
    expect(html).toContain('client-node-id')
    expect(html).toContain('>Copy NodeId</button>')
    expect(html).toContain('status-dot--disconnected')
    expect(html).toContain('Save &amp; connect')
  })

  it('shows the connection state and status message', () => {
    const html = render({ state: 'error', message: 'Handshake failed' })

    expect(html).toContain('status-dot--error')
    expect(html).toContain('>Error</span>')
    expect(html).toContain('Handshake failed')
  })

  it('shows RTT only on a connected status', () => {
    const connected = render({ state: 'connected', rttMs: 42 })
    expect(connected).toContain('>Connected 42ms</span>')

    const withoutRtt = render({ state: 'connected' })
    expect(withoutRtt).toContain('>Connected</span>')

    const error = render({ state: 'error', message: 'Handshake failed', rttMs: 42 })
    expect(error).toContain('>Error</span>')
    expect(error).not.toContain('42ms')
  })
})

describe('SettingsPage appearance', () => {
  it('offers all three theme options with System selected by default', () => {
    const html = render()

    expect(html).toContain('role="radiogroup"')
    expect(html).toContain('aria-labelledby="appearance-heading"')
    expect(html).toContain('>Appearance</h2>')
    expect(html).toContain('appearance-options')
    expect(html).toContain('appearance-option--selected')
    expect(html).toContain('appearance-preview--system')
    expect(html).toContain('appearance-preview--light')
    expect(html).toContain('appearance-preview--dark')
    for (const [value, label] of [
      ['system', 'System'],
      ['light', 'Light'],
      ['dark', 'Dark'],
    ]) {
      expect(html).toContain(`value="${value}"`)
      expect(html).toContain(`${label}<svg`)
    }
    expect(html).toMatch(/<input[^>]*checked=""[^>]*value="system"/)
  })

  it('selects the stored preference and applies a click immediately', async () => {
    setPreference('dark')
    container = document.createElement('div')
    document.body.append(container)
    root = createRoot(container)
    await act(async () => {
      root?.render(page())
    })

    const radio = (value: string): HTMLInputElement => {
      const input = container?.querySelector<HTMLInputElement>(`input[value="${value}"]`)
      expect(input, `radio ${value}`).not.toBeNull()
      return input as HTMLInputElement
    }

    expect(radio('dark').checked).toBe(true)
    expect(radio('system').checked).toBe(false)

    act(() => radio('light').click())

    expect(radio('light').checked).toBe(true)
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(localStorage.getItem('hermes.theme')).toBe('light')
  })
})
