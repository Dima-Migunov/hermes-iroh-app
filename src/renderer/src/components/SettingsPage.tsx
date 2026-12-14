import { useEffect, useRef, type RefObject } from 'react'
import type { ConnectionStatus } from 'hermes-app-common'
import type { ClientConfig } from '@shared/protocol'
import { AppearancePanel } from 'hermes-app-common'
import { SettingsPanel } from './SettingsPanel'
import { StatusIndicator } from './StatusIndicator'
import { Button } from 'hermes-app-common'

interface SettingsPageProps {
  identityNodeId: string | null
  config: ClientConfig | null
  status: ConnectionStatus
  onSaveConnect: (config: ClientConfig) => Promise<ClientConfig>
  onCopy: (text: string) => Promise<void>
  onBack: () => void
  headingRef?: RefObject<HTMLHeadingElement | null>
}

export function SettingsPage({
  identityNodeId,
  config,
  status,
  onSaveConnect,
  onCopy,
  onBack,
  headingRef,
}: SettingsPageProps) {
  const localHeadingRef = useRef<HTMLHeadingElement>(null)

  useEffect(() => {
    (headingRef ?? localHeadingRef).current?.focus()
  }, [headingRef])

  return (
    <section className="settings-page" aria-labelledby="settings-page-heading">
      <div className="settings-page-content">
        <div className="settings-page-header">
          <Button type="button" className="secondary-button" onClick={onBack}>
            Back
          </Button>
          <h2 id="settings-page-heading" ref={headingRef ?? localHeadingRef} tabIndex={-1}>
            Settings
          </h2>
        </div>

        <StatusIndicator status={status} />

        <SettingsPanel
          identityNodeId={identityNodeId}
          config={config}
          onSaveConnect={onSaveConnect}
          onCopy={onCopy}
        />

        <AppearancePanel />
      </div>
    </section>
  )
}
