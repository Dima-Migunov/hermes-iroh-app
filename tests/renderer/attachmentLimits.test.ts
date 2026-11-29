import { describe, expect, it } from 'vitest'
import {
  MAX_ATTACHMENT_BYTES,
  MAX_ATTACHMENT_COUNT,
  MAX_ATTACHMENT_ID_LENGTH,
  MAX_ATTACHMENT_MIME_LENGTH,
  MAX_ATTACHMENT_NAME_LENGTH,
  MAX_TOTAL_ATTACHMENT_BYTES,
  isSafeAttachmentName,
  isValidAttachmentCount,
  isValidAttachmentId,
  isValidAttachmentMime,
  isValidAttachmentSize,
  isValidTotalAttachmentSize,
} from '@renderer/attachments'

const MIB = 1024 * 1024

describe('attachment limits', () => {
  it('defines the shared count and byte boundaries', () => {
    expect(MAX_ATTACHMENT_COUNT).toBe(10)
    expect(MAX_ATTACHMENT_BYTES).toBe(10 * MIB)
    expect(MAX_TOTAL_ATTACHMENT_BYTES).toBe(25 * MIB)
    expect(isValidAttachmentCount(10)).toBe(true)
    expect(isValidAttachmentCount(11)).toBe(false)
    expect(isValidAttachmentSize(10 * MIB)).toBe(true)
    expect(isValidAttachmentSize(10 * MIB + 1)).toBe(false)
    expect(isValidAttachmentSize(0)).toBe(false)
    expect(isValidTotalAttachmentSize(25 * MIB)).toBe(true)
    expect(isValidTotalAttachmentSize(25 * MIB + 1)).toBe(false)
  })

  it('accepts only bounded ascii attachment ids', () => {
    expect(MAX_ATTACHMENT_ID_LENGTH).toBe(64)
    expect(isValidAttachmentId('a'.repeat(64))).toBe(true)
    expect(isValidAttachmentId('a'.repeat(65))).toBe(false)
    expect(isValidAttachmentId('A0_-')).toBe(true)
    expect(isValidAttachmentId('')).toBe(false)
    expect(isValidAttachmentId('../escape')).toBe(false)
  })

  it('accepts display-only basenames at the character boundary', () => {
    expect(MAX_ATTACHMENT_NAME_LENGTH).toBe(255)
    expect(isSafeAttachmentName('a'.repeat(255))).toBe(true)
    expect(isSafeAttachmentName('a'.repeat(256))).toBe(false)
    expect(isSafeAttachmentName('photo.png')).toBe(true)
    expect(isSafeAttachmentName('')).toBe(false)
    expect(isSafeAttachmentName('.')).toBe(false)
    expect(isSafeAttachmentName('..')).toBe(false)
    expect(isSafeAttachmentName('folder/photo.png')).toBe(false)
    expect(isSafeAttachmentName('folder\\photo.png')).toBe(false)
    expect(isSafeAttachmentName('photo\u0000.png')).toBe(false)
  })

  it('accepts nonempty mime types at the character boundary', () => {
    expect(MAX_ATTACHMENT_MIME_LENGTH).toBe(255)
    expect(isValidAttachmentMime('a'.repeat(255))).toBe(true)
    expect(isValidAttachmentMime('a'.repeat(256))).toBe(false)
    expect(isValidAttachmentMime('')).toBe(false)
    expect(isValidAttachmentMime('image/png')).toBe(true)
  })
})
