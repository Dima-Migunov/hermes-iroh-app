import { describe, expect, it } from 'vitest'
import {
  MAX_ATTACHMENT_BYTES,
  fileToAttachment,
  isValidAttachmentId,
} from '@renderer/attachments'

const bytes = (values: number[]): Uint8Array<ArrayBuffer> => new Uint8Array(values)

describe('fileToAttachment', () => {
  it('reads an image into base64 with a data preview', async () => {
    const file = new File([bytes([1, 2, 3, 4])], 'photo.png', { type: 'image/png' })

    const attachment = await fileToAttachment(file)

    expect(attachment.kind).toBe('image')
    expect(attachment.name).toBe('photo.png')
    expect(attachment.mime).toBe('image/png')
    expect(attachment.size).toBe(4)
    expect(attachment.data).toBe('AQIDBA==')
    expect(attachment.previewUrl).toBe('data:image/png;base64,AQIDBA==')
    expect(isValidAttachmentId(attachment.id)).toBe(true)
  })

  it.each(['image/png', 'image/jpeg', 'image/gif', 'image/webp'])(
    'classifies %s as an image',
    async (mime) => {
      const attachment = await fileToAttachment(
        new File([bytes([1])], 'photo', { type: mime }),
      )

      expect(attachment.kind).toBe('image')
      expect(attachment.previewUrl).toBe(`data:${mime};base64,AQ==`)
    },
  )

  it.each([
    ['application/pdf', 'document.pdf'],
    ['image/svg+xml', 'icon.svg'],
    ['text/plain', 'notes.txt'],
  ])('classifies %s as a file without a preview', async (mime, name) => {
    const attachment = await fileToAttachment(new File([bytes([1])], name, { type: mime }))

    expect(attachment.kind).toBe('file')
    expect(attachment.mime).toBe(mime)
    expect(attachment.name).toBe(name)
    expect(attachment.previewUrl).toBeUndefined()
  })

  it('rejects an empty file', async () => {
    await expect(
      fileToAttachment(new File([], 'empty.txt', { type: 'text/plain' })),
    ).rejects.toThrow(/empty/i)
  })

  it('rejects a file above the per-attachment byte limit', async () => {
    const oversized = new File(
      [new Uint8Array(MAX_ATTACHMENT_BYTES + 1)],
      'large.bin',
      { type: 'application/octet-stream' },
    )

    await expect(fileToAttachment(oversized)).rejects.toThrow(/10 MiB/)
  })

  it('generates a unique valid id for every attachment', async () => {
    const file = new File([bytes([1])], 'same.txt', { type: 'text/plain' })

    const [first, second] = await Promise.all([
      fileToAttachment(file),
      fileToAttachment(file),
    ])

    expect(first.id).not.toBe(second.id)
    expect(isValidAttachmentId(first.id)).toBe(true)
    expect(isValidAttachmentId(second.id)).toBe(true)
  })

  it('falls back for unsafe names and missing MIME types', async () => {
    const unsafeName = await fileToAttachment(
      new File([bytes([1])], '../escape.png', { type: 'image/png' }),
    )
    expect(unsafeName.name).toBe('image')

    const untypedFile = new File([bytes([1])], 'notes', { type: '' })
    expect(untypedFile.type).toBe('')
    const untyped = await fileToAttachment(untypedFile)
    expect(untyped.mime).toBe('application/octet-stream')
    expect(untyped.kind).toBe('file')
  })
})
