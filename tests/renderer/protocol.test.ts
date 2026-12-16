import { describe, expect, expectTypeOf, it } from 'vitest'
import type { DownloadState } from 'hermes-app-common'
import {
  ALPN_PROTOCOL,
  HELLO_PROTOCOL_VERSION,
  type DownloadState as TransportDownloadState,
  type HelloFrame,
} from '@shared/protocol'

describe('transport protocol types', () => {
  it('exposes the ALPN-3 and hello protocol-4 constants', () => {
    expect(ALPN_PROTOCOL).toBe('iroh-channel/3')
    expect(HELLO_PROTOCOL_VERSION).toBe(4)
    expectTypeOf<HelloFrame>().toEqualTypeOf<{
      type: 'hello'
      protocol: 4
      features: string[]
      commands?: true
    }>()
  })

  it('extends the shared download state with its transfer path', () => {
    expectTypeOf<TransportDownloadState>().toMatchTypeOf<DownloadState>()

    const extended: TransportDownloadState = {
      id: 'file-1',
      toolCallId: 'call-1',
      name: 'release.zip',
      mime: 'application/zip',
      size: 4,
      bytes: 4,
      status: 'complete',
      path: 'direct',
    }
    const shared: DownloadState = extended

    expect(shared.status).toBe('complete')
    expect(extended.path).toBe('direct')
  })
})
