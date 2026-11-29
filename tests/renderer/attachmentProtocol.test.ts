import { describe, expect, expectTypeOf, it } from 'vitest'
import type {
  AttachmentKind,
  AttachmentPayload,
  StoredAttachment,
  StoredMessage,
} from '@shared/protocol'

describe('attachment protocol types', () => {
  it('models stored metadata, prompt data, and optional snapshot attachments', () => {
    const kind: AttachmentKind = 'image'
    const stored: StoredAttachment = {
      id: 'image-1',
      kind,
      name: 'photo.png',
      mime: 'image/png',
      size: 4,
    }
    const payload: AttachmentPayload = { ...stored, data: 'aGVsbG8=' }
    const legacy: StoredMessage = {
      id: 'message-1',
      role: 'user',
      content: 'hello',
      createdAt: '2026-01-01T00:00:00.000Z',
      status: 'complete',
    }
    const message: StoredMessage = { ...legacy, attachments: [stored] }

    expectTypeOf<AttachmentKind>().toEqualTypeOf<'image' | 'file'>()
    expectTypeOf<StoredAttachment>().toEqualTypeOf<{
      id: string
      kind: AttachmentKind
      name: string
      mime: string
      size: number
    }>()
    const payloadShape: StoredAttachment & { data: string } = payload
    expect(message.attachments).toEqual([stored])
    expect(payloadShape.data).toBe('aGVsbG8=')
  })
})
