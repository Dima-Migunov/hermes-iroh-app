import { defaultGenerativeUILibrary } from '@assistant-ui/generative-ui/spec'
import type { GenerativeUILibrary } from '@assistant-ui/generative-ui/react'

/**
 * Schema side of the registry, importable without JSX so the contract
 * generator and the renderer share one allowlist.
 *
 * Add custom components here first; then override their `render` in
 * `generativeUi.tsx` if the default structural renderer is not enough.
 */
export const customGenerativeComponents: GenerativeUILibrary = {}

export const generativeSchemaLibrary: GenerativeUILibrary = {
  ...defaultGenerativeUILibrary,
  ...customGenerativeComponents,
}
