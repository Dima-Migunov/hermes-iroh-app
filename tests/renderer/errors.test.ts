import { describe, expect, it } from 'vitest'
import { isRecord, messageOf, toError } from '@renderer/errors'

describe('error helpers', () => {
  it('keeps the message of an Error and of a string', () => {
    expect(messageOf(new Error('boom'))).toBe('boom')
    expect(messageOf('plain failure')).toBe('plain failure')
    expect(toError(new Error('boom')).message).toBe('boom')
    expect(toError('plain failure').message).toBe('plain failure')
  })

  it('keeps the code of a { message, code } rejection', () => {
    const converted = toError({ message: 'Session is busy.', code: 'busy' })
    expect(converted.message).toBe('Session is busy.')
    expect((converted as Error & { code?: string }).code).toBe('busy')
    expect(messageOf({ message: 'Session is busy.', code: 'busy' })).toBe('Session is busy.')
  })

  it('falls back for values without a message', () => {
    for (const value of [null, undefined, 42, [], {}, { message: 5 }]) {
      expect(messageOf(value)).toBe('An unexpected error occurred.')
      expect(toError(value).message).toBe('An unexpected error occurred.')
    }
  })

  it('recognizes plain objects only as records', () => {
    expect(isRecord({})).toBe(true)
    expect(isRecord([])).toBe(false)
    expect(isRecord(null)).toBe(false)
    expect(isRecord('text')).toBe(false)
  })
})
