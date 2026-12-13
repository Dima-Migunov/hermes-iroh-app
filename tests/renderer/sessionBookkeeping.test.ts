import { describe, expect, it, vi } from 'vitest'
import { SessionBookkeeping } from '@renderer/state/sessionBookkeeping'

describe('session bookkeeping', () => {
  it('drops every entry for a deleted session', () => {
    const bookkeeping = new SessionBookkeeping()
    bookkeeping.nextFetch('session-a')
    bookkeeping.trackRequest('session-a', Promise.resolve())
    bookkeeping.markDeletedDuringBootstrap('session-a')
    expect(bookkeeping.size).toBe(3)

    bookkeeping.forget('session-a')

    expect(bookkeeping.size).toBe(0)
    expect(bookkeeping.fetchSequence('session-a')).toBeUndefined()
    expect(bookkeeping.requestFor('session-a')).toBeUndefined()
    expect(bookkeeping.wasDeletedDuringBootstrap('session-a')).toBe(false)
  })

  it('keeps a deleted session excluded until startup has merged its list', () => {
    const bookkeeping = new SessionBookkeeping()
    bookkeeping.markDeletedDuringBootstrap('session-a')
    expect(bookkeeping.wasDeletedDuringBootstrap('session-a')).toBe(true)

    bookkeeping.finishBootstrap()

    expect(bookkeeping.wasDeletedDuringBootstrap('session-a')).toBe(false)
    expect(bookkeeping.size).toBe(0)
  })

  it('stays bounded across 200 create/delete cycles', () => {
    const bookkeeping = new SessionBookkeeping()
    for (let index = 0; index < 200; index += 1) {
      const sessionId = `session-${index}`
      bookkeeping.nextFetch(sessionId)
      bookkeeping.trackRequest(sessionId, Promise.resolve())
      bookkeeping.forget(sessionId)
      expect(bookkeeping.size).toBe(0)
    }
  })

  it('releases only the request it joined', () => {
    const bookkeeping = new SessionBookkeeping()
    const first = Promise.resolve()
    const second = Promise.resolve()
    bookkeeping.trackRequest('session-a', second)
    bookkeeping.releaseRequest('session-a', first)
    expect(bookkeeping.requestFor('session-a')).toBe(second)

    const release = vi.fn()
    bookkeeping.releaseRequest('session-a', second)
    release()
    expect(bookkeeping.requestFor('session-a')).toBeUndefined()
  })
})
