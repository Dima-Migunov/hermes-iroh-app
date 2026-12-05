export type ComposerAction = 'send' | 'newline' | 'none'

export interface ComposerKeyInput {
  key: string
  shiftKey: boolean
  isComposing?: boolean
}

export function composerAction(input: ComposerKeyInput): ComposerAction {
  if (input.key !== 'Enter' || input.isComposing) return 'none'
  return input.shiftKey ? 'newline' : 'send'
}

export function isSubmittable(text: string): boolean {
  return text.trim().length > 0
}

/** The filter text of a leading `/` token, or null when the draft is not one. */
export function slashCommandQuery(text: string): string | null {
  if (!text.startsWith('/') || /\s/.test(text)) return null
  return text.slice(1).toLowerCase()
}

export function matchesSlashCommand(
  command: { name: string; aliases: string[] },
  query: string,
): boolean {
  const matches = (value: string): boolean => value.toLowerCase().startsWith(query)
  return matches(command.name) || command.aliases.some(matches)
}

export interface CancelKeyInput {
  key: string
  isComposing?: boolean
}

export function isCancelKey(input: CancelKeyInput): boolean {
  return input.key === 'Escape' && !input.isComposing
}
