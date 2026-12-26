import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { getVersion } from '@tauri-apps/api/app'
import type {
  DownloadState,
  FileActions,
  PendingAttachment,
  PreservedComposerDraft,
  StoredMessage,
} from 'hermes-app-common'
import { CommandPalette } from 'hermes-app-common'
import { FilesPage } from 'hermes-app-common'
import { ModelPicker } from 'hermes-app-common'
import { SessionWorkspace } from 'hermes-app-common'
import { Sidebar } from 'hermes-app-common'
import { UpdateNotice } from 'hermes-app-common'
import { useChatController } from 'hermes-app-common'
import { useVisitedSessions } from 'hermes-app-common'
import { SettingsScreen } from './components/SettingsScreen'
import { Button } from 'hermes-app-common'
import { formatWindowTitle } from './connection'
import { bridge } from './bridge'
import { isMobileRuntime } from './runtime'
import { useMediaQuery } from 'hermes-app-common'
import { useSidebarState } from 'hermes-app-common'
import { filesPort, updaterPort, workspacePort } from './ports'
import type { DownloadState as AppDownloadState } from '@shared/protocol'

const APP_NAME = 'Hermes Agent Iroh'

/** This app's download states carry the transport path; the badge is app-side. */
function renderDownloadPathNote(download: DownloadState): ReactNode {
  const path = (download as AppDownloadState).path
  return path ? <span>{path === 'direct' ? 'Direct' : 'Relay'}</span> : null
}

type ActiveView = 'chat' | 'files' | 'settings'
type FocusTarget = 'toggle' | 'composer' | 'settings' | 'files'

const COMPACT_BREAKPOINT = '(max-width: 720px)'
const NO_MESSAGES: StoredMessage[] = []

