import { useSyncExternalStore } from 'react'
import githubDark from 'highlight.js/styles/github-dark.css?url'
import githubLight from 'highlight.js/styles/github.css?url'

export type ThemePreference = 'system' | 'light' | 'dark'
export type ThemePalette = 'light' | 'dark'

export const THEME_LABELS: Record<ThemePreference, string> = {
  system: 'System',
  light: 'Light',
  dark: 'Dark',
}

const STORAGE_KEY = 'hermes.theme'
const HIGHLIGHT_LINK_ID = 'highlight-theme'
const PREFERENCES: readonly string[] = ['system', 'light', 'dark']

const listeners = new Set<() => void>()

function storage(): Storage | null {
  try {
    return typeof window === 'undefined' ? null : window.localStorage
  } catch {
    return null
  }
}

function readPreference(): ThemePreference {
  try {
    return normalizePreference(storage()?.getItem(STORAGE_KEY) ?? null)
  } catch {
    return 'system'
  }
}

export function normalizePreference(stored: string | null): ThemePreference {
  return PREFERENCES.includes(stored ?? '') ? (stored as ThemePreference) : 'system'
}

let preference = readPreference()

function systemPalette(): ThemePalette {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return 'dark'
  return window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
}

function effectivePalette(): ThemePalette {
  return preference === 'system' ? systemPalette() : preference
}

function apply(): void {
  if (typeof document === 'undefined') return
  document.documentElement.dataset.theme = preference

  let link = document.getElementById(HIGHLIGHT_LINK_ID) as HTMLLinkElement | null
  if (!link) {
    link = document.createElement('link')
    link.id = HIGHLIGHT_LINK_ID
    link.rel = 'stylesheet'
    document.head.append(link)
  }
  const palette = effectivePalette()
  link.dataset.palette = palette
  link.href = palette === 'light' ? githubLight : githubDark
}

function notify(): void {
  for (const listener of listeners) listener()
}

export function setPreference(next: ThemePreference): void {
  if (next === preference) return
  preference = next
  try {
    storage()?.setItem(STORAGE_KEY, next)
  } catch {
    // Storage can be unavailable; the session still uses the in-memory value.
  }
  apply()
  notify()
}

export function cyclePreference(): void {
  const next: Record<ThemePreference, ThemePreference> = {
    system: 'light',
    light: 'dark',
    dark: 'system',
  }
  setPreference(next[preference])
}

export function subscribeTheme(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

function getPreference(): ThemePreference {
  return preference
}

function getServerPreference(): ThemePreference {
  return 'system'
}

export function useTheme(): {
  preference: ThemePreference
  setPreference: typeof setPreference
} {
  const current = useSyncExternalStore(subscribeTheme, getPreference, getServerPreference)
  return { preference: current, setPreference }
}

apply()

if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
  window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
    if (preference !== 'system') return
    apply()
    notify()
  })
}
