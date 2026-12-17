import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'

const root = join(import.meta.dirname, '..', '..')
const css = readFileSync(join(root, 'src/renderer/src/styles.css'), 'utf8')

function cssRule(selector) {
  const start = css.indexOf(`${selector} {`)
  expect(start, `missing CSS rule for ${selector}`).toBeGreaterThan(-1)
  return css.slice(start, css.indexOf('}', start))
}

function mediaLightBlock() {
  const start = css.indexOf('@media (prefers-color-scheme: light)')
  expect(start, 'missing light color scheme media query').toBeGreaterThan(-1)
  const open = css.indexOf('{', start)
  const close = css.indexOf('\n}', open)
  expect(close).toBeGreaterThan(open)
  return css.slice(open + 1, close)
}

function customProperties(block) {
  return [...block.matchAll(/--[\w-]+(?=\s*:)/g)].map(([name]) => name).sort()
}

describe('app stylesheet residue', () => {
  it('imports the shared component stylesheet and keeps the Tailwind entry', () => {
    expect(css).toContain('@import "tailwindcss"')
    expect(css).toContain('@source "../../../node_modules/hermes-app-common/dist"')
    expect(css).toContain('@import "hermes-app-common/styles.css"')
  })

  it('keeps the shell layout and no component rules', () => {
    expect(cssRule('.app')).toMatch(/display:\s*grid/)
    for (const gone of ['.sidebar {', '.composer {', '.panel {', '.message {']) {
      expect(css, `${gone} should live in the library stylesheet`).not.toContain(gone)
    }
  })
})

describe('design tokens', () => {
  const TOKENS = [
    '--radius-sm',
    '--radius-md',
    '--radius-lg',
    '--radius-full',
    '--shadow-1',
    '--shadow-2',
    '--hairline',
    '--ai-glow',
    '--ai-glow-from',
    '--ai-glow-to',
    '--dur-fast',
    '--dur-base',
    '--dur-slow',
    '--ease-out',
    '--font-mono',
  ]

  it('defines the design token groups in the dark palette', () => {
    const rootRule = cssRule(':root')
    for (const token of TOKENS) {
      expect(rootRule, `${token} is missing from :root`).toContain(`${token}:`)
    }
  })

  it('gives light palettes the same token groups', () => {
    for (const token of TOKENS) {
      expect(mediaLightBlock(), `${token} is missing from the system light palette`).toContain(
        `${token}:`,
      )
      expect(
        cssRule(":root[data-theme='light']"),
        `${token} is missing from the forced light palette`,
      ).toContain(`${token}:`)
    }
  })
})

describe('theme scopes', () => {
  it('defines the same custom properties in both palettes and every light scope', () => {
    const rootTokens = customProperties(cssRule(':root'))

    expect(customProperties(mediaLightBlock())).toEqual(rootTokens)
    expect(customProperties(cssRule(":root[data-theme='light']"))).toEqual(rootTokens)
  })

  it('keeps system as the default and follows the OS preference', () => {
    expect(cssRule(':root')).toMatch(/color-scheme:\s*dark/)

    const mediaBlock = mediaLightBlock()
    expect(mediaBlock).toContain(':root:not([data-theme])')
    expect(mediaBlock).toContain(":root[data-theme='system']")
    expect(mediaBlock).toMatch(/color-scheme:\s*light/)
    expect(cssRule(":root[data-theme='light']")).toMatch(/color-scheme:\s*light/)
  })

  it('loads code highlighting from the theme module instead of media imports', () => {
    expect(css).not.toMatch(/@import[^;]*highlight\.js/)
  })
})

describe('system bar insets', () => {
  it('leaves safe-area insets to the native content view', () => {
    expect(css).not.toMatch(/env\(safe-area-inset-/)
  })
})
