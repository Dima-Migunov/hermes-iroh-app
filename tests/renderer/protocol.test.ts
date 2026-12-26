import { describe, expect, expectTypeOf, it } from 'vitest'
import type { DownloadState, PromptEvent } from 'hermes-app-common'
import {
  ALPN_PROTOCOL,
  FILE_UPLOAD_CHUNK_BYTES,
  HELLO_PROTOCOL_VERSION,
  MANAGED_FILE_MAX_BYTES,
  MANAGED_FILE_PATH_MAX_BYTES,
  MANAGED_FILES_FEATURE,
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

  it('exposes the managed-files feature name and bounds', () => {
    expect(MANAGED_FILES_FEATURE).toBe('managed-files')
    expect(MANAGED_FILE_PATH_MAX_BYTES).toBe(4096)
    expect(MANAGED_FILE_MAX_BYTES).toBe(100 * 1024 * 1024)
    expect(FILE_UPLOAD_CHUNK_BYTES).toBe(1024 * 1024)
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

  it('allows a bounded preview on file_ref prompt events', () => {
    const event: PromptEvent = {
      requestId: 'request-1',
      type: 'file_ref',
      sessionId: 'session-a',
      id: 'file-1',
      toolCallId: 'call-1',
      name: 'photo.png',
      mime: 'image/png',
      size: 2048,
      preview: '/9j/AA==',
    }
    expect(event.type).toBe('file_ref')
    if (event.type === 'file_ref') expect(event.preview).toBe('/9j/AA==')

    const legacy: PromptEvent = {
      requestId: 'request-2',
      type: 'file_ref',
      sessionId: 'session-a',
      id: 'file-2',
      toolCallId: 'call-2',
      name: 'report.txt',
      mime: 'text/plain',
      size: 11,
    }
    expect(legacy.type).toBe('file_ref')
    if (legacy.type === 'file_ref') expect(legacy.preview).toBeUndefined()
  })
})
