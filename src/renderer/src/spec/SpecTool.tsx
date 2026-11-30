import { useEffect, useMemo, useRef } from 'react'
import {
  applyPatch,
  createStateStore,
  emptySpec,
  formatSpecIssues,
  validateSpec,
  type Spec,
  type SpecIssue,
  type SpecStateStore,
} from 'generative-frame/spec'
import { SpecRenderer } from 'generative-frame/spec/react'
import { toSpecCatalog } from '@assistant-ui/generative-ui/spec'
import { generativeLibrary } from '../generativeUi'

interface SpecToolProps {
  toolCallId: string
  args: Record<string, unknown>
  active?: boolean
  initialState?: Record<string, unknown>
  respond(
    toolCallId: string,
    responseType: 'spec_validation',
    payload: Record<string, unknown>,
  ): Promise<boolean>
  recordResult(toolCallId: string, result: unknown): void
  recordInteraction?(input: { type: string; payload: unknown }): Promise<void>
}

const MAX_ISSUES = 25
const MAX_FEEDBACK_CHARS = 8000
const MAX_STATE_CHARS = 64 * 1024

interface PreparedSpec {
  spec: Spec
  issues: SpecIssue[]
}

function issue(code: SpecIssue['code'], message: string, path = ''): SpecIssue {
  return { code, severity: 'error', message, path }
}

function prepareSpec(args: Record<string, unknown>): PreparedSpec {
  let spec: Spec = emptySpec()
  if (args.spec && typeof args.spec === 'object') {
    spec = args.spec as Spec
  }

  let rawPatches = args.patches
  if (typeof rawPatches === 'string') {
    try {
      rawPatches = JSON.parse(rawPatches) as unknown
    } catch {
      return { spec, issues: [issue('invalid-patch', 'patches is not valid JSON.', '/patches')] }
    }
  }
  if (rawPatches !== undefined && rawPatches !== null) {
    if (!Array.isArray(rawPatches)) {
      return { spec, issues: [issue('invalid-patch', 'patches must be an array.', '/patches')] }
    }
    try {
      spec = applyPatch(spec, rawPatches as never)
    } catch (error) {
      return {
        spec,
        issues: [
          issue(
            'invalid-patch',
            error instanceof Error ? error.message : 'The patch could not be applied.',
            '/patches',
          ),
        ],
      }
    }
  }

  if (!spec || typeof spec.root !== 'string' || !spec.elements || typeof spec.elements !== 'object') {
    return {
      spec,
      issues: [issue('missing-root', 'The spec must have a root id and an elements map.', '/')],
    }
  }
  return { spec, issues: [] }
}

function boundedPayload(specIssues: SpecIssue[]): Record<string, unknown> {
  const issues = specIssues.slice(0, MAX_ISSUES).map((entry) => ({
    ...entry,
    message: entry.message.slice(0, 500),
  }))
  const feedback = formatSpecIssues(specIssues).slice(0, MAX_FEEDBACK_CHARS)
  return { ok: specIssues.length === 0, issues, feedback }
}

export default function SpecTool({
  toolCallId,
  args,
  active = true,
  initialState,
  respond,
  recordResult,
  recordInteraction,
}: SpecToolProps) {
  const prepared = useMemo(() => prepareSpec(args), [args])
  const { catalog, components } = useMemo(
    () => toSpecCatalog(generativeLibrary, { imageOrigins: [] }),
    [],
  )
  const store = useMemo<SpecStateStore & { writes(): unknown }>(
    () => createStateStore({ ...(prepared.spec.state ?? {}), ...(initialState ?? {}) }),
    [initialState, prepared.spec],
  )
  const validation = useMemo(() => {
    if (prepared.issues.length > 0) return { issues: prepared.issues }
    return validateSpec(prepared.spec, catalog)
  }, [catalog, prepared])
  const sent = useRef(false)

  useEffect(() => {
    if (!active || sent.current) return
    sent.current = true
    const payload = boundedPayload(validation.issues)
    void respond(toolCallId, 'spec_validation', payload).then((accepted) => {
      if (accepted) recordResult(toolCallId, payload)
    })
  }, [active, recordResult, respond, toolCallId, validation.issues])

  useEffect(() => {
    if (!active || !recordInteraction) return
    let timer: ReturnType<typeof setTimeout> | null = null
    const unsubscribe = store.subscribe((state) => {
      if (timer) clearTimeout(timer)
      timer = setTimeout(() => {
        const encoded = JSON.stringify(state)
        if (typeof encoded !== 'string' || encoded.length > MAX_STATE_CHARS) return
        void recordInteraction({ type: 'state', payload: state }).catch(() => {})
      }, 250)
    })
    return () => {
      if (timer) clearTimeout(timer)
      unsubscribe()
    }
  }, [active, recordInteraction, store])

  const handlers = useMemo(
    () => ({
      answer: (params: Record<string, unknown>) => {
        void recordInteraction?.({ type: 'action', payload: { type: 'answer', ...params } }).catch(
          () => {},
        )
      },
    }),
    [recordInteraction],
  )

  if (prepared.issues.length > 0) {
    return (
      <p className="generative-ui__fallback" role="note">
        Spec unavailable: {prepared.issues[0]?.message ?? 'the payload is invalid'}.
      </p>
    )
  }

  return (
    <fieldset
      className="generative-ui__spec"
      data-spec-root={prepared.spec.root}
      disabled={!active}
    >
      <SpecRenderer
        spec={prepared.spec}
        catalog={catalog}
        components={components}
        state={store}
        handlers={handlers}
        onAction={(name: string) => {
          void recordInteraction?.({ type: 'action', payload: { type: name } }).catch(() => {})
        }}
      />
    </fieldset>
  )
}
