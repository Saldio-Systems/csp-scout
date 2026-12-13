import de from '~/locales/de'
import en from '~/locales/en'

const MESSAGES = { en, de }
export type Locale = keyof typeof MESSAGES

function detect(): Locale {
  const saved = localStorage.getItem('locale')
  if (saved === 'en' || saved === 'de') return saved
  return navigator.languages.some((l) => l.toLowerCase().startsWith('de')) ? 'de' : 'en'
}

/** Fixed for the page's lifetime: setLocale reloads, so module constants may call t() directly. */
export const locale: Locale = detect()
/** Locale for Intl formatting of numbers and dates. */
export const intl = locale === 'de' ? 'de-CH' : 'en'

function lookup(key: string): unknown {
  return key.split('.').reduce<unknown>((o, k) => (o as Record<string, unknown> | undefined)?.[k], MESSAGES[locale])
}

export const has = (key: string) => typeof lookup(key) === 'string'

/** Message by dotted key, `{name}` replaced from params. A missing key shows the key itself. */
export function t(key: string, params: Record<string, string | number> = {}): string {
  const msg = lookup(key)
  if (typeof msg !== 'string') return key
  return msg.replace(/\{(\w+)\}/g, (m, p: string) => (p in params ? String(params[p]) : m))
}

// shortcut: switching reloads the page; make t() reactive only if a switch without reload is wanted.
export function setLocale(l: Locale) {
  localStorage.setItem('locale', l)
  location.reload()
}
