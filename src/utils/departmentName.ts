const DEPARTMENT_NAME_PATTERN = /[\p{L}\p{N}]/u

export function normalizeDepartmentName(value: string): string | null {
  const name = value.trim()
  if (!name || [...name].length > 80 || !DEPARTMENT_NAME_PATTERN.test(name)) return null
  return name
}
