import type { LiveIssue } from '~/utils/types'

type Handler = (data: unknown) => void
const handlers = new Map<string, Set<Handler>>()
let source: EventSource | null = null
let projectId: number | undefined
const recent: { at: number; n: number }[] = []

export const useLiveStatus = () =>
  useState('live-status', () => ({ connected: false, perMinute: 0, lastAt: 0 }))

function emit(type: string, data: unknown) {
  handlers.get(type)?.forEach((h) => h(data))
}

/** One stream per tab; switching projects reconnects. EventSource retries by itself. */
export function openLive(project: number) {
  if (source && projectId === project) return
  closeLive()
  projectId = project
  const status = useLiveStatus()
  source = new EventSource(`/api/stream?project=${project}`)
  source.onopen = () => (status.value.connected = true)
  source.onerror = () => (status.value.connected = false)
  source.addEventListener('batch', (e) => {
    const d = JSON.parse((e as MessageEvent).data) as { reports: number }
    const now = Date.now()
    recent.push({ at: now, n: d.reports })
    while (recent.length && recent[0]!.at < now - 60_000) recent.shift()
    status.value.perMinute = recent.reduce((a, r) => a + r.n, 0)
    status.value.lastAt = now
    emit('batch', d)
  })
  source.addEventListener('logs', (e) => emit('logs', JSON.parse((e as MessageEvent).data) as { logs: number }))
  for (const type of ['issue.new', 'issue.regressed']) {
    source.addEventListener(type, (e) => emit(type, JSON.parse((e as MessageEvent).data) as LiveIssue))
  }
}

export function closeLive() {
  source?.close()
  source = null
  projectId = undefined
  recent.length = 0
  useLiveStatus().value = { connected: false, perMinute: 0, lastAt: 0 }
}

/** Subscribe for the lifetime of the calling component. */
export function onLive(type: 'batch' | 'logs' | 'issue.new' | 'issue.regressed', h: Handler) {
  if (!handlers.has(type)) handlers.set(type, new Set())
  handlers.get(type)!.add(h)
  onScopeDispose(() => handlers.get(type)?.delete(h))
}
