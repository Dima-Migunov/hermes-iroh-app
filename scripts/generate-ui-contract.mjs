#!/usr/bin/env node
import { createHash } from 'node:crypto'
import { existsSync } from 'node:fs'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { buildPresentParameters } from '@assistant-ui/generative-ui/react'
import { generativeSchemaLibrary } from '../src/renderer/src/generativeRegistry.ts'

const HERE = dirname(fileURLToPath(import.meta.url))
const DEFAULT_OUT = resolve(
  process.env.HERMES_IROH_CHANNEL_DIR || resolve(process.cwd(), '..', 'hermes-iroh-channel'),
  'ui_contract',
)

const GUIDANCE = [
  'Generative UI is available on this Iroh channel. Use `present` for display-only structured UI that needs no answer.',
  "Use `prompt_user` when you must wait for the user's decision or input: call it and wait for the tool result in the same turn instead of ending the turn.",
  'Use `render_spec` for stateful or validated UI; the client returns validation issues in the same turn so you can repair an invalid spec.',
  'Never ask a question in prose. Do not treat the legacy `⟨answer⟩` text marker as the UI response protocol.',
].join(' ')

const NODE_SCHEMA = buildPresentParameters(generativeSchemaLibrary)

const SCHEMAS = {
  present: {
    name: 'present',
    description:
      'Render display-only structured UI for an Iroh user using the generated generative-ui vocabulary. Each component uses the canonical _type discriminator; data must stay within the UI frame limit.',
    parameters: {
      type: 'object',
      properties: {
        content: { type: 'string' },
        components: { type: 'array', minItems: 1, items: NODE_SCHEMA },
      },
      required: ['components'],
      additionalProperties: false,
    },
  },
  prompt_user: {
    name: 'prompt_user',
    description:
      "Ask the Iroh user for input and wait for the answer in the same turn. Use this instead of asking a question in prose. Provide either a question with simple options or a Form/component tree; the correlated client answer becomes this tool's result.",
    parameters: {
      type: 'object',
      properties: {
        question: { type: 'string' },
        title: { type: 'string' },
        display: { enum: ['inline', 'standalone'] },
        components: { type: 'array', items: NODE_SCHEMA },
      },
      required: ['question'],
      additionalProperties: true,
    },
  },
  render_spec: {
    name: 'render_spec',
    description:
      "Send a complete stateful UI spec, patch set, or component tree to the Iroh client for validation. The client's validation result (ok, issues, feedback) returns as this tool's result in the same turn so an invalid spec can be repaired immediately.",
    parameters: {
      type: 'object',
      properties: {
        spec: { type: 'object' },
        patches: { type: 'array', items: { type: 'object' } },
        title: { type: 'string' },
        display: { enum: ['inline', 'standalone'] },
      },
      anyOf: [{ required: ['spec'] }, { required: ['patches'] }],
      additionalProperties: false,
    },
  },
}

function encode(value) {
  return `${JSON.stringify(value, null, 2)}\n`
}

function contractHash(files) {
  const digest = createHash('sha256')
  for (const name of Object.keys(SCHEMAS).sort()) {
    digest.update(name, 'utf8')
    digest.update(Buffer.from([0]))
    digest.update(files[`${name}.schema.json`])
  }
  digest.update(files['guidance.txt'])
  return digest.digest('hex')
}

function buildArtifacts() {
  const files = Object.fromEntries(
    Object.entries(SCHEMAS).map(([name, schema]) => [
      `${name}.schema.json`,
      Buffer.from(encode(schema)),
    ]),
  )
  files['guidance.txt'] = Buffer.from(`${GUIDANCE}\n`)
  const manifest = {
    schema: 1,
    protocol: 3,
    contract_version: '1',
    sha256: contractHash(files),
    schemas: {
      present: 'present.schema.json',
      prompt_user: 'prompt_user.schema.json',
      render_spec: 'render_spec.schema.json',
    },
    guidance: 'guidance.txt',
  }
  return { 'manifest.json': Buffer.from(encode(manifest)), ...files }
}

function parseArgs(argv) {
  let out = DEFAULT_OUT
  let check = false
  for (let index = 0; index < argv.length; index += 1) {
    if (argv[index] === '--check') check = true
    else if (argv[index] === '--out') out = resolve(argv[++index])
  }
  return { out, check }
}

const { out, check } = parseArgs(process.argv.slice(2))
const artifacts = buildArtifacts()

if (check) {
  const changed = []
  for (const [name, content] of Object.entries(artifacts)) {
    const path = resolve(out, name)
    const current = existsSync(path) ? await readFile(path) : null
    if (current === null || !current.equals(content)) changed.push(name)
  }
  if (changed.length > 0) {
    console.error(`Generated UI contract is stale: ${changed.join(', ')}`)
    process.exit(1)
  }
  console.log(`UI contract is current (${out}).`)
} else {
  await mkdir(out, { recursive: true })
  for (const [name, content] of Object.entries(artifacts)) {
    await writeFile(resolve(out, name), content)
  }
  const manifest = JSON.parse(artifacts['manifest.json'].toString('utf8'))
  console.log(`Wrote ${Object.keys(artifacts).length} artifacts to ${out} (sha256 ${manifest.sha256}).`)
}
