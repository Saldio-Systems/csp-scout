import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope } from 'vue'
import { byText, mountInApp, settle, stubApi, type, unmountAll } from './mount'
import { login } from './fixtures'
import Page from '~/pages/logs.vue'
import LogsAround from '~/components/LogsAround.vue'
import type { LogRow } from '~/utils/types'

const TRACE = '05d6d40f87874fa9b0e8abe483e5d3b7'
const log = (over: Partial<LogRow> = {}): LogRow => ({
  id: 1, occurred_at: '2026-12-15T11:50:23.122Z', level: 'warn', severity_number: 13, body: 'Payment retry',
  template: null, trace_id: TRACE, span_id: null, release: 'demo@1.0.0', environment: 'test',
  attributes: { 'http.status_code': '503', 'user.id_hash': 'abc' }, ...over,
})
const histogram = {
  step: 60, buckets: ['2026-12-15T11:50:00Z'], series: [{ name: 'warn', data: [1] }], total: [1], source: 'rollups',
}

let api: ReturnType<typeof stubApi>
const text = () => document.body.textContent ?? ''
const listCalls = () => api.calls.filter((c) => c.path === '/api/logs')

describe('logs page', () => {
  beforeEach(() => {
    login('viewer')
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
    useLiveMode().value = false
    api = stubApi({
      '/api/logs/fields': [{ name: 'level', label: 'Level', rollup: true, kind: 'text', pick: true }],
      '/api/logs/histogram': histogram,
      '/api/logs': () => ({ items: [log(), log({ id: 2, level: 'error', body: 'Checkout failed' })], next: null }),
    })
    vi.stubGlobal('fetch', api.fetch)
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    unmountAll()
  })

  it('lists logs newest first with level and message', async () => {
    await mountInApp(Page, {}, '/logs')
    await settle()
    expect(text()).toContain('Payment retry')
    expect(text()).toContain('Checkout failed')
    expect(text()).toContain(t('level.warning'))
    expect(api.calls.some((c) => c.path === '/api/logs/histogram')).toBe(true)
    // The page sends its own filter, never the CSP noise condition.
    expect(listCalls()[0]!.body).toMatchObject({ project: 1, filter: { and: [] } })
  })

  it('searches the message after typing stops', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    await mountInApp(Page, {}, '/logs')
    await settle()
    type(document.querySelector<HTMLInputElement>(`input[aria-label="${t('logs.search')}"]`)!, ' retry ')
    await vi.advanceTimersByTimeAsync(350)
    await settle()
    expect(listCalls().at(-1)!.body).toMatchObject({ search: 'retry' })
    vi.useRealTimers()
  })

  it('opens a log and filters by one of its attributes', async () => {
    await mountInApp(Page, {}, '/logs')
    await settle()
    byText('button', 'Payment retry').click()
    await settle()
    expect(text()).toContain('http.status_code')
    expect(text()).toContain(TRACE)
    document.querySelector<HTMLElement>(`[aria-label="${t('logs.filterBy', { field: 'http.status_code', value: '503' })}"]`)!.click()
    await settle()
    expect(listCalls().at(-1)!.body).toMatchObject({ filter: { and: [{ field: 'attr.http.status_code', op: 'eq', value: '503' }] } })
  })

  it('starts filtered by trace when opened from an error', async () => {
    await mountInApp(Page, {}, `/logs?trace=${TRACE}`)
    await settle()
    expect(listCalls()[0]!.body).toMatchObject({ filter: { and: [{ field: 'trace_id', op: 'eq', value: TRACE }] } })
  })

  it('explains where logs come from when there are none', async () => {
    api = stubApi({ '/api/logs/histogram': { ...histogram, series: [], total: [0] }, '/api/logs': { items: [], next: null } })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(Page, {}, '/logs')
    await settle()
    expect(text()).toContain(t('logs.empty'))
    expect(text()).toContain('enableLogs')
  })
})

describe('logs around an error', () => {
  beforeEach(() => {
    login('viewer')
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    unmountAll()
  })

  it('shows the trace logs with the error between them', async () => {
    api = stubApi({
      '/api/logs/around': {
        items: [log({ id: 1, occurred_at: '2026-12-15T11:50:20Z', body: 'before' }), log({ id: 2, occurred_at: '2026-12-15T11:50:30Z', body: 'after' })],
      },
    })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(LogsAround, { project: 1, traceId: TRACE, at: '2026-12-15T11:50:25Z' })
    await settle()
    expect(api.calls[0]!.body).toEqual({ project: 1, trace_id: TRACE, at: '2026-12-15T11:50:25Z' })
    const order = text()
    expect(order.indexOf('before')).toBeLessThan(order.indexOf(t('logs.errorMark')))
    expect(order.indexOf(t('logs.errorMark'))).toBeLessThan(order.indexOf('after'))
  })

  it('says so when the trace has no logs', async () => {
    api = stubApi({ '/api/logs/around': { items: [] } })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(LogsAround, { project: 1, traceId: TRACE, at: '2026-12-15T11:50:25Z' })
    await settle()
    expect(text()).toContain(t('logs.aroundEmpty'))
  })
})

describe('live log events', () => {
  class FakeSource {
    static last: FakeSource
    listeners: Record<string, (e: { data: string }) => void> = {}
    constructor(public url: string) { FakeSource.last = this }
    addEventListener(type: string, h: (e: { data: string }) => void) { this.listeners[type] = h }
    close() {}
  }
  afterEach(() => {
    closeLive()
    vi.unstubAllGlobals()
  })

  it('passes log counts to subscribers', () => {
    vi.stubGlobal('EventSource', FakeSource)
    const got: unknown[] = []
    effectScope().run(() => onLive('logs', (d) => got.push(d)))
    openLive(1)
    FakeSource.last.listeners.logs!({ data: '{"logs":7}' })
    expect(got).toEqual([{ logs: 7 }])
  })

  it('labels attribute fields by their key', () => {
    expect(fieldLabel('attr.http.status_code')).toBe('http.status_code')
  })
})
