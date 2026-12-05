import { describe, expect, it } from 'vitest'
import type { ModelProvider } from '@shared/protocol'
import { filterModelProviders } from '@renderer/modelPicker'

const providers: ModelProvider[] = [
  {
    slug: 'openai',
    name: 'OpenAI',
    models: ['gpt-5.1', 'gpt-5.1-mini', 'o4'],
    totalModels: 3,
    isCurrent: true,
  },
  {
    slug: 'anthropic',
    name: 'Anthropic',
    models: ['claude-sonnet', 'claude-opus'],
    totalModels: 2,
    isCurrent: false,
  },
  {
    slug: 'qwen',
    name: 'Qwen Cloud',
    models: ['Qwen/Qwen3.7-Flash'],
    totalModels: 1,
    isCurrent: false,
  },
]

function models(query: string): string[] {
  return filterModelProviders(providers, query).flatMap((provider) => provider.models)
}

describe('filterModelProviders', () => {
  it('keeps every provider and model for an empty query', () => {
    expect(filterModelProviders(providers, '')).toBe(providers)
    expect(filterModelProviders(providers, '   ')).toBe(providers)
  })

  it('matches a model id case-insensitively', () => {
    expect(models('qwen')).toEqual(['Qwen/Qwen3.7-Flash'])
    expect(models('SONNET')).toEqual(['claude-sonnet'])
  })

  it('matches a provider name and keeps all of its models', () => {
    expect(models('anthropic')).toEqual(['claude-sonnet', 'claude-opus'])
    expect(models('qwen cloud')).toEqual(['Qwen/Qwen3.7-Flash'])
  })

  it('ignores spaces and punctuation in both query and candidate', () => {
    expect(models('gpt51')).toEqual(['gpt-5.1', 'gpt-5.1-mini'])
    expect(models('qwen/qwen3.7-flash')).toEqual(['Qwen/Qwen3.7-Flash'])
  })

  it('returns nothing when no model or provider matches', () => {
    expect(filterModelProviders(providers, 'zzz')).toEqual([])
  })
})
