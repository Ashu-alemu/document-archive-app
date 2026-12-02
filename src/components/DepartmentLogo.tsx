import { useState } from 'react'
import type { Department } from '../types/department'

export function DepartmentLogo({ department, className = '' }: { department: Pick<Department, 'logoDataUrl' | 'icon'>; className?: string }) {
  const [failed, setFailed] = useState(false)
  if (department.logoDataUrl && !failed) return <img className={className} src={department.logoDataUrl} alt="" onError={() => setFailed(true)} />
  return <span className={`${className} department-logo-fallback`.trim()} aria-hidden="true">{department.icon || '✦'}</span>
}
