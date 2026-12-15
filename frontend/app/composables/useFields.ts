import type { FieldDef, Op } from '~/utils/types'

export const useFieldList = () => useState<FieldDef[]>('fields', () => [])

/** Fields of the logs page (Sentry logs); attributes are `attr.<key>`. */
export const useLogFieldList = () => useState<FieldDef[]>('log-fields', () => [])

export async function loadLogFields() {
  const list = useLogFieldList()
  if (!list.value.length) list.value = await api<FieldDef[]>('/api/logs/fields')
  return list.value
}

export async function loadFields() {
  const list = useFieldList()
  if (!list.value.length) list.value = await api<FieldDef[]>('/api/fields')
  return list.value
}

export const OP_LABEL: Record<Op, string> = {
  eq: t('op.is'), neq: t('op.isNot'), in: t('op.is'), not_in: t('op.isNot'), contains: t('op.contains'), starts_with: t('op.startsWith'), exists: t('op.exists'),
}

export function fieldLabel(name: string) {
  if (name.startsWith('tag.')) return `Tag ${name.slice(4)}`
  if (name.startsWith('attr.')) return name.slice(5)
  if (has(`field.${name}`)) return t(`field.${name}`)
  return useFieldList().value.find((f) => f.name === name)?.label ?? name
}

/** Human value: kinds and booleans in words, empty as "(empty)". */
export function valueLabel(field: string, v: unknown): string {
  if (v === '' || v == null) return t('value.empty')
  if (field === 'blocked_kind') return KIND_LABEL[String(v)] ?? String(v)
  if (field === 'is_noise') return v ? t('common.yes') : t('common.no')
  if (field === 'report_type' && has(`reportType.${v}`)) return t(`reportType.${v}`)
  if (field === 'disposition') return v === 'enforce' ? t('value.enforce') : v === 'report' ? t('value.report') : String(v)
  return String(v)
}
