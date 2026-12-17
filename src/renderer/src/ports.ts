import type { SessionWorkspacePort, UpdaterPort } from 'hermes-app-common'
import { createGenerativeToolkit } from 'hermes-app-common'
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
