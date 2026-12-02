import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import './index.css'
import App from './App.tsx'

let savedAppearance: string | null = null
try { savedAppearance = localStorage.getItem('document-archive.appearance') } catch { /* Use the system default when storage is unavailable. */ }
const initialMode = savedAppearance === 'light' || savedAppearance === 'dark' || savedAppearance === 'system' ? savedAppearance : 'system'
const initialTheme = initialMode === 'system' && window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : initialMode === 'system' ? 'light' : initialMode
document.documentElement.dataset.theme = initialTheme
document.documentElement.style.colorScheme = initialTheme

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
)
