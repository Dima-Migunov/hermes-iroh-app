import type { RefObject } from 'react'
import type { ConnectionStatus } from 'hermes-app-common'
import { SettingsPage, SettingsPanel } from 'hermes-app-common'
import type { ClientConfig } from '@shared/protocol'
import { ConnectionFields } from './ConnectionFields'

interface SettingsScreenProps {
  identity: string | null
  config: ClientConfig | null
  status: ConnectionStatus
  onSaveConnect: (config: ClientConfig) => Promise<ClientConfig>
  onCopy: (text: string) => Promise<void>
  onBack: () => void
  headingRef?: RefObject<HTMLHeadingElement | null>
}

export function SettingsScreen({
  identity,
  config,
  status,
  onSaveConnect,
  onCopy,
  onBack,
  headingRef,
}: SettingsScreenProps) {
  return (
    <SettingsPage onBack={onBack} headingRef={headingRef}>
      <SettingsPanel status={status} ticketConfigured={Boolean(config?.serverTicket?.trim())}>
        <ConnectionFields
          identity={identity}
          config={config}
          onSaveConnect={onSaveConnect}
          onCopy={onCopy}
        />
      </SettingsPanel>
    </SettingsPage>
  )
}
