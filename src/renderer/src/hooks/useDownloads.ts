import { useCallback, type Dispatch } from 'react'
import type { DownloadState } from '@shared/protocol'
import { bridge } from '../bridge'
import { messageOf } from 'hermes-app-common'
import { clearDownloadPreviewCache } from '../previewCache'
import type { ChatAction } from '../state/chatReducer'

type ChatDispatch = Dispatch<ChatAction>

export interface Downloads {
  startDownload(fileId: string): Promise<void>
  pauseDownload(fileId: string): Promise<void>
  resumeDownload(fileId: string): Promise<void>
  cancelDownload(fileId: string): Promise<void>
  deleteDownload(fileId: string): Promise<void>
  openDownload(fileId: string): Promise<void>
  saveDownloadAs(fileId: string): Promise<void>
}

/** One command per download action; failures become a notice, state comes from events. */
export function useDownloads(dispatch: ChatDispatch): Downloads {
  const applyDownloadState = useCallback(
    async (work: Promise<DownloadState>): Promise<void> => {
      try {
        const download = await work
        dispatch({ type: 'download/state', download })
      } catch (error) {
        dispatch({ type: 'notice/add', notice: { level: 'warning', message: messageOf(error) } })
      }
    },
    [dispatch],
  )

  const startDownload = useCallback(
    (fileId: string) => applyDownloadState(bridge.startDownload(fileId)),
    [applyDownloadState],
  )
  const pauseDownload = useCallback(
    (fileId: string) => applyDownloadState(bridge.pauseDownload(fileId)),
    [applyDownloadState],
  )
  const resumeDownload = useCallback(
    (fileId: string) => applyDownloadState(bridge.resumeDownload(fileId)),
    [applyDownloadState],
  )
  const cancelDownload = useCallback(
    (fileId: string) => applyDownloadState(bridge.cancelDownload(fileId)),
    [applyDownloadState],
  )
  const deleteDownload = useCallback(
    (fileId: string) => {
      clearDownloadPreviewCache(fileId)
      return applyDownloadState(bridge.deleteDownload(fileId))
    },
    [applyDownloadState],
  )
  const openDownload = useCallback(async (fileId: string): Promise<void> => {
    try {
      await bridge.openDownload(fileId)
    } catch (error) {
      dispatch({ type: 'notice/add', notice: { level: 'warning', message: messageOf(error) } })
    }
  }, [dispatch])
  const saveDownloadAs = useCallback(async (fileId: string): Promise<void> => {
    try {
      await bridge.saveDownloadAs(fileId)
    } catch (error) {
      dispatch({ type: 'notice/add', notice: { level: 'warning', message: messageOf(error) } })
    }
  }, [dispatch])

  return {
    startDownload,
    pauseDownload,
    resumeDownload,
    cancelDownload,
    deleteDownload,
    openDownload,
    saveDownloadAs,
  }
}
