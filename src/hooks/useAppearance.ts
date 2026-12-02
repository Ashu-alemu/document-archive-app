import { useCallback, useEffect, useState } from 'react'

export type AppearanceMode = 'light' | 'dark' | 'system'

const APPEARANCE_KEY = 'document-archive.appearance'

function storedMode(): AppearanceMode {
  try {
    const value = localStorage.getItem(APPEARANCE_KEY)
    return value === 'light' || value === 'dark' || value === 'system' ? value : 'system'
  } catch { return 'system' }
}

function applyMode(mode: AppearanceMode, prefersDark: boolean) {
  const theme = mode === 'system' ? (prefersDark ? 'dark' : 'light') : mode
  document.documentElement.dataset.theme = theme
  document.documentElement.style.colorScheme = theme
}

export function useAppearance() {
  const [mode, setModeState] = useState<AppearanceMode>(storedMode)
  const setMode = useCallback((next: AppearanceMode) => {
    setModeState(next)
    try { localStorage.setItem(APPEARANCE_KEY, next) } catch { /* Storage may be unavailable in restricted webviews. */ }
  }, [])

  useEffect(() => {
    const media = window.matchMedia('(prefers-color-scheme: dark)')
    const update = () => applyMode(mode, media.matches)
    update()
    if (media.addEventListener) media.addEventListener('change', update)
    else media.addListener(update)
    return () => {
      if (media.removeEventListener) media.removeEventListener('change', update)
      else media.removeListener(update)
    }
  }, [mode])

  return { mode, setMode }
}
