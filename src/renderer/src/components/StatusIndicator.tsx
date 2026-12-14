import type { ConnectionStatus } from 'hermes-app-common'
import { connectionStatusLabel } from '../connection'

export function StatusIndicator({ status }: { status: ConnectionStatus }) {
  return (
    <div className="status" role="status" aria-live="polite">
      <span className={`status-dot status-dot--${status.state}`} aria-hidden="true" />
      <span className="status-label">{connectionStatusLabel(status)}</span>
      {status.message ? (
        <span className="status-message" title={status.message}>
          {status.message}
        </span>
      ) : null}
    </div>
  )
}
