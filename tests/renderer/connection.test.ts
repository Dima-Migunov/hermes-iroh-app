import { describe, expect, it } from 'vitest'
import type { ConnectionStatus } from 'hermes-app-common'
import { connectionStatusLabel, formatWindowTitle } from '@renderer/connection'

describe('connectionStatusLabel', () => {
  it.each<[ConnectionStatus, string]>([
    [{ state: 'connected', rttMs: 42 }, 'Connected 42ms'],
    [{ state: 'connected' }, 'Connected'],
    [{ state: 'connected', rttMs: 0 }, 'Connected'],
    [{ state: 'connected', rttMs: 1.5 }, 'Connected'],
    [{ state: 'disconnected', rttMs: 42 }, 'Disconnected'],
    [{ state: 'connecting', rttMs: 42 }, 'Connecting…'],
    [{ state: 'error', rttMs: 42 }, 'Error'],
  ])('formats %j as %s', (status, expected) => {
    expect(connectionStatusLabel(status)).toBe(expected)
  })
})

describe('formatWindowTitle', () => {
  const version = '1.2.3'
  it.each([
    ['disconnected', `Hermes Iroh: ${version} - Disconnected`],
    ['connecting', `Hermes Iroh: ${version} - Connecting…`],
    ['connected', `Hermes Iroh: ${version} - Connected`],
    ['error', `Hermes Iroh: ${version} - Error`],
  ] as const)('formats the %s state', (state, expected) => {
    expect(formatWindowTitle(state, version)).toBe(expected)
  })
})
