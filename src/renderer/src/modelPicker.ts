import type { ModelProvider } from '@shared/protocol'

interface Normalized {
  spaced: string
  compact: string
}

function normalize(value: string): Normalized {
  const spaced = value
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, ' ')
    .trim()
    .replace(/\s+/g, ' ')
  return { spaced, compact: spaced.replace(/ /g, '') }
}

function matches(candidate: Normalized, needle: Normalized): boolean {
  return (
    candidate.spaced.includes(needle.spaced) ||
    candidate.compact.includes(needle.compact)
  )
}

/**
 * Case-insensitive, punctuation-insensitive filtering by model id, provider
 * name, or provider slug. A provider-name match keeps every model in the group.
 */
export function filterModelProviders(
  providers: ModelProvider[],
  query: string,
): ModelProvider[] {
  const needle = normalize(query)
  if (needle.spaced.length === 0) return providers

  const filtered: ModelProvider[] = []
  for (const provider of providers) {
    const providerMatches = matches(normalize(provider.name), needle) ||
      matches(normalize(provider.slug), needle)
    const models = providerMatches
      ? provider.models
      : provider.models.filter((model) => matches(normalize(model), needle))
    if (models.length > 0) {
      filtered.push(models === provider.models ? provider : { ...provider, models })
    }
  }
  return filtered
}
