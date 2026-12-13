// Preview data caches live next to the state they serve, not in a component module.
// Units are UTF-16 code units (a `string`'s `.length`), which is what the cache measures.

const PREVIEW_CACHE_UNITS = 32 * 1024 * 1024

class BoundedPreviewCache {
  private entries = new Map<string, string>()
  private units = 0

  get size(): number {
    return this.entries.size
  }

  get(key: string): string | undefined {
    const value = this.entries.get(key)
    if (value === undefined) return undefined
    // Refresh recency so the oldest entry is the one evicted.
    this.entries.delete(key)
    this.entries.set(key, value)
    return value
  }

  set(key: string, value: string): void {
    if (value.length > PREVIEW_CACHE_UNITS) return
    const existing = this.entries.get(key)
    if (existing !== undefined) {
      this.units -= existing.length
      this.entries.delete(key)
    }
    this.entries.set(key, value)
    this.units += value.length
    while (this.units > PREVIEW_CACHE_UNITS) {
      const oldest = this.entries.entries().next().value
      if (!oldest) break
      this.entries.delete(oldest[0])
      this.units -= oldest[1].length
    }
  }

  delete(key: string): void {
    const existing = this.entries.get(key)
    if (existing === undefined) return
    this.entries.delete(key)
    this.units -= existing.length
  }

  clear(prefix?: string): void {
    if (prefix === undefined) {
      this.entries.clear()
      this.units = 0
      return
    }
    for (const key of [...this.entries.keys()]) {
      if (key.startsWith(prefix)) this.delete(key)
    }
  }
}

export const attachmentPreviewCache = new BoundedPreviewCache()
export const downloadPreviewCache = new BoundedPreviewCache()

export function clearAttachmentPreviewCache(sessionId?: string): void {
  attachmentPreviewCache.clear(sessionId ? `${sessionId}:` : undefined)
}

export function clearDownloadPreviewCache(fileId?: string): void {
  if (fileId) downloadPreviewCache.delete(fileId)
  else downloadPreviewCache.clear()
}
