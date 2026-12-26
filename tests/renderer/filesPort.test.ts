import { beforeEach, describe, expect, it, vi } from 'vitest'
import { filesPort } from '@renderer/ports'

const api = vi.hoisted(() => ({
  filesList: vi.fn(),
  filesCreateDirectory: vi.fn(),
  filesDelete: vi.fn(),
  filesDownload: vi.fn(),
  filesUploadBegin: vi.fn(),
  filesUploadChunk: vi.fn(),
  filesUploadFinish: vi.fn(),
  filesUploadCancel: vi.fn(),
}))

vi.mock('@renderer/bridge', () => ({ bridge: api }))

const uploadId = '11111111-1111-4111-8111-111111111111'
const entry = {
  name: 'new.bin',
  path: '/home/user/new.bin',
  isDirectory: false,
  size: 1024 * 1024 + 3,
  mtime: null,
  mimeType: null,
}

function decodeBase64(data: string): Uint8Array {
  const binary = atob(data)
  return Uint8Array.from(binary, (character) => character.charCodeAt(0))
}

beforeEach(() => {
  vi.clearAllMocks()
  api.filesUploadBegin.mockResolvedValue(uploadId)
  api.filesUploadChunk.mockResolvedValue(undefined)
  api.filesUploadFinish.mockResolvedValue(entry)
  api.filesUploadCancel.mockResolvedValue(undefined)
})

describe('filesPort', () => {
  it('maps listing, directory, deletion, and download calls to the bridge', async () => {
    api.filesList.mockResolvedValue({
      path: '/home/user',
      parent: null,
      canChangePath: true,
      roots: [{ label: 'Home', path: '/home/user' }],
      entries: [],
    })
    api.filesCreateDirectory.mockResolvedValue(entry)
    api.filesDelete.mockResolvedValue(undefined)
    api.filesDownload.mockResolvedValue('/home/user/Downloads/a.txt')

    await expect(filesPort.list()).resolves.toMatchObject({ path: '/home/user' })
    await filesPort.createDirectory('/home/user/new')
    await filesPort.deleteEntry('/home/user/new', true)
    await expect(filesPort.downloadFile('/home/user/a.txt')).resolves.toBe(
      '/home/user/Downloads/a.txt',
    )

    expect(api.filesList).toHaveBeenCalledWith(undefined)
    expect(api.filesCreateDirectory).toHaveBeenCalledWith('/home/user/new')
    expect(api.filesDelete).toHaveBeenCalledWith('/home/user/new', true)
    expect(api.filesDownload).toHaveBeenCalledWith('/home/user/a.txt')
  })

  it('uploads sequentially in 1 MiB base64 chunks and finishes', async () => {
    const file = new File([new Uint8Array(1024 * 1024 + 3).fill(7)], 'big.bin')
    let releaseFirst: () => void = () => {}
    const firstChunk = new Promise<void>((resolve) => {
      releaseFirst = resolve
    })
    api.filesUploadChunk.mockImplementationOnce(async () => {
      await firstChunk
    })

    const all = filesPort.uploadFile('/home/user/big.bin', file)
    for (let index = 0; index < 20 && api.filesUploadChunk.mock.calls.length === 0; index += 1) {
      await new Promise((resolve) => setTimeout(resolve, 0))
    }

    expect(api.filesUploadBegin).toHaveBeenCalledWith('/home/user/big.bin', 1024 * 1024 + 3)
    expect(api.filesUploadChunk).toHaveBeenCalledTimes(1)
    const firstData = api.filesUploadChunk.mock.calls[0][1] as string
    expect(decodeBase64(firstData).length).toBe(1024 * 1024)
    expect(decodeBase64(firstData)[0]).toBe(7)

    releaseFirst()
    await all

    expect(api.filesUploadChunk).toHaveBeenCalledTimes(2)
    const secondData = api.filesUploadChunk.mock.calls[1][1] as string
    expect(decodeBase64(secondData)).toEqual(new Uint8Array(3).fill(7))
    expect(api.filesUploadChunk.mock.calls.map((call) => call[0])).toEqual([uploadId, uploadId])
    expect(api.filesUploadFinish).toHaveBeenCalledWith(uploadId)
    expect(api.filesUploadCancel).not.toHaveBeenCalled()
  })

  it('cancels the upload session when a chunk or finish fails', async () => {
    api.filesUploadChunk.mockRejectedValueOnce(new Error('chunk failed'))
    const file = new File([new Uint8Array(8).fill(1)], 'a.bin')
    await expect(filesPort.uploadFile('/home/user/a.bin', file)).rejects.toThrow('chunk failed')
    expect(api.filesUploadCancel).toHaveBeenCalledWith(uploadId)
    expect(api.filesUploadFinish).not.toHaveBeenCalled()

    api.filesUploadCancel.mockClear()
    api.filesUploadFinish.mockRejectedValueOnce(new Error('finish failed'))
    await expect(filesPort.uploadFile('/home/user/a.bin', file)).rejects.toThrow('finish failed')
    expect(api.filesUploadCancel).toHaveBeenCalledWith(uploadId)
  })

  it('preserves the original error when cancellation also fails', async () => {
    api.filesUploadChunk.mockRejectedValueOnce(new Error('network gone'))
    api.filesUploadCancel.mockRejectedValueOnce(new Error('cancel failed'))
    const file = new File([new Uint8Array(4)], 'a.bin')
    await expect(filesPort.uploadFile('/a', file)).rejects.toThrow('network gone')
  })
})
