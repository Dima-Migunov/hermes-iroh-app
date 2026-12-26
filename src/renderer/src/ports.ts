import type { FilesPort, SessionWorkspacePort, UpdaterPort } from 'hermes-app-common'
import { createGenerativeToolkit } from 'hermes-app-common'
import { FILE_UPLOAD_CHUNK_BYTES } from '@shared/protocol'
import { bridge } from './bridge'
import { createChatModelAdapter } from './chatModelAdapter'

/** The transport slice the shared session workspace and update notice run on. */
export const workspacePort: SessionWorkspacePort = {
  createChatModel: (sessionId, hooks) => createChatModelAdapter(bridge, sessionId, hooks),
  createToolkit: createGenerativeToolkit,
  respondToPrompt: (request) => bridge.respondToPrompt(request),
  attachmentRead: bridge.attachmentRead,
  attachmentSupported: () => bridge.attachmentSupported(),
  serverCommands: () => bridge.serverCommands(),
  readClipboardImage: () => bridge.clipboardReadImage(),
  promptHistory: () => bridge.promptHistory(),
}

export const updaterPort: UpdaterPort = {
  onUpdaterState: (handler) => bridge.onUpdaterState(handler),
  checkForUpdate: () => bridge.checkForUpdate(),
  installUpdate: () => bridge.installUpdate(),
  restartForUpdate: () => bridge.restartForUpdate(),
  openReleasePage: () => bridge.openReleasePage(),
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = ''
  const chunk = 0x8000
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + chunk))
  }
  return btoa(binary)
}

export const filesPort: FilesPort = {
  list: (path) => bridge.filesList(path),
  createDirectory: async (path) => {
    await bridge.filesCreateDirectory(path)
  },
  deleteEntry: async (path, isDirectory) => {
    await bridge.filesDelete(path, isDirectory)
  },
  downloadFile: (path) => bridge.filesDownload(path),
  uploadFile: async (targetPath, file) => {
    const uploadId = await bridge.filesUploadBegin(targetPath, file.size)
    try {
      for (let offset = 0; offset < file.size; offset += FILE_UPLOAD_CHUNK_BYTES) {
        const slice = file.slice(offset, Math.min(offset + FILE_UPLOAD_CHUNK_BYTES, file.size))
        const bytes = new Uint8Array(await slice.arrayBuffer())
        await bridge.filesUploadChunk(uploadId, bytesToBase64(bytes))
      }
      await bridge.filesUploadFinish(uploadId)
    } catch (error) {
      await bridge.filesUploadCancel(uploadId).catch(() => undefined)
      throw error
    }
  },
}
