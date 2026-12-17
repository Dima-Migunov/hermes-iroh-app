import { describe, expect, it } from 'vitest'
import type { ConnectionState } from 'hermes-app-common'
import { connectionLabel } from 'hermes-app-common'
import { formatWindowTitle } from '@renderer/connection'

describe('formatWindowTitle', () => {
  const version = '1.2.3'
  it.each([
    ['disconnected', `Hermes Iroh: ${version} - Disconnected`],
    ['connecting', `Hermes Iroh: ${version} - Connecting…`],
    ['connected', `Hermes Iroh: ${version} - Connected`],
    ['error', `Hermes Iroh: ${version} - Error`],
  ] as const)('formats the %s state', (state, expected) => {
    expect(formatWindowTitle(state as ConnectionState, version)).toBe(expected)
  })

  it('labels every connection state', () => {
    for (const state of ['disconnected', 'connecting', 'connected', 'error'] as const) {
      expect(connectionLabel(state)).toBeTruthy()
    }
  })
})
