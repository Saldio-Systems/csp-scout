import type { AlertTrigger, Cond, FieldDef } from '~/utils/types'

export const TRIGGERS: AlertTrigger[] = ['issue.new', 'issue.regressed', 'issue.high_risk', 'issue.escalating', 'host.new', 'threshold', 'anomaly']
export const isEventTrigger = (tr: AlertTrigger) => tr !== 'threshold' && tr !== 'anomaly'

const ISSUE_FIELDS = ['directive', 'blocked_kind', 'blocked_host', 'document_host', 'source_file', 'report_type', 'level']

/** Fields a rule with this trigger may filter on, as the backend checks it; undefined: all. */
export function ruleFields(trigger: AlertTrigger, fields: FieldDef[]): string[] | undefined {
  if (trigger.startsWith('issue.')) return ISSUE_FIELDS
  if (trigger === 'host.new') return ['blocked_host']
  if (trigger === 'anomaly') return fields.filter((f) => f.rollup).map((f) => f.name)
  return undefined
}

/** Set by "Create alert" in the explorer, read once by the alerts page. */
export const useAlertDraft = () => useState<Cond[] | null>('alert-draft', () => null)

/** i18n keys cannot contain dots: issue.new -> issue_new. */
export const triggerLabel = (tr: AlertTrigger) => t(`alerts.triggers.${tr.replace('.', '_')}`)
export const triggerHelp = (tr: AlertTrigger) => t(`alerts.triggerHelp.${tr.replace('.', '_')}`)
