import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { getVersion } from '@tauri-apps/api/app'
import type { StoredMessage } from '@shared/protocol'
import { CommandPalette } from './components/CommandPalette'
import type { ComposerDraft } from './components/Composer'
import type { QueuedDraft } from './components/PromptQueue'
import { ModelPicker } from './components/ModelPicker'
import { SettingsPage } from './components/SettingsPage'
import { SessionWorkspace } from './components/SessionWorkspace'
import { Sidebar } from './components/Sidebar'
import { UpdateNotice } from './components/UpdateNotice'
import { Button } from '@/components/ui/button'
import { formatWindowTitle } from './connection'
import { bridge } from './bridge'
import type { FileActions } from './fileDownloads'
import { isMobileRuntime } from './runtime'
import { useChatController } from './useChatController'
import { useMediaQuery } from './useMediaQuery'
import { useSidebarState } from './useSidebarState'
import { promotedWorkspaces } from './workspacePool'

type ActiveView = 'chat' | 'settings'
type FocusTarget = 'toggle' | 'composer' | 'settings'

const COMPACT_BREAKPOINT = '(max-width: 720px)'
const NO_MESSAGES: StoredMessage[] = []

/** Composer content kept for a workspace that is not mounted. */
interface PreservedWorkspace {
  draft?: ComposerDraft
  queued?: QueuedDraft[]
}

export default function App() {
  const chat = useChatController()
  const { state } = chat
  const {
    startDownload,
    pauseDownload,
    resumeDownload,
    cancelDownload,
    deleteDownload,
    openDownload,
    saveDownloadAs,
  } = chat
  const [mountedSessionIds, setMountedSessionIds] = useState<string[]>([])
  const [workingSessionIds, setWorkingSessionIds] = useState<ReadonlySet<string>>(() => new Set())
  // Latest draft and queue per session, written by the workspace as they change and read
  // when it remounts. A ref keeps per-keystroke updates from re-rendering the app.
  const preserved = useRef(new Map<string, PreservedWorkspace>())

  useEffect(() => {
    const sessionId = state.activeSessionId
    if (!sessionId) return
    setMountedSessionIds((current) => {
      const next = promotedWorkspaces(current, sessionId)
      return next.length === current.length && next.every((id, index) => id === current[index])
        ? current
        : next
    })
  }, [state.activeSessionId])

  useEffect(() => {
    const existing = new Set(state.sessions.map((session) => session.id))
    setMountedSessionIds((current) => {
      const next = current.filter((id) => existing.has(id))
      return next.length === current.length ? current : next
    })
    for (const id of preserved.current.keys()) {
      if (!existing.has(id)) preserved.current.delete(id)
    }
  }, [state.sessions])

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

  const handleDraftChange = useCallback((sessionId: string, draft: ComposerDraft): void => {
    const entry = preserved.current.get(sessionId)
    preserved.current.set(sessionId, { ...entry, draft })
  }, [])

  const handleQueueChange = useCallback((sessionId: string, queued: QueuedDraft[]): void => {
    const entry = preserved.current.get(sessionId)
    preserved.current.set(sessionId, { ...entry, queued })
  }, [])

  const handleWorkingChange = useCallback((sessionId: string, working: boolean): void => {
    setWorkingSessionIds((current) => {
      if (current.has(sessionId) === working) return current
      const next = new Set(current)
      if (working) next.add(sessionId)
      else next.delete(sessionId)
      return next
    })
  }, [])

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
  const sidebarToggleRef = useRef<HTMLButtonElement>(null)
  const composerInputRef = useRef<HTMLTextAreaElement>(null)
  const returnFocusToSettingsRef = useRef(false)
  const focusIntentRef = useRef<FocusTarget | null>(null)
  const [focusRequest, setFocusRequest] = useState(0)
  const wasExpandedRef = useRef(sidebar.expanded)

  const existingSessionIds = new Set(state.sessions.map((session) => session.id))
  const workspaceIds = mountedSessionIds.filter((id) => existingSessionIds.has(id))
  if (
    state.activeSessionId &&
    existingSessionIds.has(state.activeSessionId) &&
    !workspaceIds.includes(state.activeSessionId)
  ) {
    workspaceIds.push(state.activeSessionId)
  }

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
        expanded={sidebar.expanded}
        compact={compact}
        sessions={state.sessions}
        activeSessionId={state.activeSessionId}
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
        onBackdrop={handleSessionBackdrop}
      />

      <main className="workspace" inert={compact && sidebar.expanded}>
        <div className="notices" hidden={activeView !== 'chat'}>
          <UpdateNotice />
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
            inputRef={sessionId === state.activeSessionId ? composerInputRef : undefined}
            onWorkingChange={handleWorkingChange}
            downloads={state.downloads}
            fileActions={fileActions}
            onCopy={chat.copyText}
            modelCatalog={state.modelCatalogs[sessionId]}
            modelUnsupported={state.modelCatalogUnsupported[sessionId]}
            onOpenModelPicker={chat.openModelPicker}
            draft={preserved.current.get(sessionId)?.draft}
            queued={preserved.current.get(sessionId)?.queued}
            onDraftChange={handleDraftChange}
            onQueueChange={handleQueueChange}
          />
        ))}

        {activeView === 'settings' ? (
          <SettingsPage
            identityNodeId={state.identityNodeId}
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
        onSelect={(model, provider) => {
          const sessionId = state.modelPicker.sessionId
          if (sessionId) void chat.selectModel(sessionId, model, provider)
        }}
      />
    </div>
  )
}
