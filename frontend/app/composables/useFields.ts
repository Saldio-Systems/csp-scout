import type { FieldDef, Op } from '~/utils/types'

export const useFieldList = () => useState<FieldDef[]>('fields', () => [])

export async function loadFields() {
  const list = useFieldList()
  if (!list.value.length) list.value = await api<FieldDef[]>('/api/fields')
  return list.value
}

export const OP_LABEL: Record<Op, string> = {
  eq: 'ist', neq: 'ist nicht', in: 'ist', not_in: 'ist nicht', contains: 'enthält', starts_with: 'beginnt mit', exists: 'vorhanden',
}

export function fieldLabel(name: string) {
  if (name.startsWith('tag.')) return `Tag ${name.slice(4)}`
  return useFieldList().value.find((f) => f.name === name)?.label ?? name
}

/** Human value: kinds and booleans in words, empty as "(leer)". */
export function valueLabel(field: string, v: unknown): string {
  if (v === '' || v == null) return '(leer)'
  if (field === 'blocked_kind') return KIND_LABEL[String(v)] ?? String(v)
  if (field === 'is_noise') return v ? 'ja' : 'nein'
  if (field === 'disposition') return v === 'enforce' ? 'blockiert (enforce)' : v === 'report' ? 'nur gemeldet (report-only)' : String(v)
  return String(v)
}
