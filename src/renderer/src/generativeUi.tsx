import {
  Suspense,
  createContext,
  createElement,
  lazy,
  useContext,
  type ComponentType,
  type ReactNode,
} from 'react'
import ReactMarkdown, { type Options as MarkdownOptions } from 'react-markdown'
import rehypeHighlight from 'rehype-highlight'
import rehypeSanitize from 'rehype-sanitize'
import remarkBreaks from 'remark-breaks'
import remarkGfm from 'remark-gfm'
import {
  JSONGenerativeUI,
  createActionRegistry,
  type GenerativeUILibrary,
} from '@assistant-ui/generative-ui/react'
import { generativeSchemaLibrary } from './generativeRegistry'
import type { ToolDefinition } from '@assistant-ui/react'

const LazySpecTool = lazy(() => import('./spec/SpecTool'))

/** Tool call ids whose controls can still reach the active request. */
export const GenerativeUiAvailabilityContext = createContext<ReadonlySet<string> | null>(null)

const REMARK_PLUGINS: MarkdownOptions['remarkPlugins'] = [remarkGfm, remarkBreaks]
const REHYPE_PLUGINS: MarkdownOptions['rehypePlugins'] = [rehypeSanitize, rehypeHighlight]

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function SanitizedMarkdown({ value }: { value?: unknown; children?: ReactNode }) {
  if (typeof value !== 'string') return null
  return (
    <div className="markdown" data-aui="markdown">
      <ReactMarkdown remarkPlugins={REMARK_PLUGINS} rehypePlugins={REHYPE_PLUGINS}>
        {value}
      </ReactMarkdown>
    </div>
  )
}

function OfflineImage({ src, alt }: { src?: unknown; alt?: unknown }) {
  if (typeof src !== 'string' || !/^data:image\//i.test(src)) {
    return typeof alt === 'string' ? <span data-aui="image-alt">{alt}</span> : null
  }
  return <img data-aui="image" src={src} alt={typeof alt === 'string' ? alt : ''} />
}

function OfflineMap({ places }: { places?: unknown }) {
  if (!Array.isArray(places)) return null
  return (
    <ol data-aui="map">
      {places.flatMap((place, index) => {
        if (!isRecord(place) || typeof place.label !== 'string') return []
        return [
          <li key={index} data-aui="map-place">
            <span data-aui="map-place-label">{place.label}</span>
            {typeof place.detail === 'string' ? (
              <div data-aui="map-place-detail">{place.detail}</div>
            ) : null}
            {typeof place.lat === 'number' && typeof place.lng === 'number' ? (
              <div data-aui="map-place-coordinates">
                {place.lat}, {place.lng}
              </div>
            ) : null}
          </li>,
        ]
      })}
    </ol>
  )
}

function LabeledField({ label, children }: { label?: unknown; children: ReactNode }) {
  if (typeof label !== 'string' || label.trim().length === 0) return <>{children}</>
  return (
    <label className="generative-ui__field">
      <span className="generative-ui__field-label">{label}</span>
      {children}
    </label>
  )
}

function fieldRenderer(name: 'Input' | 'Select' | 'DatePicker'): (props: any) => ReactNode {
  const render = generativeSchemaLibrary[name]!.render
  return (props) => <LabeledField label={props.label}>{render(props)}</LabeledField>
}

function hasSubmitControl(value: unknown): boolean {
  if (Array.isArray(value)) return value.some(hasSubmitControl)
  if (!isRecord(value)) return false
  if (value._type === 'Button' && (value.submit === true || isRecord(value._action))) return true
  if (value._type === 'Card' && value.asForm === true && isRecord(value.confirm)) return true
  return 'children' in value && hasSubmitControl(value.children)
}

function promptChildren(node: unknown): unknown[] {
  if (Array.isArray(node)) return node
  if (isRecord(node) && node._type === undefined && Array.isArray(node.children)) {
    return node.children
  }
  return [node]
}

