import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { byText, mountInApp, settle, stubApi, unmountAll, type } from './mount'
import { login } from './fixtures'
import TracePage from '~/pages/traces/[id].vue'
import SpansPage from '~/pages/spans.vue'
import VitalsPage from '~/pages/web-vitals.vue'
import type { SpanGroup, TraceResponse, TraceSpan, VitalsResponse } from '~/utils/types'

const TRACE = '8ac47660b75f4b5fa88aff29b1faa95f'
const span = (over: Partial<TraceSpan>): TraceSpan => ({
  span_id: 'a', parent_span_id: null, segment_id: 'a', is_segment: false, op: 'function', name: 'x', description: 'x',
  status: 'ok', start_at: '2026-12-22T09:00:00.000Z', duration_ms: 10, release: 'shop@1', environment: 'test',
  measurements: null, attributes: {}, ...over,
})
// Sent child first: the page orders by the tree, not by the answer.
const trace: TraceResponse = {
  spans: [
    span({ span_id: 'c', parent_span_id: 'b', op: 'db.query', name: 'SELECT 1', start_at: '2026-12-22T09:00:00.010Z', duration_ms: 5 }),
    span({ span_id: 'a', is_segment: true, op: 'http.server', name: 'GET /cart/42', duration_ms: 40, measurements: { lcp: 3000 } }),
    span({ span_id: 'b', parent_span_id: 'a', op: 'function', name: 'price cart', start_at: '2026-12-22T09:00:00.005Z', duration_ms: 20 }),
    span({ span_id: 'd', parent_span_id: 'a', op: 'cache.get', name: 'prices:eur', status: 'internal_error', start_at: '2026-12-22T09:00:00.030Z', duration_ms: 1 }),
  ],
  errors: [{ event_id: 7, issue_id: 42, title: 'PaymentError: card declined', culprit: '', level: 'error', occurred_at: '2026-12-22T09:00:00Z' }],
  logs: 3,
  truncated: false,
}

let api: ReturnType<typeof stubApi>
const text = () => document.body.textContent ?? ''

beforeEach(() => {
  login('viewer')
  useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
})
afterEach(() => {
  vi.unstubAllGlobals()
  unmountAll()
})

describe('trace page', () => {
  beforeEach(() => {
    api = stubApi({ [`/api/traces/${TRACE}`]: () => trace })
    vi.stubGlobal('fetch', api.fetch)
  })

  it('shows the spans as a tree in start order with the errors and logs of the trace', async () => {
    await mountInApp(TracePage, {}, `/traces/${TRACE}`)
    await settle()
    expect(api.calls[0]!.path).toBe(`/api/traces/${TRACE}`)
    const names = [...document.querySelectorAll('ol li button .mono.truncate')].map((e) => e.textContent)
    expect(names).toEqual(['GET /cart/42', 'price cart', 'SELECT 1', 'prices:eur'])
    const indent = (name: string) => (byText('button', name).firstElementChild as HTMLElement).style.paddingLeft
    expect([indent('GET /cart/42'), indent('price cart'), indent('SELECT 1')]).toEqual(['0rem', '0.875rem', '1.75rem'])
    expect(byText('button', 'prices:eur').querySelector('.bg-error')).not.toBeNull()
    expect(text()).toContain('40 ms')
    expect(byText('a', 'PaymentError: card declined').getAttribute('href')).toContain('/issues/42')
    expect(text()).toContain(t('trace.logs', { n: '3' }))
  })

  it('opens a span with its Web Vitals and attributes', async () => {
    await mountInApp(TracePage, {}, `/traces/${TRACE}`)
    await settle()
    byText('button', 'GET /cart/42').click()
    await settle()
    expect(text()).toContain('LCP')
    expect(byText('dd', '3 s').className).toContain('text-warning')
  })

  it('says so when the trace has no spans in the project', async () => {
    api = stubApi({ [`/api/traces/${TRACE}`]: () => ({ spans: [], errors: [], logs: 0, truncated: false }) })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(TracePage, {}, `/traces/${TRACE}`)
    await settle()
    expect(text()).toContain(t('trace.empty'))
  })
})

