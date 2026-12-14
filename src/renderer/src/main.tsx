import githubDark from 'highlight.js/styles/github-dark.css?url'
import githubLight from 'highlight.js/styles/github.css?url'
import { registerHighlightStyles } from 'hermes-app-common'
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import App from './App'
import './styles.css'

registerHighlightStyles({ dark: githubDark, light: githubLight })

const container = document.getElementById('root')
if (!container) throw new Error('Root element was not found.')

createRoot(container).render(
  <StrictMode>
    <App />
  </StrictMode>,
)
