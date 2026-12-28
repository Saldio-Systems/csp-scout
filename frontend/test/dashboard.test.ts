import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { byText, mountInApp, settle, stubApi, unmountAll } from './mount'
import { issue, login } from './fixtures'
import Dashboard from '~/pages/index.vue'
import Issues from '~/pages/issues/index.vue'
import type { EventCounts, Issue, Kpi } from '~/utils/types'

let api: ReturnType<typeof stubApi>
const text = () => document.body.textContent ?? ''
const bodies = (path: string) => api.calls.filter((c) => c.path === path).map((c) => c.body as Record<string, unknown>)

const noReports: Kpi = { reports: 0, enforce: 0, blocked_hosts: 0, document_hosts: 0, reporters: 0, issues: 0, new_hosts: 0, noise: 0, total_with_noise: 0 }
const nothing: EventCounts = { errors: 0, feedback: 0, logs: 0, spans: 0, sessions: 0 }

async function open(current: EventCounts, items: Issue[]) {
  api = stubApi({
    '/api/query/kpis': { current: noReports, previous: noReports },
    '/api/query/events': { current, previous: nothing },
    '/api/query/timeseries': { step: 3600, buckets: [], series: [], total: [], anomalies: [], source: 'minute' },
    '/api/query/topn': [],
    '/api/query/new': [],
    '/api/issues': { items, by_status: {} },
    '/api/projects/1/policies': { items: [] },
  })
  vi.stubGlobal('fetch', api.fetch)
  await mountInApp(Dashboard, {}, '/')
  await settle()
}

describe('dashboard', () => {
  beforeEach(() => {
    login('viewer')
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
  })
  afterEach(async () => {
    vi.unstubAllGlobals()
    unmountAll()
    await useRouter().replace('/')
  })

  it('shows errors of a project without any CSP report', async () => {
    await open({ ...nothing, errors: 37 }, [issue({ id: 8, report_type: 'error', title: 'AxiosError: 403', culprit: 'assets/app.js' })])
    expect(text()).not.toContain(t('empty.title'))
    expect(text()).toContain('AxiosError: 403')
    expect(text()).toContain('assets/app.js')
    const card = byText('a', t('dashboard.errors'))
    expect(card.textContent).toContain('37')
    expect(card.getAttribute('href')).toContain('type=error')
    expect(byText('a', 'AxiosError: 403').getAttribute('href')).toMatch(/^\/issues\/8/)
    // Open issues of every type that were active in the range.
    const [list] = bodies('/api/issues')
    expect(list).toMatchObject({ project: 1, status: ['new', 'investigating', 'regressed', 'escalating'], sort: 'last_seen', hide_noise: true })
    expect(list!.since).toBe(bodies('/api/query/events')[0]!.from)
    expect(list).not.toHaveProperty('report_type')
  })

  it('keeps the setup instructions for a project that sent nothing', async () => {
    await open(nothing, [])
    expect(text()).toContain(t('empty.title'))
  })
})

describe('issues page with a type in the URL', () => {
  beforeEach(() => {
    login('viewer')
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
  })
  afterEach(async () => {
    vi.unstubAllGlobals()
    unmountAll()
    await useRouter().replace('/')
  })

  it.each([['error', 'error'], ['nonsense', undefined]])('?type=%s filters by %s', async (type, want) => {
    api = stubApi({ '/api/issues': { items: [], by_status: {} } })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(Issues, {}, `/issues?type=${type}`)
    await settle()
    expect(bodies('/api/issues')[0]!.report_type).toBe(want)
  })
})