/** A simple options prompt has no Form/Button, so add the missing submit action. */
function withPromptSubmit(node: unknown): unknown {
  if (hasSubmitControl(node)) return node
  const submit = { _type: 'Button', label: 'Send', submit: true }
  if (isRecord(node) && node._type === 'Form') {
    return { ...node, children: [...promptChildren(node.children), submit] }
  }
  return {
    _type: 'Form',
    _action: { type: 'answer' },
    children: [...promptChildren(node), submit],
  }
}

/** Models sometimes embed numbered options in the question text. */
function numberedChoices(
  question: string,
): { question: string; choices: string[] } | undefined {
  const pattern = /(?:^|[\s,;(])\s*(\d{1,2})\s*[.):—–-]\s*/g
  const matches = [...question.matchAll(pattern)]
  if (matches.length < 2) return undefined
  if (matches.some((match, index) => Number(match[1]) !== index + 1)) return undefined
  const prompt = question
    .slice(0, matches[0]!.index)
    .trim()
    .replace(/[\s,;:—–-]+$/, '')
  if (prompt.length === 0) return undefined
  const choices = matches.map((match, index) => {
    const start = match.index! + match[0].length
    const end = index + 1 < matches.length ? matches[index + 1]!.index! : question.length
    return question
      .slice(start, end)
      .trim()
      .replace(/[\s,;.]+$/, '')
  })
  return choices.every((choice) => choice.length > 0) ? { question: prompt, choices } : undefined
}

/** Models sometimes send `{question, choices}`; each choice becomes a one-click answer. */
function normalizePromptPayload(value: unknown): unknown {
  if (!isRecord(value) || value.components !== undefined || value.content !== undefined) {
    return value
  }
  if (componentType(value) !== undefined || 'children' in value) return value
  if (typeof value.question !== 'string' || value.question.trim().length === 0) return value
  const choices = Array.isArray(value.choices)
    ? value.choices.filter(
        (choice): choice is string => typeof choice === 'string' && choice.trim().length > 0,
      )
    : []
  const embedded = choices.length === 0 ? numberedChoices(value.question) : undefined
  const options = choices.length > 0 ? choices : (embedded?.choices ?? [])
  const control =
    options.length > 0
      ? {
          _type: 'Col',
          children: options.map((choice) => ({
            _type: 'Button',
            label: choice,
            _action: { type: 'answer', value: choice },
          })),
        }
      : { _type: 'Input', name: 'answer', required: true }
  return { question: embedded?.question ?? value.question, components: [control] }
}

type PromptSummary = { question?: string; choices: string[] }

/** Question text and radio choices from a normalized prompt payload. */
function promptSummary(node: unknown): PromptSummary {
  const record = isRecord(node) ? node : {}
  const question =
    typeof record.question === 'string' && record.question.trim().length > 0
      ? record.question
      : undefined
  const components = Array.isArray(record.components) ? record.components : []
  const control = components.length === 1 ? components[0] : undefined
  const buttonChoices = (node: unknown): string[] =>
    isRecord(node) && Array.isArray(node.children)
      ? node.children.flatMap((child) =>
          isRecord(child) && child._type === 'Button' && typeof child.label === 'string'
            ? [child.label]
            : [],
        )
      : []
  const choices =
    isRecord(control) && control._type === 'RadioGroup' && Array.isArray(control.options)
      ? control.options.flatMap((option) =>
          isRecord(option) && typeof option.label === 'string' ? [option.label] : [],
        )
      : isRecord(control) && (control._type === 'Col' || control._type === 'Row')
        ? buttonChoices(control)
        : Array.isArray(record.choices)
          ? record.choices.filter((choice): choice is string => typeof choice === 'string')
          : []
  return { question, choices }
}

/**
 * Builds the component allowlist. Entries may override a default or add a
 * custom component; any type outside the result is never rendered.
 */
