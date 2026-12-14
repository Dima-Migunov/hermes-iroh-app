import type { DownloadState as SharedDownloadState, SlashCommand } from 'hermes-app-common'

// The transport half of the protocol: connection identity, the ALPN and hello
// handshake, and the frame fields only this transport populates. Everything
// else is the shared contract in `hermes-app-common`.

export interface ClientConfig {
  serverTicket: string | null
  serverNodeId: string | null
  relayUrl: string | null
}

/** ALPN bytes negotiated with the server (UTF-8 `iroh-channel/2`). */
export const ALPN_PROTOCOL = 'iroh-channel/2'

/** Hello probe protocol version (`{"type":"hello","protocol":3}`). */
export const HELLO_PROTOCOL_VERSION = 3

export interface HelloFrame {
  type: 'hello'
  protocol: typeof HELLO_PROTOCOL_VERSION
  commands?: true
}

export interface HelloResponseFrame {
  type: 'hello'
  protocol: number
  features: string[]
  commands?: SlashCommand[]
}

export interface DownloadState extends SharedDownloadState {
  path?: 'direct' | 'relay'
}
