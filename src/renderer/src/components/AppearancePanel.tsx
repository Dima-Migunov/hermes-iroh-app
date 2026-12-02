import { THEME_LABELS, useTheme, type ThemePreference } from '../theme'
import { Label } from '@/components/ui/label'

const OPTIONS: readonly ThemePreference[] = ['system', 'light', 'dark']

function ThemePreview({ theme }: { theme: ThemePreference }) {
  if (theme === 'system') {
    return (
      <span className="appearance-preview appearance-preview--system" aria-hidden="true">
        <svg viewBox="0 0 24 24" width="26" height="26" focusable="false">
          <rect
            x="3"
            y="4"
            width="18"
            height="12"
            rx="2"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.6"
          />
          <path
            d="M8 20h8M12 16v4"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.6"
            strokeLinecap="round"
          />
        </svg>
      </span>
    )
  }

  return (
    <span className={`appearance-preview appearance-preview--${theme}`} aria-hidden="true">
      <span className="appearance-preview-sidebar" />
      <span className="appearance-preview-main">
        <span className="appearance-preview-line appearance-preview-line--short" />
        <span className="appearance-preview-line" />
        <span className="appearance-preview-line appearance-preview-line--accent" />
      </span>
    </span>
  )
}

export function AppearancePanel() {
  const { preference, setPreference } = useTheme()

  return (
    <section className="panel appearance-panel" aria-labelledby="appearance-heading">
      <h2 id="appearance-heading">Appearance</h2>
      <p className="field-help">Choose how Hermes looks on this device.</p>
      <div className="appearance-options" role="radiogroup" aria-labelledby="appearance-heading">
        {OPTIONS.map((option) => (
          <Label
            key={option}
            className={`appearance-option${
              preference === option ? ' appearance-option--selected' : ''
            }`}
          >
            <input
              className="appearance-input"
              type="radio"
              name="theme"
              value={option}
              checked={preference === option}
              onChange={() => setPreference(option)}
            />
            <ThemePreview theme={option} />
            <span className="appearance-label">
              {THEME_LABELS[option]}
              <svg
                className="appearance-check"
                viewBox="0 0 24 24"
                width="14"
                height="14"
                aria-hidden="true"
                focusable="false"
              >
                <path
                  d="m5 12 5 5L20 7"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2.4"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                />
              </svg>
            </span>
          </Label>
        ))}
      </div>
    </section>
  )
}
