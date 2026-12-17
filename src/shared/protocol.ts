import type { DownloadState as SharedDownloadState, SlashCommand } from 'hermes-app-common'

// The transport half of the protocol: connection identity, the ALPN and hello
// handshake, and the frame fields only this transport populates. Everything
// else is the shared contract in `hermes-app-common`.

export interface ClientConfig {
  serverTicket: string | null
  serverNodeId: string | null
  relayUrl: string | null
}

/** ALPN bytes negotiated with the server (UTF-8 `iroh-channel/3`). */
export const ALPN_PROTOCOL = 'iroh-channel/3'

/** Hello probe protocol version (`{"type":"hello","protocol":4}`). */
export const HELLO_PROTOCOL_VERSION = 4

export interface HelloFrame {
  type: 'hello'
  protocol: typeof HELLO_PROTOCOL_VERSION
  features: string[]
  commands?: true
}

export interface HelloResponseFrame {
  type: 'hello'
  protocol: number
  features: string[]
  blobs_node_id?: string
  commands?: SlashCommand[]
}

export interface DownloadState extends SharedDownloadState {
  path?: 'direct' | 'relay'
}

export type DownloadMap = Record<string, DownloadState>
