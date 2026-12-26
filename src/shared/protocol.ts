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

/** Server hello feature gating managed-files stream operations. */
export const MANAGED_FILES_FEATURE = 'managed-files'

/** Mirrors the channel's managed-files bounds for renderer-side validation. */
export const MANAGED_FILE_PATH_MAX_BYTES = 4096
export const MANAGED_FILE_MAX_BYTES = 100 * 1024 * 1024
export const FILE_UPLOAD_CHUNK_BYTES = 1024 * 1024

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