export default function App() {
  const chat = useChatController(bridge)
  const { state } = chat
  const {
    startDownload,
    pauseDownload,
    resumeDownload,
    cancelDownload,
    deleteDownload,
    openDownload,
    saveDownloadAs,
    preserveComposer,
  } = chat
  const [workingSessionIds, setWorkingSessionIds] = useState<ReadonlySet<string>>(() => new Set())

  const fileActions = useMemo<FileActions>(
    () => ({
      download: (fileId) => {
        void startDownload(fileId)
      },
      pause: (fileId) => {
        void pauseDownload(fileId)
      },
      resume: (fileId) => {
        void resumeDownload(fileId)
      },
      cancel: (fileId) => {
        void cancelDownload(fileId)
      },
      delete: (fileId) => {
        void deleteDownload(fileId)
      },
      open: (fileId) => {
        void openDownload(fileId)
      },
      saveAs: (fileId) => {
        void saveDownloadAs(fileId)
      },
      preview: (fileId) => bridge.previewDownload(fileId),
    }),
    [cancelDownload, deleteDownload, openDownload, pauseDownload, resumeDownload, saveDownloadAs, startDownload],
  )

  const handlePreserve = useCallback(
    (
      sessionId: string,
      draft: string,
      attachments: PendingAttachment[],
      queued: PreservedComposerDraft[],
    ) => {
      preserveComposer(sessionId, draft, attachments, queued)
    },
    [preserveComposer],
  )

  const handleWorkingChange = useCallback((sessionId: string, working: boolean): void => {
    setWorkingSessionIds((current) => {
      if (current.has(sessionId) === working) return current
      const next = new Set(current)
      if (working) next.add(sessionId)
      else next.delete(sessionId)
      return next
    })
  }, [])

  const handleSelectModelMode = useCallback(
    (
      targetSessionId: string,
      model: string,
      provider: string,
      mode: string,
    ): void => {
      void chat.selectModel(targetSessionId, model, provider, mode)
    },
    [chat.selectModel],
  )

  const [activeView, setActiveView] = useState<ActiveView>('chat')
  const [version, setVersion] = useState<string | null>(() =>
    isMobileRuntime() && typeof __APP_VERSION__ !== 'undefined' ? __APP_VERSION__ : null,
  )
  const [paletteOpen, setPaletteOpen] = useState(false)
  const paletteSupported = useMemo(() => !isMobileRuntime(), [])
  const compact = useMediaQuery(COMPACT_BREAKPOINT)
  const pickerCatalog = state.modelPicker.sessionId
    ? state.modelCatalogs[state.modelPicker.sessionId] ?? null
    : null
  const sidebar = useSidebarState(compact)
  const settingsButtonRef = useRef<HTMLButtonElement>(null)
  const settingsHeadingRef = useRef<HTMLHeadingElement>(null)
  const filesHeadingRef = useRef<HTMLHeadingElement>(null)
  const sidebarToggleRef = useRef<HTMLButtonElement>(null)
  const composerInputRef = useRef<HTMLTextAreaElement>(null)
  const returnFocusToSettingsRef = useRef(false)
  const focusIntentRef = useRef<FocusTarget | null>(null)
  const [focusRequest, setFocusRequest] = useState(0)
  const wasExpandedRef = useRef(sidebar.expanded)

  const existingSessionIds = useMemo(
    () => new Set(state.sessions.map((session) => session.id)),
    [state.sessions],
  )
  const workspaceIds = useVisitedSessions(state.activeSessionId, existingSessionIds)

  const requestFocus = useCallback((target: FocusTarget): void => {
    focusIntentRef.current = target
    setFocusRequest((request) => request + 1)
  }, [])

  useEffect(() => {
    // The Android app plugin's version getter uses Wry's main pipe, which can abort the
    // process when the UI thread is busy (wry#1903). The title is desktop-only anyway.
    if (isMobileRuntime()) return
    let active = true
    void getVersion()
      .then((value) => {
        if (active) setVersion(value)
      })
      .catch(() => {})
    return () => {
      active = false
    }
  }, [])

  useEffect(() => {
    if (!version) return
    document.title = formatWindowTitle(state.connection.state, version)
  }, [state.connection.state, version])

  useEffect(() => {
    if (!paletteSupported) return
    const handleKeyDown = (event: globalThis.KeyboardEvent): void => {
      if (event.altKey || event.shiftKey) return
      if (!(event.ctrlKey || event.metaKey)) return
      if (event.key.toLowerCase() !== 'k') return
      event.preventDefault()
      setPaletteOpen((open) => !open)
    }
    window.addEventListener('keydown', handleKeyDown)
    return () => window.removeEventListener('keydown', handleKeyDown)
  }, [paletteSupported])

  useEffect(() => {
    if (activeView === 'settings' || !returnFocusToSettingsRef.current) return
    returnFocusToSettingsRef.current = false
    settingsButtonRef.current?.focus()
  }, [activeView])

  useEffect(() => {
    const wasExpanded = wasExpandedRef.current
    wasExpandedRef.current = sidebar.expanded
    if (wasExpanded && !sidebar.expanded && compact && !focusIntentRef.current) {
      requestFocus('toggle')
    }
  }, [compact, sidebar.expanded, requestFocus])

  useEffect(() => {
    const target = focusIntentRef.current
    if (!target) return
    const element =
      target === 'toggle'
        ? sidebarToggleRef.current
        : target === 'composer'
          ? composerInputRef.current
          : target === 'files'
            ? filesHeadingRef.current
            : settingsHeadingRef.current
    if (!element) return
    element.focus()
    focusIntentRef.current = null
  }, [activeView, focusRequest, state.activeSessionId])

  const closeSettings = useCallback((): void => {
    returnFocusToSettingsRef.current = true
    setActiveView('chat')
  }, [])

  const openSettings = useCallback((): void => {
    requestFocus('settings')
    sidebar.close()
    setActiveView('settings')
  }, [requestFocus, sidebar])

  const openFiles = useCallback((): void => {
    requestFocus('files')
    sidebar.close()
    setActiveView('files')
  }, [requestFocus, sidebar])

  const handleToggle = useCallback((): void => {
    if (sidebar.expanded) requestFocus('toggle')
    sidebar.toggle()
  }, [requestFocus, sidebar])

  const handleSessionCreate = useCallback((): void => {
    focusIntentRef.current = 'composer'
    sidebar.close()
    setActiveView('chat')
    void chat.createSession().then(() => requestFocus('composer'))
  }, [requestFocus, sidebar, chat])

  const handleSessionSelect = useCallback(
    (id: string): void => {
      focusIntentRef.current = 'composer'
      sidebar.close()
      setActiveView('chat')
      void chat.activateSession(id).then(() => requestFocus('composer'))
    },
    [requestFocus, sidebar, chat],
  )

  const handleSessionRename = useCallback(
    (id: string, title: string): Promise<boolean> => chat.renameSession(id, title),
    [chat],
  )

  const handleSessionDelete = useCallback(
    (id: string) => chat.deleteSession(id),
    [chat],
  )

  const handleSessionBackdrop = useCallback((): void => {
    requestFocus('toggle')
    sidebar.close()
  }, [requestFocus, sidebar])

  const closePalette = useCallback((): void => {
    setPaletteOpen(false)
  }, [])

  const handlePaletteSession = useCallback(
    (id: string): void => {
      closePalette()
      focusIntentRef.current = 'composer'
      setActiveView('chat')
      void chat.activateSession(id).then(() => requestFocus('composer'))
    },
    [closePalette, chat, requestFocus],
  )

  const handlePaletteNewChat = useCallback((): void => {
    closePalette()
    handleSessionCreate()
  }, [closePalette, handleSessionCreate])

  const handlePaletteSettings = useCallback((): void => {
    closePalette()
    openSettings()
  }, [closePalette, openSettings])

  return (
    <div className={`app${compact ? ' app--compact' : ''}`}>
      <Sidebar
        appName={APP_NAME}
        expanded={sidebar.expanded}
        compact={compact}
        sessions={state.sessions}
        activeSessionId={activeView === 'chat' ? state.activeSessionId : null}
        workingSessionIds={workingSessionIds}
        version={version}
        status={state.connection}
        toggleRef={sidebarToggleRef}
        settingsButtonRef={settingsButtonRef}
        onToggle={handleToggle}
        onCreate={handleSessionCreate}
        onSelect={handleSessionSelect}
        onRename={handleSessionRename}
        onDelete={handleSessionDelete}
        onSettings={openSettings}
        onFiles={openFiles}
        filesActive={activeView === 'files'}
        onBackdrop={handleSessionBackdrop}
      />

      <main className="workspace" inert={compact && sidebar.expanded}>
        <div className="notices" hidden={activeView !== 'chat'}>
          <UpdateNotice updater={updaterPort} />
          {state.notices.map((notice) => (
            <div key={notice.id} className={`notice notice--${notice.level}`} role="status">
              <span>{notice.message}</span>
              <Button
                type="button"
                className="notice-dismiss"
                aria-label="Dismiss notice"
                onClick={() => chat.dismissNotice(notice.id)}
              >
                ×
              </Button>
            </div>
          ))}
        </div>

        {workspaceIds.map((sessionId) => (
          <SessionWorkspace
            key={sessionId}
            sessionId={sessionId}
            active={activeView === 'chat' && sessionId === state.activeSessionId}
            connection={state.connection.state}
            history={state.transcripts[sessionId] ?? NO_MESSAGES}
            port={workspacePort}
            inputRef={sessionId === state.activeSessionId ? composerInputRef : undefined}
            onWorkingChange={handleWorkingChange}
            downloads={state.downloads}
            fileActions={fileActions}
            renderDownloadNote={renderDownloadPathNote}
            onCopy={chat.copyText}
            modelCatalog={state.modelCatalogs[sessionId]}
            modelUnsupported={state.modelCatalogUnsupported[sessionId]}
            modelSwitching={state.modelSwitching[sessionId]}
            onOpenModelPicker={chat.openModelPicker}
            onSelectModelMode={handleSelectModelMode}
            preservedDraft={state.composerPresence[sessionId]?.draft}
            preservedAttachments={state.composerPresence[sessionId]?.attachments}
            preservedQueue={state.composerPresence[sessionId]?.queued}
            onPreserve={handlePreserve}
          />
        ))}

        {activeView === 'files' ? (
          <FilesPage port={filesPort} headingRef={filesHeadingRef} />
        ) : null}

        {activeView === 'settings' ? (
          <SettingsScreen
            identity={state.identity?.nodeId ?? null}
            config={state.config}
            status={state.connection}
            onSaveConnect={chat.saveAndConnect}
            onCopy={chat.copyText}
            onBack={closeSettings}
            headingRef={settingsHeadingRef}
          />
        ) : null}
      </main>

      {paletteSupported ? (
        <CommandPalette
          open={paletteOpen}
          sessions={state.sessions}
          workingSessionIds={workingSessionIds}
          onClose={closePalette}
          onSelectSession={handlePaletteSession}
          onNewChat={handlePaletteNewChat}
          onSettings={handlePaletteSettings}
        />
      ) : null}

      <ModelPicker
        open={state.modelPicker.sessionId !== null}
        catalog={pickerCatalog}
        loading={state.modelPicker.loading}
        error={state.modelPicker.error}
        selecting={state.modelPicker.selecting}
        onClose={chat.closeModelPicker}
        onSelect={(model, provider, mode) => {
          const sessionId = state.modelPicker.sessionId
          if (sessionId) void chat.selectModel(sessionId, model, provider, mode)
        }}
      />
    </div>
  )
}
