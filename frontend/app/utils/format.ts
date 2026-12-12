const nf = new Intl.NumberFormat('de-CH')
const compact = new Intl.NumberFormat('de-CH', { notation: 'compact', maximumFractionDigits: 1 })

export const num = (n: number | null | undefined) => (n == null ? '–' : nf.format(n))
export const short = (n: number | null | undefined) => (n == null ? '–' : n < 10_000 ? nf.format(n) : compact.format(n))
export const pct = (part: number, whole: number) => (whole ? `${((part / whole) * 100).toFixed(part / whole < 0.1 ? 1 : 0)} %` : '–')

export function dateTime(iso: string | null | undefined) {
  if (!iso) return '–'
  return new Date(iso).toLocaleString('de-CH', { dateStyle: 'short', timeStyle: 'medium' })
}

const rtf = new Intl.RelativeTimeFormat('de', { numeric: 'auto' })
export function ago(iso: string | null | undefined) {
  if (!iso) return '–'
  const s = (new Date(iso).getTime() - Date.now()) / 1000
  const a = Math.abs(s)
  if (a < 45) return 'gerade eben'
  if (a < 3600) return rtf.format(Math.round(s / 60), 'minute')
  if (a < 86400) return rtf.format(Math.round(s / 3600), 'hour')
  return rtf.format(Math.round(s / 86400), 'day')
}

/** Change against the previous period: +x % / -x %, or "neu". */
export function delta(cur: number, prev: number) {
  if (!prev) return cur ? { text: 'neu', dir: 1 } : { text: '±0', dir: 0 }
  const d = (cur - prev) / prev
  return { text: `${d > 0 ? '+' : ''}${(d * 100).toFixed(Math.abs(d) < 0.1 ? 1 : 0)} %`, dir: Math.sign(d) }
}

export const KIND_LABEL: Record<string, string> = {
  inline: 'Inline-Code', eval: 'eval()', 'wasm-eval': 'WASM eval', self: 'Eigener Origin', data: 'data:-URL',
  blob: 'blob:-URL', host: 'Fremder Host', extension: 'Browser-Erweiterung', 'mixed-content': 'Mixed Content',
  'trusted-types-sink': 'Trusted Types (Sink)', 'trusted-types-policy': 'Trusted Types (Policy)',
  filesystem: 'filesystem:', about: 'about:', other: 'Andere', unknown: 'Unbekannt',
}

export const STATUS: Record<string, { label: string; color: 'error' | 'warning' | 'info' | 'success' | 'neutral' }> = {
  new: { label: 'Neu', color: 'info' },
  investigating: { label: 'In Prüfung', color: 'warning' },
  resolved: { label: 'Gelöst', color: 'success' },
  ignored: { label: 'Ignoriert', color: 'neutral' },
  regressed: { label: 'Regression', color: 'error' },
}

export const PALETTE = ['#6366f1', '#f59e0b', '#10b981', '#f43f5e', '#0ea5e9', '#a855f7', '#84cc16', '#71717a']