export function createGenerativeLibrary(
  custom: GenerativeUILibrary = {},
): GenerativeUILibrary {
  return {
    ...generativeSchemaLibrary,
    Input: { ...generativeSchemaLibrary.Input!, render: fieldRenderer('Input') },
    Select: { ...generativeSchemaLibrary.Select!, render: fieldRenderer('Select') },
    DatePicker: {
      ...generativeSchemaLibrary.DatePicker!,
      render: fieldRenderer('DatePicker'),
    },
    Markdown: {
      ...generativeSchemaLibrary.Markdown!,
      render: ({ value }) => <SanitizedMarkdown value={value} />,
    },
    Image: {
      ...generativeSchemaLibrary.Image!,
      render: ({ src, alt }) => <OfflineImage src={src} alt={alt} />,
    },
    Map: {
      ...generativeSchemaLibrary.Map!,
      render: ({ places }) => <OfflineMap places={places} />,
    },
    Table: {
      ...generativeSchemaLibrary.Table!,
      render: (props) => (
        <div className="generative-ui__table-wrap">
          {generativeSchemaLibrary.Table!.render(props)}
        </div>
      ),
    },
    ...custom,
  }
}

/** The default offline-safe vocabulary the model renders against. */
export const generativeLibrary = createGenerativeLibrary()

function componentType(value: Record<string, unknown>): unknown {
  return value._type ?? value.$type ?? (typeof value.component === 'string' ? value.component : undefined)
}

function serverComponents(value: unknown): unknown[] | null {
  if (Array.isArray(value)) return value
  if (typeof value !== 'string') return null
  try {
    const parsed: unknown = JSON.parse(value)
    return Array.isArray(parsed) ? parsed : null
  } catch {
    return null
  }
}

/** Accepts the plugin's `{content, components}` wrapper and legacy dialects. */
export function normalizeGenerativePayload(value: unknown): unknown {
  if (!isRecord(value)) return value
  const components = serverComponents(value.components)
  if (
    !components ||
    componentType(value) !== undefined ||
    'children' in value ||
    (value.content !== undefined && typeof value.content !== 'string')
  ) {
    return value
  }
  const text =
    typeof value.content === 'string'
      ? value.content
      : typeof value.question === 'string'
        ? value.question
        : undefined
  return {
    children: text ? [{ _type: 'Text', value: text }, ...components] : [...components],
  }
}

const MAX_UI_BYTES = 256 * 1024
const MAX_UI_DEPTH = 32

type UnavailableReason = 'truncated' | 'invalid' | 'oversized' | 'unsupported' | 'rendering'

const FALLBACK_REASONS: Record<UnavailableReason, string> = {
  truncated: 'the payload was truncated',
  invalid: 'the payload is invalid',
  oversized: 'the payload exceeds the size or nesting limit',
  unsupported: 'it contains an unsupported component',
  rendering: 'rendering failed',
}

function GenerativeFallback({ reason }: { reason: UnavailableReason }) {
  return (
    <p className="generative-ui__fallback" role="note">
      Interactive block unavailable: {FALLBACK_REASONS[reason]}.
    </p>
  )
}

const COMPONENT_TYPES = new Map(
  Object.keys(generativeLibrary).map((name) => [name.toLowerCase(), name]),
)

function normalizeNodes(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(normalizeNodes)
  if (!isRecord(value)) return value

  const props = isRecord(value.props) ? value.props : {}
  const normalized: Record<string, unknown> = { ...props }
  for (const [key, child] of Object.entries(value)) {
    if (['_type', '$type', 'component', 'type', 'props', 'children'].includes(key)) continue
    normalized[key] = child
  }

  const type = componentType(value) ?? value.type
  if (type !== undefined) {
    normalized._type =
      typeof type === 'string' ? (COMPONENT_TYPES.get(type.toLowerCase()) ?? type) : type
  }
  const children = 'children' in value ? value.children : props.children
  if (children !== undefined) normalized.children = normalizeNodes(children)
  if (normalized._type === 'Text' && typeof value.content === 'string' && !('value' in normalized)) {
    normalized.value = value.content
  }
  return normalized
}

