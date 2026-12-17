import { connectionLabel } from 'hermes-app-common'

export function formatWindowTitle(state: Parameters<typeof connectionLabel>[0], version: string): string {
  return `Hermes Iroh: ${version} - ${connectionLabel(state)}`
}
