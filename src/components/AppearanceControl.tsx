import { useState } from 'react'
import type { AppearanceMode } from '../hooks/useAppearance'

export function AppearanceControl({ mode, onChange }: { mode: AppearanceMode; onChange: (mode: AppearanceMode) => void }) {
  const [open, setOpen] = useState(false)
  const label = mode === 'system' ? 'System' : mode === 'dark' ? 'Dark' : 'Light'
  return <div className="portal-appearance"><button type="button" className="portal-appearance-button" aria-label="Choose appearance" aria-expanded={open} onClick={() => setOpen(current => !current)}><span aria-hidden="true">◐</span><span>{label}</span><span aria-hidden="true">⌄</span></button>{open && <div className="portal-appearance-menu" role="menu" aria-label="Appearance mode">{([['light', '☀', 'Light'], ['dark', '☾', 'Dark'], ['system', '◐', 'System']] as const).map(([nextMode, icon, nextLabel]) => <button key={nextMode} type="button" role="menuitemradio" aria-checked={mode === nextMode} className={mode === nextMode ? 'selected' : ''} onClick={() => { onChange(nextMode); setOpen(false) }}><span aria-hidden="true">{icon}</span><span>{nextLabel}</span>{mode === nextMode && <span aria-hidden="true">✓</span>}</button>)}</div>}</div>
}