function validateShape(value: unknown): UnavailableReason | null {
  const stack: Array<{ value: unknown; depth: number }> = [{ value, depth: 0 }]
  while (stack.length > 0) {
    const item = stack.pop()!
    if (item.depth > MAX_UI_DEPTH) return 'oversized'
    if (Array.isArray(item.value)) {
      for (const child of item.value) stack.push({ value: child, depth: item.depth + 1 })
      continue
    }
    if (isRecord(item.value)) {
      const type = componentType(item.value)
      if (type !== undefined && typeof type !== 'string') return 'invalid'
      for (const child of Object.values(item.value)) {
        stack.push({ value: child, depth: item.depth + 1 })
      }
      continue
    }
    if (
      item.value !== null &&
      typeof item.value !== 'string' &&
      typeof item.value !== 'boolean' &&
      !(typeof item.value === 'number' && Number.isFinite(item.value))
    ) {
      return 'invalid'
    }
  }
  return null
}

function hasRenderableComponent(value: unknown): boolean {
  if (Array.isArray(value)) return value.some(hasRenderableComponent)
  if (!isRecord(value)) return false
  const type = componentType(value)
  if (typeof type === 'string' && Object.prototype.hasOwnProperty.call(generativeLibrary, type)) {
    return true
  }
  return 'children' in value && hasRenderableComponent(value.children)
}

type PreparedGenerativePayload =
  | { status: 'ready'; node: unknown; unsupported: boolean }
  | { status: 'unavailable'; reason: UnavailableReason }

export function prepareGenerativePayload(
  value: unknown,
  truncated: boolean,
): PreparedGenerativePayload {
  try {
    if (truncated) return { status: 'unavailable', reason: 'truncated' }
    if (!isRecord(value)) return { status: 'unavailable', reason: 'invalid' }
    const wrapped = normalizeGenerativePayload(value)
    const node = normalizeNodes(wrapped)
    const shapeFailure = validateShape(node)
    if (shapeFailure) return { status: 'unavailable', reason: shapeFailure }
    const encoded = JSON.stringify(node)
    if (typeof encoded !== 'string') return { status: 'unavailable', reason: 'invalid' }
    if (new TextEncoder().encode(encoded).byteLength > MAX_UI_BYTES) {
      return { status: 'unavailable', reason: 'oversized' }
    }
    if (!hasRenderableComponent(node) && !containsUnknownComponent(node)) {
      return { status: 'unavailable', reason: 'invalid' }
    }
    return { status: 'ready', node, unsupported: containsUnknownComponent(node) }
  } catch {
    return { status: 'unavailable', reason: 'invalid' }
  }
}

function containsUnknownComponent(value: unknown): boolean {
  if (Array.isArray(value)) return value.some(containsUnknownComponent)
  if (!isRecord(value)) return false
  const type = componentType(value)
  if (
    typeof type === 'string' &&
    !Object.prototype.hasOwnProperty.call(generativeLibrary, type)
  ) {
    return true
  }
  return 'children' in value && containsUnknownComponent(value.children)
}

function lastRecordedState(interactions: unknown): Record<string, unknown> | undefined {
  const entries = (interactions as { entries?: unknown } | undefined)?.entries
  if (!Array.isArray(entries)) return undefined
  for (let index = entries.length - 1; index >= 0; index -= 1) {
    const entry = entries[index]
    if (!isRecord(entry) || entry.type !== 'state' || !isRecord(entry.payload)) continue
    return entry.payload
  }
  return undefined
}

function answerSummary(result: unknown): string | undefined {
  if (!isRecord(result)) return undefined
  if (!Object.hasOwn(result, 'value')) return undefined
  const value = result.value
  if (typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean') {
    return String(value)
  }
  if (value === null) return 'none'
  if (Array.isArray(value)) return value.map(String).join(', ')
  if (isRecord(value)) {
    const entries = Object.entries(value)
    return entries.length === 1
      ? String(entries[0]![1])
      : entries.map(([key, entry]) => `${key}: ${String(entry)}`).join(' · ')
  }
  return undefined
}

