import { intl, t } from './i18n'

const nf = new Intl.NumberFormat(intl)
const compact = new Intl.NumberFormat(intl, { notation: 'compact', maximumFractionDigits: 1 })

export const num = (n: number | null | undefined) => (n == null ? '–' : nf.format(n))
export const short = (n: number | null | undefined) => (n == null ? '–' : n < 10_000 ? nf.format(n) : compact.format(n))
export const pct = (part: number, whole: number) => (whole ? `${((part / whole) * 100).toFixed(part / whole < 0.1 ? 1 : 0)} %` : '–')

export function dateTime(iso: string | null | undefined) {
  if (!iso) return '–'
  return new Date(iso).toLocaleString(intl, { dateStyle: 'short', timeStyle: 'medium' })
}

const rtf = new Intl.RelativeTimeFormat(intl, { numeric: 'auto' })
export function ago(iso: string | null | undefined) {
  if (!iso) return '–'
  const s = (new Date(iso).getTime() - Date.now()) / 1000
  const a = Math.abs(s)
  if (a < 45) return t('time.justNow')
  if (a < 3600) return rtf.format(Math.round(s / 60), 'minute')
  if (a < 86400) return rtf.format(Math.round(s / 3600), 'hour')
  return rtf.format(Math.round(s / 86400), 'day')
}

/** Change against the previous period: +x % / -x %, or "new". */
export function delta(cur: number, prev: number) {
  if (!prev) return cur ? { text: t('time.new'), dir: 1 } : { text: '±0', dir: 0 }
  const d = (cur - prev) / prev
  return { text: `${d > 0 ? '+' : ''}${(d * 100).toFixed(Math.abs(d) < 0.1 ? 1 : 0)} %`, dir: Math.sign(d) }
}

export const KIND_LABEL: Record<string, string> = {
  inline: t('kind.inline'), eval: 'eval()', 'wasm-eval': 'WASM eval', self: t('kind.self'), data: t('kind.data'),
  blob: t('kind.blob'), host: t('kind.host'), extension: t('kind.extension'), 'mixed-content': 'Mixed Content',
  'trusted-types-sink': 'Trusted Types (Sink)', 'trusted-types-policy': 'Trusted Types (Policy)',
  filesystem: 'filesystem:', about: 'about:', other: t('kind.other'), unknown: t('kind.unknown'),
}

export const STATUS: Record<string, { label: string; color: 'error' | 'warning' | 'info' | 'success' | 'neutral' }> = {
  new: { label: t('status.new'), color: 'info' },
  investigating: { label: t('status.investigating'), color: 'warning' },
  resolved: { label: t('status.resolved'), color: 'success' },
  archived: { label: t('status.archived'), color: 'neutral' },
  regressed: { label: t('status.regressed'), color: 'error' },
  escalating: { label: t('status.escalating'), color: 'error' },
}

/** Marked as escalated: for a day, or until someone sets a status (ADR 0031). */
export const isEscalated = (i: Issue) => i.status === 'escalating'
  || (i.escalated_count != null && !!i.escalated_at && Date.now() - Date.parse(i.escalated_at) < 86_400_000)

/** Icon per issue type, in the command palette and lists. */
export const ISSUE_ICON: Record<string, string> = {
  csp: 'i-lucide-shield-alert', integrity: 'i-lucide-file-check', coep: 'i-lucide-box', coop: 'i-lucide-app-window',
  'permissions-policy': 'i-lucide-key-round', error: 'i-lucide-bug', feedback: 'i-lucide-message-square-text',
}

/** Every issue type, Reporting API types first (ADR 0025). */
export const REPORT_TYPES = ['csp', 'integrity', 'coep', 'coop', 'permissions-policy', 'error', 'feedback'] as const

/** The statuses of an issue that still needs work. */
export const OPEN_STATUSES = ['new', 'investigating', 'regressed', 'escalating'] as const

/** Error and feedback issues come from Sentry events; every other type from reports. */
export const isSentry = (type: string) => type === 'error' || type === 'feedback'

export const LEVEL: Record<string, { label: string; color: 'error' | 'warning' | 'info' | 'neutral' }> = {
  fatal: { label: t('level.fatal'), color: 'error' },
  error: { label: t('level.error'), color: 'error' },
  warning: { label: t('level.warning'), color: 'warning' },
  info: { label: t('level.info'), color: 'info' },
  debug: { label: t('level.debug'), color: 'neutral' },
}

/** Sentry log levels, quietest first, with a chart color each. */
export const LOG_LEVEL: Record<string, { label: string; color: 'error' | 'warning' | 'info' | 'neutral'; chart: string }> = {
  trace: { label: t('level.trace'), color: 'neutral', chart: '#a1a1aa' },
  debug: { label: t('level.debug'), color: 'neutral', chart: '#71717a' },
  info: { label: t('level.info'), color: 'info', chart: '#0ea5e9' },
  warn: { label: t('level.warning'), color: 'warning', chart: '#f59e0b' },
  error: { label: t('level.error'), color: 'error', chart: '#f43f5e' },
  fatal: { label: t('level.fatal'), color: 'error', chart: '#9f1239' },
}

export const RISK: Record<string, { label: string; color: 'error' | 'warning' | 'neutral' }> = {
  high: { label: t('risk.high'), color: 'error' },
  medium: { label: t('risk.medium'), color: 'warning' },
  low: { label: t('risk.low'), color: 'neutral' },
}

const RISK_REASONS = ['lookalike', 'exfil-sample', 'new-host', 'sensitive-page', 'suspicious-tld', 'suspicious-code', 'own-host', 'allowed-host']

/** A stored reason (`signal` or `signal:value`) in words; one this UI does not know as it is. */
export function riskReason(reason: string): string {
  const [signal = '', ...value] = reason.split(':')
  return RISK_REASONS.includes(signal) ? t(`risk.reasons.${signal}`, { value: value.join(':') }) : reason
}

export const PRIORITY: Record<string, string> = {
  high: t('priority.high'), medium: t('priority.medium'), low: t('priority.low'),
}

export const PALETTE = ['#6366f1', '#f59e0b', '#10b981', '#f43f5e', '#0ea5e9', '#a855f7', '#84cc16', '#71717a']

/** A span duration: ms below a second, else seconds. */
export function duration(ms: number | null | undefined) {
  if (ms == null) return '–'
  if (ms < 1000) return `${ms.toLocaleString(intl, { maximumFractionDigits: ms < 10 ? 2 : 1 })} ms`
  return `${(ms / 1000).toLocaleString(intl, { maximumFractionDigits: 2 })} s`
}

/** Web Vitals in display order, with Google's "good" and "poor" limits (web.dev/articles/vitals). */
export const VITALS = {
  lcp: { label: 'LCP', good: 2500, poor: 4000 },
  inp: { label: 'INP', good: 200, poor: 500 },
  cls: { label: 'CLS', good: 0.1, poor: 0.25 },
  fcp: { label: 'FCP', good: 1800, poor: 3000 },
  ttfb: { label: 'TTFB', good: 800, poor: 1800 },
} as const

/** CLS is a score, the others are milliseconds. */
export const vitalText = (v: keyof typeof VITALS, x: number | null | undefined) =>
  x == null ? '–' : v === 'cls' ? x.toLocaleString(intl, { maximumFractionDigits: 3 }) : duration(x)

export function vitalTone(v: keyof typeof VITALS, x: number | null | undefined) {
  if (x == null) return 'text-muted'
  return x <= VITALS[v].good ? 'text-success' : x <= VITALS[v].poor ? 'text-warning' : 'text-error'
}
