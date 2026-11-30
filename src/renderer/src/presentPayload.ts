import {
  defaultGenerativeUILibrary,
  type GenerativeUILibrary,
} from '@assistant-ui/generative-ui/react'

const MAX_PRESENT_BYTES = 256 * 1024
const MAX_PRESENT_DEPTH = 32

export type PresentUnavailableReason =
  | 'truncated'
  | 'invalid'
  | 'oversized'
  | 'unsupported'
  | 'rendering'

export const presentLibrary: GenerativeUILibrary = {
  Text: defaultGenerativeUILibrary.Text!,
  Card: defaultGenerativeUILibrary.Card!,
  Table: defaultGenerativeUILibrary.Table!,
  Chart: defaultGenerativeUILibrary.Chart!,
  Form: defaultGenerativeUILibrary.Form!,
  Input: defaultGenerativeUILibrary.Input!,
  Select: defaultGenerativeUILibrary.Select!,
  RadioGroup: defaultGenerativeUILibrary.RadioGroup!,
  CheckboxGroup: defaultGenerativeUILibrary.CheckboxGroup!,
  DatePicker: defaultGenerativeUILibrary.DatePicker!,
  Slider: defaultGenerativeUILibrary.Slider!,
  Button: defaultGenerativeUILibrary.Button!,
}

type PreparedPresentPayload =
  | { status: 'ready'; node: unknown; unsupported: boolean }
  | { status: 'unavailable'; reason: PresentUnavailableReason }

interface SanitizeState {
  invalid: boolean
  unsupported: boolean
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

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

function normalizeServerWrapper(value: Record<string, unknown>): Record<string, unknown> {
  const components = serverComponents(value.components)
  if (
    !components ||
    componentType(value) !== undefined ||
    'children' in value ||
    (value.content !== undefined && typeof value.content !== 'string')
  ) {
    return value
  }
  const children =
    typeof value.content === 'string' && value.content.length > 0
      ? [{ _type: 'Text', value: value.content }, ...components]
      : [...components]
  return { children }
}

const COMPONENT_TYPES = new Map(
  Object.keys(presentLibrary).map((name) => [name.toLowerCase(), name]),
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

function validateShape(value: unknown): PresentUnavailableReason | null {
  const stack: Array<{ value: unknown; depth: number }> = [{ value, depth: 0 }]
  while (stack.length > 0) {
    const item = stack.pop()!
    if (item.depth > MAX_PRESENT_DEPTH) return 'oversized'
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

function sanitize(value: unknown, state: SanitizeState): unknown {
  if (Array.isArray(value)) return value.map((child) => sanitize(child, state))
  if (!isRecord(value)) return value

  const type = componentType(value)
  if (type !== undefined) {
    if (typeof type !== 'string') {
      state.invalid = true
      return null
    }
    if (!Object.prototype.hasOwnProperty.call(presentLibrary, type)) {
      state.unsupported = true
      return null
    }
  }

  const result = { ...value }
  if ('children' in value) result.children = sanitize(value.children, state)
  return result
}

function hasRenderableComponent(value: unknown): boolean {
  if (Array.isArray(value)) return value.some(hasRenderableComponent)
  if (!isRecord(value)) return false
  const type = componentType(value)
  if (typeof type === 'string' && Object.prototype.hasOwnProperty.call(presentLibrary, type)) {
    return true
  }
  return 'children' in value && hasRenderableComponent(value.children)
}

function prepare(value: unknown, truncated: boolean): PreparedPresentPayload {
  if (truncated) return { status: 'unavailable', reason: 'truncated' }
  if (!isRecord(value)) return { status: 'unavailable', reason: 'invalid' }

  const payload = normalizeNodes(normalizeServerWrapper(value))
  const shapeFailure = validateShape(payload)
  if (shapeFailure) return { status: 'unavailable', reason: shapeFailure }

  try {
    const encoded = JSON.stringify(payload)
    if (typeof encoded !== 'string') return { status: 'unavailable', reason: 'invalid' }
    if (new TextEncoder().encode(encoded).byteLength > MAX_PRESENT_BYTES) {
      return { status: 'unavailable', reason: 'oversized' }
    }
  } catch {
    return { status: 'unavailable', reason: 'invalid' }
  }

  const state: SanitizeState = { invalid: false, unsupported: false }
  const node = sanitize(payload, state)
  if (state.invalid || (!hasRenderableComponent(node) && !state.unsupported)) {
    return { status: 'unavailable', reason: 'invalid' }
  }
  return { status: 'ready', node, unsupported: state.unsupported }
}

export function preparePresentPayload(
  value: unknown,
  truncated: boolean,
): PreparedPresentPayload {
  try {
    return prepare(value, truncated)
  } catch {
    return { status: 'unavailable', reason: 'invalid' }
  }
}