function StaticPrompt({ prompt, answer }: { prompt: PromptSummary; answer?: string }) {
  return (
    <div className="generative-ui__static" data-aui="static-prompt">
      {prompt.question !== undefined ? (
        <p className="generative-ui__static-question">{prompt.question}</p>
      ) : null}
      {answer !== undefined ? (
        <p className="generative-ui__answer" role="note">
          Answered: {answer}
        </p>
      ) : (
        <>
          {prompt.choices.length > 0 ? (
            <ul className="generative-ui__static-choices">
              {prompt.choices.map((choice) => (
                <li key={choice}>{choice}</li>
              ))}
            </ul>
          ) : null}
          <p className="generative-ui__note" role="note">
            Not answered.
          </p>
        </>
      )}
    </div>
  )
}

function GenerativeFrame({
  title,
  display,
  result,
  children,
}: {
  title?: unknown
  display?: unknown
  result?: unknown
  children: ReactNode
}) {
  return (
    <div
      className={
        display === 'standalone' ? 'generative-ui generative-ui--standalone' : 'generative-ui'
      }
      data-display={display === 'standalone' ? 'standalone' : 'inline'}
    >
      {typeof title === 'string' && title.length > 0 ? (
        <p className="generative-ui__title">{title}</p>
      ) : null}
      {children}
      {result !== undefined && answerSummary(result) ? (
        <p className="generative-ui__answer" role="note">
          Answered: {answerSummary(result)}
        </p>
      ) : null}
    </div>
  )
}

export interface GenerativeToolkitOptions {
  library?: GenerativeUILibrary
  respond(
    toolCallId: string,
    responseType: 'answer' | 'spec_validation',
    payload: Record<string, unknown>,
  ): Promise<boolean>
  recordResult(toolCallId: string, result: unknown): void
  /** Surfaces a retryable send failure next to the prompt form. */
  onRespondError?(toolCallId: string, message: string): void
}

