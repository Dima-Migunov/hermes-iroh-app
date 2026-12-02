import { useEffect, useRef, useState } from 'react'
import type { SessionSummary } from '@shared/protocol'
import {
  Command,
  CommandDialog,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from './ui/command'

interface CommandPaletteProps {
  open: boolean
  sessions: SessionSummary[]
  workingSessionIds: ReadonlySet<string>
  onClose: () => void
  onSelectSession: (id: string) => void
  onNewChat: () => void
  onSettings: () => void
}

export function CommandPalette({
  open,
  sessions,
  workingSessionIds,
  onClose,
  onSelectSession,
  onNewChat,
  onSettings,
}: CommandPaletteProps) {
  const [query, setQuery] = useState('')
  const inputRef = useRef<HTMLInputElement>(null)
  const needle = query.trim().toLowerCase()
  // Sessions filter case-insensitively by title; the core actions stay listed.
  const matches = sessions.filter((session) => session.title.toLowerCase().includes(needle))

  // The dialog unmounts between opens: the keyboard starts on the input and
  // the query resets, so every open looks like the first one. The portal
  // content mounts a pass after `open` flips, so focus waits for a frame.
  useEffect(() => {
    if (!open) {
      setQuery('')
      return
    }
    const frame = requestAnimationFrame(() => inputRef.current?.focus())
    return () => cancelAnimationFrame(frame)
  }, [open])

  if (!open) return null

  return (
    <CommandDialog
      open
      onOpenChange={(nextOpen) => {
        if (!nextOpen) onClose()
      }}
      showCloseButton
      contentProps={{ initialFocus: inputRef }}
    >
      <Command shouldFilter={false}>
        <CommandInput
          ref={inputRef}
          value={query}
          onValueChange={setQuery}
          placeholder="Search sessions and actions…"
          aria-label="Search sessions and actions"
        />
        <CommandList>
          <CommandGroup heading="Sessions">
            {matches.map((session) => (
              <CommandItem
                key={session.id}
                value={`session ${session.id} ${session.title}`}
                onSelect={() => onSelectSession(session.id)}
              >
                <span className="command-session-title">{session.title}</span>
                {workingSessionIds.has(session.id) ? (
                  <span className="session-working" title="Response in progress">
                    Working
                  </span>
                ) : null}
              </CommandItem>
            ))}
            {matches.length === 0 ? (
              <div className="command-no-results">No matching sessions</div>
            ) : null}
          </CommandGroup>
          <CommandGroup heading="Actions">
            <CommandItem value="action new chat" onSelect={onNewChat}>
              New chat
            </CommandItem>
            <CommandItem value="action settings" onSelect={onSettings}>
              Settings
            </CommandItem>
          </CommandGroup>
        </CommandList>
        <p className="command-palette-hint" aria-hidden="true">
          ↑↓ navigate · Enter open · Esc close
        </p>
      </Command>
    </CommandDialog>
  )
}