describe('span explorer', () => {
  const group = (over: Partial<SpanGroup>): SpanGroup => ({ op: 'db.query', description: null, count: 2, avg_ms: 4.5, p75_ms: 5, p95_ms: 6, total_ms: 9, ...over })
  beforeEach(() => {
    api = stubApi({
      '/api/spans/summary': (b: { group_by: string }) => ({
        items: b.group_by === 'op'
          ? [group({ op: 'http.server', count: 1, total_ms: 40 }), group({})]
          : [group({ description: 'SELECT * FROM carts WHERE id = %s', count: 1 })],
      }),
      '/api/spans/samples': () => ({ items: [{ trace_id: TRACE, span_id: 'c', op: 'db.query', name: 'SELECT * FROM carts WHERE id = %s', status: 'ok', start_at: '2026-12-22T09:00:00Z', duration_ms: 5.5, release: 'shop@1' }] }),
    })
    vi.stubGlobal('fetch', api.fetch)
  })

  it('goes from operations to descriptions to the slowest spans and their trace', async () => {
    await mountInApp(SpansPage, {}, '/spans')
    await settle()
    expect(api.calls[0]!.body).toMatchObject({ project: 1, group_by: 'op' })
    expect(text()).toContain('http.server')
    byText('tr', 'db.query').click()
    await settle()
    const byDesc = api.calls.filter((c) => c.path === '/api/spans/summary').at(-1)!
    expect(byDesc.body).toMatchObject({ group_by: 'description', op: 'db.query' })
    byText('tr', 'SELECT * FROM carts').click()
    await settle()
    const samples = api.calls.find((c) => c.path === '/api/spans/samples')!
    expect(samples.body).toMatchObject({ op: 'db.query', description: 'SELECT * FROM carts WHERE id = %s' })
    expect(byText('a', 'SELECT * FROM carts').getAttribute('href')).toContain(`/traces/${TRACE}`)
    expect(text()).toContain('5.5 ms')
  })

  it('searches the descriptions', async () => {
    vi.useFakeTimers()
    await mountInApp(SpansPage, {}, '/spans')
    type(document.querySelector<HTMLInputElement>('input')!, ' carts ')
    await vi.advanceTimersByTimeAsync(400)
    vi.useRealTimers()
    await settle()
    expect(api.calls.at(-1)!.body).toMatchObject({ search: 'carts' })
  })
})

describe('web vitals page', () => {
  it('shows p75 per page and release, colored by the limits', async () => {
    const answer: VitalsResponse = {
      items: [
        { page: '/cart', release: 'demo@1.0.0', vitals: { inp: { p75: 320, count: 1 }, lcp: { p75: 1200, count: 4 } } },
        { page: '/tracing.html', release: 'demo@1.0.0', vitals: { cls: { p75: 0.3, count: 2 }, ttfb: { p75: 90, count: 2 } } },
      ],
      totals: { lcp: { p75: 1200, count: 4 }, inp: { p75: 320, count: 1 }, cls: { p75: 0.3, count: 2 }, ttfb: { p75: 90, count: 2 } },
    }
    api = stubApi({ '/api/vitals': () => answer })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(VitalsPage, {}, '/web-vitals')
    await settle()
    expect(api.calls[0]!.body).toMatchObject({ project: 1 })
    for (const s of ['/cart', '/tracing.html', 'demo@1.0.0', '320 ms', '1.2 s', '0.3', '90 ms']) expect(text()).toContain(s)
    const cell = (s: string) => [...document.querySelectorAll('td span')].find((e) => e.textContent === s)!
    expect(cell('320 ms').className).toContain('text-warning')
    expect(cell('1.2 s').className).toContain('text-success')
    expect(cell('0.3').className).toContain('text-error')
  })

  it('explains an empty range', async () => {
    api = stubApi({ '/api/vitals': () => ({ items: [], totals: {} }) })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(VitalsPage, {}, '/web-vitals')
    await settle()
    expect(text()).toContain(t('vitals.empty'))
  })
})
