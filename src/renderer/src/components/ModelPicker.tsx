import { useEffect, useRef, useState } from 'react'
import { XIcon } from 'lucide-react'
import type { ModelCatalog } from '@shared/protocol'
import { filterModelProviders } from '../modelPicker'
import { Button } from './ui/button'
import {
  Command,
  CommandDialog,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from './ui/command'

interface ModelPickerProps {
  open: boolean
  catalog: ModelCatalog | null
  loading: boolean
  error: string | null
  selecting: boolean
  onClose: () => void
  onSelect: (model: string, provider: string) => void
}

export function ModelPicker({
  open,
  catalog,
  loading,
  error,
  selecting,
  onClose,
  onSelect,
}: ModelPickerProps) {
  const [query, setQuery] = useState('')
  const inputRef = useRef<HTMLInputElement>(null)

  // The dialog unmounts between opens, so every open starts from the same
  // focused, empty search field.
  useEffect(() => {
    if (!open) {
      setQuery('')
      return
    }
    const frame = requestAnimationFrame(() => inputRef.current?.focus())
    return () => cancelAnimationFrame(frame)
  }, [open])

  if (!open) return null

  const available = catalog
    ? catalog.providers.filter((provider) => provider.models.length > 0)
    : []
  const providers = filterModelProviders(available, query)
  const currentProvider = catalog?.currentProvider ?? ''
  const currentModel = catalog?.currentModel ?? ''

  return (
    <CommandDialog
      open
      title="Select model"
      description="Search the gateway model catalog"
      showCloseButton
      className="model-picker-dialog"
      contentProps={{ initialFocus: inputRef }}
      onOpenChange={(nextOpen) => {
        if (!nextOpen) onClose()
      }}
    >
      <Command shouldFilter={false}>
        <div className="model-picker-header">
          <p className="model-picker-title">Select model</p>
          <Button type="button" className="model-picker-cancel" onClick={onClose}>
            Cancel
          </Button>
        </div>
        <div className="model-picker-search">
          <CommandInput
            ref={inputRef}
            value={query}
            onValueChange={setQuery}
            placeholder="Search models and providers…"
            aria-label="Search models"
          />
          {query ? (
            <button
              type="button"
              className="model-picker-clear"
              aria-label="Clear search"
              onClick={() => {
                setQuery('')
                inputRef.current?.focus()
              }}
            >
              <XIcon size={16} aria-hidden="true" />
            </button>
          ) : null}
        </div>
        <CommandList>
          {loading && !catalog ? (
            <p className="model-picker-status" role="status">
              Loading models…
            </p>
          ) : null}
          {error ? (
            <p className="model-picker-error" role="alert">
              {error}
            </p>
          ) : null}
          {selecting ? (
            <p className="model-picker-status" role="status">
              Switching…
            </p>
          ) : null}
          {!loading && catalog !== null && available.length === 0 ? (
            <p className="model-picker-empty">No models available</p>
          ) : null}
          {available.length > 0 && providers.length === 0 ? (
            <p className="model-picker-empty">No matching models</p>
          ) : null}
          {providers.map((provider) => (
            <CommandGroup key={provider.slug} heading={provider.name || provider.slug}>
              {provider.models.map((model) => {
                const current =
                  model === currentModel &&
                  (currentProvider.length === 0 || provider.slug === currentProvider)
                return (
                  <CommandItem
                    key={`${provider.slug}:${model}`}
                    value={`${provider.slug} ${provider.name} ${model}`}
                    data-checked={current}
                    disabled={selecting}
                    onSelect={() => onSelect(model, provider.slug)}
                  >
                    <span className="model-picker-model">{model}</span>
                  </CommandItem>
                )
              })}
            </CommandGroup>
          ))}
        </CommandList>
        <p className="model-picker-hint" aria-hidden="true">
          ↑↓ navigate · Enter select · Esc close
        </p>
      </Command>
    </CommandDialog>
  )
}
