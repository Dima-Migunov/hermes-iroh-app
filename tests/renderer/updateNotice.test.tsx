import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { UpdaterState } from 'hermes-app-common'
import { UpdateNotice } from '@renderer/components/UpdateNotice'

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const api = vi.hoisted(() => ({
  checkForUpdate: vi.fn(),
  installUpdate: vi.fn(),
  restartForUpdate: vi.fn(),
  openReleasePage: vi.fn(),
  onUpdaterState: vi.fn(),
}))

vi.mock('@renderer/bridge', () => ({ bridge: api }))

const RELEASE_URL = 'https://github.com/Dima-Migunov/hermes-iroh-app/releases/latest'

function state(overrides: Partial<UpdaterState> = {}): UpdaterState {
  return {
    phase: 'idle',
    currentVersion: '0.14.0',
    releaseUrl: RELEASE_URL,
    ...overrides,
  }
}

let root: Root | null = null
let container: HTMLDivElement | null = null
let updaterHandler: (next: UpdaterState) => void = () => undefined

async function mount(android = false): Promise<HTMLDivElement> {
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
  await act(async () => {
    root?.render(<UpdateNotice android={android} />)
  })
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
  return container
}

function click(label: string): void {
  const button = [...(container?.querySelectorAll('button') ?? [])].find(
    (entry) => entry.textContent?.trim() === label,
  )
  expect(button, `button ${label}`).toBeDefined()
  act(() => {
    button?.dispatchEvent(new MouseEvent('click', { bubbles: true }))
  })
}

beforeEach(() => {
  vi.clearAllMocks()
  updaterHandler = () => undefined
  api.checkForUpdate.mockResolvedValue(state())
  api.restartForUpdate.mockResolvedValue(undefined)
  api.openReleasePage.mockResolvedValue(undefined)
  api.onUpdaterState.mockImplementation((handler: (next: UpdaterState) => void) => {
    updaterHandler = handler
    return () => undefined
  })
})

afterEach(async () => {
  await act(async () => {
    root?.unmount()
  })
  container?.remove()
  root = null
  container = null
})

describe('UpdateNotice', () => {
  it('stays hidden when the current version is up to date', async () => {
    const element = await mount()

    expect(element.textContent).toBe('')
  })

  it('shows the available version with install and dismiss controls', async () => {
    const next = state({ phase: 'available', version: '0.15.0' })
    api.checkForUpdate.mockResolvedValue(next)
    const element = await mount()

    expect(element.textContent).toContain('Version 0.15.0 is available.')
    expect(element.textContent).toContain('Install')

    click('×')
    expect(element.textContent).not.toContain('Version 0.15.0')
  })

  it('renders download progress in place', async () => {
    api.checkForUpdate.mockResolvedValue(state({ phase: 'available', version: '0.15.0' }))
    api.installUpdate.mockResolvedValue(
      state({ phase: 'downloading', version: '0.15.0', progress: 42 }),
    )
    const element = await mount()

    click('Install')
    await act(async () => {
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(element.textContent).toContain('Installing version 0.15.0… 42%')
  })

  it('shows an install failure in the notice', async () => {
    api.checkForUpdate.mockResolvedValue(state({ phase: 'available', version: '0.15.0' }))
    api.installUpdate.mockResolvedValue(
      state({ phase: 'failed', version: '0.15.0', error: 'The update could not be installed.' }),
    )
    const element = await mount()

    click('Install')
    await act(async () => {
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(element.textContent).toContain('The update could not be installed.')
    expect(element.textContent).toContain('Try again')
    expect(element.querySelector('.notice-dismiss')).toBeNull()
  })

  it('requires confirmation before restarting into the installed version', async () => {
    const element = await mount()
    await act(async () => {
      updaterHandler(state({ phase: 'ready', version: '0.15.0' }))
    })

    expect(element.textContent).toContain('Version 0.15.0 is installed. Restart to finish.')
    expect(element.querySelector('.notice-dismiss')).toBeNull()
    click('Restart')
    expect(api.restartForUpdate).not.toHaveBeenCalled()
    expect(element.textContent).toContain('Restart now?')

    click('Confirm restart')
    expect(api.restartForUpdate).toHaveBeenCalledTimes(1)
  })

  it('links Android users to the release page without an install action', async () => {
    api.checkForUpdate.mockResolvedValue(state({ phase: 'available', version: '0.15.0' }))
    const element = await mount(true)

    expect(element.textContent).toContain('Download it from the release page.')
    const link = element.querySelector('a')
    expect(link?.getAttribute('href')).toBe(RELEASE_URL)
    expect(link?.textContent).toContain('Release page')
    act(() => {
      link?.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }))
    })
    expect(api.openReleasePage).toHaveBeenCalledTimes(1)
    const install = [...element.querySelectorAll('button')].find(
      (entry) => entry.textContent?.trim() === 'Install',
    )
    expect(install).toBeUndefined()
  })
})
