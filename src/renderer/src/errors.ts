// Helpers for values that cross an untyped boundary (IPC rejections, event payloads).
// One place for the shape check and the error normalization the bridge and the UI share.

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/**
 * Normalizes anything thrown or rejected into an Error. A `{ message, code }` rejection
 * keeps its code so callers can branch on it (`busy`, `not-found`).
 */
export function toError(error: unknown): Error {
  if (error instanceof Error) return new Error(error.message)
  if (typeof error === 'string') return new Error(error)
  if (isRecord(error) && typeof error.message === 'string') {
    const converted = new Error(error.message)
    if (typeof error.code === 'string') {
      Object.assign(converted, { code: error.code })
    }
    return converted
  }
  return new Error('An unexpected error occurred.')
}

/** The message shown to the user for anything caught in the UI. */
export function messageOf(error: unknown): string {
  return toError(error).message
}
