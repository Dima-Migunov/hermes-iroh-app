import type { DownloadState, StoredFileRef, ToolCall } from '@shared/protocol'

export type DownloadMap = Record<string, DownloadState>

export interface FileActions {
  download(fileId: string): void
  pause(fileId: string): void
  resume(fileId: string): void
  cancel(fileId: string): void
  open(fileId: string): void
  saveAs(fileId: string): void
}

export function servedFileCaption(
  toolCalls: ToolCall[] | undefined,
  toolCallId: string,
): string | undefined {
  const call = toolCalls?.find((entry) => entry.id === toolCallId)
  const caption = call?.arguments?.caption
  if (typeof caption !== 'string') return undefined
  const trimmed = caption.trim()
  return trimmed.length > 0 ? trimmed : undefined
}

export function downloadPercent(file: StoredFileRef, download?: DownloadState): number {
  if (download?.status === 'complete') return 100
  if (!download || file.size <= 0) return 0
  return Math.min(100, Math.floor((download.bytes / file.size) * 100))
}
