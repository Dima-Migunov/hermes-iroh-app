import { MAX_CACHED_TRANSCRIPTS } from './state/chatReducer'

/**
 * Workspaces stay mounted for the active session plus the recently visited ones, matching
 * the transcript cache instead of keeping every visited session alive for the process.
 */
export const MAX_MOUNTED_WORKSPACES = MAX_CACHED_TRANSCRIPTS + 1

/** Promotes a session to the front of the pool and drops the least recently visited. */
export function promotedWorkspaces(
  current: readonly string[],
  sessionId: string,
): string[] {
  return [sessionId, ...current.filter((id) => id !== sessionId)].slice(
    0,
    MAX_MOUNTED_WORKSPACES,
  )
}
