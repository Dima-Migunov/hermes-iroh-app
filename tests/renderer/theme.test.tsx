import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type * as ThemeModule from '@renderer/theme'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

type ChangeListener = (event: MediaQueryListEvent) => void

class FakeMediaQueryList {
  matches: boolean
  readonly media = '(prefers-color-scheme: dark)'
  private listeners = new Set<ChangeListener>()

  constructor(matches: boolean) {
    this.matches = matches
  }

  addEventListener(_type: 'change', listener: ChangeListener): void {
    this.listeners.add(listener)
  }

  removeEventListener(_type: 'change', listener: ChangeListener): void {
    this.listeners.delete(listener)
  }

  setMatches(next: boolean): void {
    this.matches = next
    for (const listener of this.listeners) {
      listener({ matches: next } as MediaQueryListEvent)
    }
  }
}

type Theme = typeof ThemeModule

// One instance for the file: the module subscribes to it during the first import.
const media = new FakeMediaQueryList(true)

function highlightPalette(): string {
  return (
    document.getElementById('highlight-theme')?.getAttribute('data-palette') ?? ''
  )
}

function Probe({ theme }: { theme: Theme }) {
  const { preference, setPreference } = theme.useTheme()
  return (
    <button type="button" onClick={() => setPreference('dark')}>
      {preference}
    </button>
  )
}

let theme: Theme
let root: Root | null = null
let container: HTMLDivElement | null = null

beforeEach(async () => {
  localStorage.clear()
  media.matches = true
  vi.stubGlobal(
    'matchMedia',
    vi.fn(() => media),
  )
  theme = await import('@renderer/theme')
  // Re-apply the defaults for this case; the module is cached between cases.
  theme.setPreference('dark')
  theme.setPreference('system')
  localStorage.clear()
})

afterEach(() => {
  act(() => root?.unmount())
  container?.remove()
  root = null
  container = null
  localStorage.clear()
  delete document.documentElement.dataset.theme
  vi.unstubAllGlobals()
})

describe('theme preference', () => {
  it('defaults to system and applies the root attribute', () => {
    expect(theme.normalizePreference(null)).toBe('system')
    expect(document.documentElement.dataset.theme).toBe('system')
    expect(highlightPalette()).toBe('dark')
  })

  it('falls back to system for an unknown stored value', () => {
    expect(theme.normalizePreference('neon')).toBe('system')
    expect(theme.normalizePreference('light')).toBe('light')
    expect(theme.normalizePreference('dark')).toBe('dark')
    expect(theme.normalizePreference('system')).toBe('system')
  })

  it('persists a forced preference and updates the palette and highlighting', () => {
    theme.setPreference('light')

    expect(localStorage.getItem('hermes.theme')).toBe('light')
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(highlightPalette()).toBe('light')

    theme.setPreference('dark')

    expect(localStorage.getItem('hermes.theme')).toBe('dark')
    expect(document.documentElement.dataset.theme).toBe('dark')
    expect(highlightPalette()).toBe('dark')
  })

  it('overrides the operating system palette when a theme is forced', () => {
    media.matches = true
    theme.setPreference('light')

    expect(document.documentElement.dataset.theme).toBe('light')
    expect(highlightPalette()).toBe('light')
  })

  it('follows live OS changes only in system mode', () => {
    theme.setPreference('system')
    expect(highlightPalette()).toBe('dark')

    act(() => media.setMatches(false))
    expect(document.documentElement.dataset.theme).toBe('system')
    expect(highlightPalette()).toBe('light')

    theme.setPreference('dark')
    act(() => media.setMatches(true))
    expect(document.documentElement.dataset.theme).toBe('dark')
    expect(highlightPalette()).toBe('dark')

    theme.setPreference('system')
    act(() => media.setMatches(false))
    expect(highlightPalette()).toBe('light')
  })

  it('notifies mounted components when the preference changes', () => {
    container = document.createElement('div')
    document.body.append(container)
    root = createRoot(container)
    act(() => root?.render(<Probe theme={theme} />))

    expect(container.textContent).toBe('system')

    act(() => {
      container
        ?.querySelector('button')
        ?.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })

    expect(container.textContent).toBe('dark')
    expect(document.documentElement.dataset.theme).toBe('dark')
  })
})
