import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'

const SCRIPT = resolve('scripts/generate-ui-contract.mjs')
const directories = []

function generate() {
  const directory = mkdtempSync(join(tmpdir(), 'ui-contract-'))
  directories.push(directory)
  execFileSync(process.execPath, [SCRIPT, '--out', directory], { stdio: 'pipe' })
  return directory
}

function artifact(name, directory) {
  return readFileSync(join(directory, name))
}

function digest(directory) {
  const manifest = JSON.parse(artifact('manifest.json', directory))
  const hash = createHash('sha256')
  for (const name of Object.keys(manifest.schemas).sort()) {
    hash.update(name, 'utf8')
    hash.update(Buffer.from([0]))
    hash.update(artifact(`${name}.schema.json`, directory))
  }
  hash.update(artifact('guidance.txt', directory))
  return { manifest, hex: hash.digest('hex') }
}

afterEach(() => {
  for (const directory of directories.splice(0)) rmSync(directory, { recursive: true, force: true })
})

describe('generated UI contract', () => {
  it('is deterministic and hashes exactly the emitted artifacts', () => {
    const first = generate()
    const second = generate()

    expect(readdirSync(first).sort()).toEqual(readdirSync(second).sort())
    for (const name of readdirSync(first)) {
      expect(artifact(name, first)).toEqual(artifact(name, second))
    }

    const { manifest, hex } = digest(first)
    expect(manifest).toMatchObject({
      schema: 1,
      protocol: 3,
      contract_version: '1',
      guidance: 'guidance.txt',
    })
    expect(manifest.sha256).toBe(hex)
  })

  it('describes the present wrapper with registry-derived components', () => {
    const directory = generate()
    const schema = JSON.parse(artifact('present.schema.json', directory))
    expect(schema.parameters.required).toEqual(['components'])
    expect(schema.parameters.additionalProperties).toBe(false)
    expect(schema.parameters.properties.components.items).toEqual({ $ref: '#/$defs/node' })
    expect(schema.parameters.properties.components.items.$defs).toBeUndefined()
    expect(schema.parameters.$defs.node).toBeDefined()
    expect(schema.parameters.$defs.action.properties.type).toEqual({ const: 'answer' })
    expect(schema.description.toLowerCase()).toContain('display-only')
  })
})