export function createGenerativeToolkit(options: GenerativeToolkitOptions): {
  toolkit: Record<string, ToolDefinition>
  dispose(): void
} {
  const submitted = new Set<string>()
  const library = options.library ?? generativeLibrary
  const presentGenerative = new JSONGenerativeUI({ library })

  const answerFor = (toolCallId: string) => async ({
    payload,
  }: {
    payload: Record<string, unknown>
  }) => {
    if (submitted.has(toolCallId)) return undefined
    submitted.add(toolCallId)
    const value = Object.hasOwn(payload, '$input') ? payload.$input : payload.value
    const body = { value: value === undefined ? null : value }
    try {
      if (!(await options.respond(toolCallId, 'answer', body))) {
        // A definitive rejection is not retried; keep the submitted marker so the
        // form becomes read-only instead of inviting another attempt.
        return undefined
      }
      options.recordResult(toolCallId, body)
      return body
    } catch (error) {
      // Keep the prompt usable: a transport failure is retryable.
      submitted.delete(toolCallId)
      options.onRespondError?.(
        toolCallId,
        error instanceof Error ? error.message : 'The answer could not be sent. Try again.',
      )
      return undefined
    }
  }

  // Each rendered prompt owns its registry, bound to its own tool-call id. Forms are
  // memoized per id so re-rendering does not remount them, and a later run that reuses
  // an id gets a fresh instance once the old prompt becomes inactive.
  const promptInstances = new Map<
    string,
    ReturnType<InstanceType<typeof JSONGenerativeUI>['promptUser']>
  >()
  const promptFor = (toolCallId: string) => {
    let instance = promptInstances.get(toolCallId)
    if (!instance) {
      const answer = answerFor(toolCallId)
      const generative = new JSONGenerativeUI({
        library,
        // Models may use assistant-ui's `resume` action name for prompt forms.
        actions: createActionRegistry({ answer, resume: answer }),
      })
      instance = generative.promptUser()
      promptInstances.set(toolCallId, instance)
    }
    return instance
  }

  const present = presentGenerative.present()
  const promptTool = presentGenerative.promptUser()
  const renderPresent = present.render
  const toolkit: Record<string, ToolDefinition> = {
    present: {
      ...(present as unknown as ToolDefinition),
      render: (props) => {
        const prepared = prepareGenerativePayload(
          props.args,
          props.providerMetadata?.hermes?.truncated === true,
        )
        return (
          <GenerativeFrame title={props.args.title} display={props.args.display}>
            {prepared.status === 'unavailable' ? (
              <GenerativeFallback reason={prepared.reason} />
            ) : (
              <>
                {createElement(renderPresent as ComponentType<any>, {
                  ...props,
                  args: prepared.node,
                })}
                {prepared.unsupported ? <GenerativeFallback reason="unsupported" /> : null}
              </>
            )}
          </GenerativeFrame>
        )
      },
    },
    render_spec: {
      type: 'frontend',
      description: 'Render a validated stateful spec and return validation feedback.',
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
      render: (props: any) => {
        const availability = useContext(GenerativeUiAvailabilityContext)
        const active =
          (availability === null || availability.has(props.toolCallId)) &&
          props.result === undefined
        return (
          <GenerativeFrame title={props.args.title} display={props.args.display}>
            <Suspense
              fallback={
                <p className="generative-ui__pending" role="note">
                  Rendering spec…
                </p>
              }
            >
              <LazySpecTool
                toolCallId={props.toolCallId}
                args={props.args}
                active={active}
                initialState={
                  lastRecordedState(props.unstable_interactions) ??
                  (isRecord(props.providerMetadata?.hermes?.uiState)
                    ? (props.providerMetadata.hermes.uiState as Record<string, unknown>)
                    : undefined)
                }
                respond={options.respond}
                recordResult={options.recordResult}
                recordInteraction={props.unstable_recordInteraction}
              />
            </Suspense>
            {!active && props.result === undefined ? (
              <p className="generative-ui__note" role="note">
                This spec is no longer active.
              </p>
            ) : null}
          </GenerativeFrame>
        )
      },
    },
    prompt_user: {
      ...(promptTool as unknown as ToolDefinition),
      render: (props) => {
        const availability = useContext(GenerativeUiAvailabilityContext)
        const interactive = availability === null || availability.has(props.toolCallId)
        if (!interactive) {
          submitted.delete(props.toolCallId)
          promptInstances.delete(props.toolCallId)
        }
        const promptUser = promptFor(props.toolCallId)
        const payload = normalizePromptPayload(props.args)
        const summary = promptSummary(payload)
        const prepared = prepareGenerativePayload(
          payload,
          props.providerMetadata?.hermes?.truncated === true,
        )
        const staticView =
          prepared.status === 'ready' && (!interactive || props.result !== undefined)
        const content =
          prepared.status === 'unavailable' ? (
            <GenerativeFallback reason={prepared.reason} />
          ) : staticView ? (
            <StaticPrompt prompt={summary} answer={answerSummary(props.result)} />
          ) : (
            <>
              {createElement(promptUser.render as ComponentType<any>, {
                ...props,
                args: withPromptSubmit(prepared.node),
              })}
              {prepared.unsupported ? <GenerativeFallback reason="unsupported" /> : null}
            </>
          )
        return (
          <GenerativeFrame
            title={props.args.title}
            display={props.args.display}
            result={staticView ? undefined : props.result}
          >
            {staticView || interactive || props.result !== undefined ? (
              content
            ) : (
              <>
                <fieldset className="generative-ui__controls" disabled>
                  {content}
                </fieldset>
                <p className="generative-ui__note" role="note">
                  This prompt is no longer available.
                </p>
              </>
            )}
          </GenerativeFrame>
        )
      },
    },
  }
  return {
    toolkit,
    dispose: () => {
      submitted.clear()
      promptInstances.clear()
    },
  }
}
