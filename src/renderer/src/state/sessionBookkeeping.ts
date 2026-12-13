/**
 * Per-session bookkeeping for the chat controller: model-catalog fetch ordering, the
 * in-flight catalog request, and the sessions deleted while startup was loading.
 * Keeping it in one object gives the pruning a single owner and a testable size.
 */
export class SessionBookkeeping {
  private readonly fetchSeq = new Map<string, number>()
  private readonly catalogRequests = new Map<string, Promise<void>>()
  private readonly deletedDuringBootstrap = new Set<string>()

  nextFetch(sessionId: string): number {
    const sequence = (this.fetchSeq.get(sessionId) ?? 0) + 1
    this.fetchSeq.set(sessionId, sequence)
    return sequence
  }

  fetchSequence(sessionId: string): number | undefined {
    return this.fetchSeq.get(sessionId)
  }

  requestFor(sessionId: string): Promise<void> | undefined {
    return this.catalogRequests.get(sessionId)
  }

  trackRequest(sessionId: string, request: Promise<void>): void {
    this.catalogRequests.set(sessionId, request)
  }

  releaseRequest(sessionId: string, request: Promise<void>): void {
    if (this.catalogRequests.get(sessionId) === request) {
      this.catalogRequests.delete(sessionId)
    }
  }

  markDeletedDuringBootstrap(sessionId: string): void {
    this.deletedDuringBootstrap.add(sessionId)
  }

  wasDeletedDuringBootstrap(sessionId: string): boolean {
    return this.deletedDuringBootstrap.has(sessionId)
  }

  /** Startup has merged its session list, so the guard is no longer needed. */
  finishBootstrap(): void {
    this.deletedDuringBootstrap.clear()
  }

  /** Drops every entry for a deleted session so nothing outlives it. */
  forget(sessionId: string): void {
    this.fetchSeq.delete(sessionId)
    this.catalogRequests.delete(sessionId)
    this.deletedDuringBootstrap.delete(sessionId)
  }

  get size(): number {
    return this.fetchSeq.size + this.catalogRequests.size + this.deletedDuringBootstrap.size
  }
}
