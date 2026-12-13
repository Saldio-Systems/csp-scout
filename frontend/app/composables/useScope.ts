import type { Cond, Filter } from '~/utils/types'

export const RANGES = [
  { value: '15m', label: t('range.last15m'), short: t('range.minutes', { n: 15 }), secs: 900 },
  { value: '1h', label: t('range.last1h'), short: t('range.hours', { n: 1 }), secs: 3600 },
  { value: '6h', label: t('range.lastHours', { n: 6 }), short: t('range.hours', { n: 6 }), secs: 6 * 3600 },
  { value: '24h', label: t('range.lastHours', { n: 24 }), short: t('range.hours', { n: 24 }), secs: 86400 },
  { value: '7d', label: t('range.lastDays', { n: 7 }), short: t('range.days', { n: 7 }), secs: 7 * 86400 },
  { value: '30d', label: t('range.lastDays', { n: 30 }), short: t('range.days', { n: 30 }), secs: 30 * 86400 },
  { value: '90d', label: t('range.lastDays', { n: 90 }), short: t('range.days', { n: 90 }), secs: 90 * 86400 },
] as const

export interface ScopeState {
  project?: number
  /** A preset from RANGES, or 'custom' with from/to. */
  range: string
  from?: string
  to?: string
  conds: Cond[]
  /** Show extension and other noise (hidden by default). */
  noise: boolean
}

export const useScopeState = () =>
  useState<ScopeState>('scope', () => ({ range: '24h', conds: [], noise: false }))
/** Bumped by refresh, live batches and the clock: panels reload on change. */
export const useTick = () => useState('tick', () => 0)
export const useLiveMode = () => useState('live-mode', () => true)

const ceil10 = (ms: number) => Math.ceil(ms / 10_000) * 10_000

export function useScope() {
  const state = useScopeState()
  const tick = useTick()
  const live = useLiveMode()

  const window = computed(() => {
    void tick.value // relative ranges move with the clock
    const s = state.value
    if (s.range === 'custom' && s.from && s.to) return { from: s.from, to: s.to }
    const secs = RANGES.find((r) => r.value === s.range)?.secs ?? 86400
    const to = ceil10(Date.now())
    return { from: new Date(to - secs * 1000).toISOString(), to: new Date(to).toISOString() }
  })

  const filter = computed<Filter>(() => ({
    and: [...state.value.conds, ...(state.value.noise ? [] : [{ field: 'is_noise', op: 'eq', value: false } as Cond])],
  }))

  /** Shared request body of every analytics call. */
  const body = computed(() => ({
    project: state.value.project,
    ...window.value,
    filter: filter.value,
    live: live.value && state.value.range !== 'custom',
  }))

  const key = computed(() => JSON.stringify(body.value))

  function addCond(c: Cond) {
    const rest = state.value.conds.filter((x) => !(x.field === c.field && ['eq', 'in'].includes(x.op)))
    state.value.conds = [...rest, c]
  }
  function setRange(from: Date, to: Date) {
    state.value.range = 'custom'
    state.value.from = from.toISOString()
    state.value.to = to.toISOString()
  }

  return { state, window, filter, body, key, tick, live, addCond, setRange }
}

// --- URL sync: filters and range are part of the address, so views are shareable and Back works.

function encode(s: ScopeState): Record<string, string | undefined> {
  return {
    p: s.project ? String(s.project) : undefined,
    range: s.range === '24h' ? undefined : s.range,
    from: s.range === 'custom' ? s.from : undefined,
    to: s.range === 'custom' ? s.to : undefined,
    f: s.conds.length ? JSON.stringify(s.conds) : undefined,
    noise: s.noise ? '1' : undefined,
  }
}

function decode(q: Record<string, unknown>, fallbackProject?: number): ScopeState {
  let conds: Cond[] = []
  try {
    const parsed = typeof q.f === 'string' ? JSON.parse(q.f) : []
    if (Array.isArray(parsed)) conds = parsed.filter((c) => c && typeof c.field === 'string' && typeof c.op === 'string')
  } catch { /* a broken link must not break the page */ }
  const range = typeof q.range === 'string' && (q.range === 'custom' || RANGES.some((r) => r.value === q.range)) ? q.range : '24h'
  return {
    project: Number(q.p) || fallbackProject,
    range: range === 'custom' && !(q.from && q.to) ? '24h' : range,
    from: typeof q.from === 'string' ? q.from : undefined,
    to: typeof q.to === 'string' ? q.to : undefined,
    conds,
    noise: q.noise === '1',
  }
}

const same = (a: Record<string, unknown>, b: Record<string, unknown>) =>
  ['p', 'range', 'from', 'to', 'f', 'noise'].every((k) => (a[k] ?? undefined) === (b[k] ?? undefined))

/** Call once in the layout. */
export function useScopeSync() {
  const route = useRoute()
  const router = useRouter()
  const state = useScopeState()
  // Empty URL and empty state compare equal: pick the default project explicitly.
  if (!route.query.p && !state.value.project) state.value = { ...state.value, project: defaultProject() }

  watch(
    () => route.query,
    (q) => {
      if (!same(q, encode(state.value))) state.value = decode(q, state.value.project ?? defaultProject())
    },
    { immediate: true },
  )
  watch(
    state,
    (s) => {
      if (s.project) rememberProject(s.project)
      const enc = encode(s)
      if (!same(route.query, enc)) {
        const query = { ...route.query, ...enc }
        for (const k of Object.keys(query)) if (query[k] === undefined) delete query[k]
        router.replace({ query })
      }
    },
    { deep: true, immediate: true },
  )
}

/** Links keep the scope (project, range, filter) when moving between pages. */
export function useScopedLink() {
  const state = useScopeState()
  return (path: string) => {
    const query = encode(state.value)
    for (const k of Object.keys(query)) if (query[k] === undefined) delete query[k]
    return { path, query }
  }
}
