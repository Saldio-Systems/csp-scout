import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { byText, mountInApp, settle, stubApi, type, unmountAll } from './mount'
import { issue, login } from './fixtures'
import Page from '~/pages/issues/index.vue'
import type { Issue } from '~/utils/types'

let api: ReturnType<typeof stubApi>
const text = () => document.body.textContent ?? ''
const lists = () => api.calls.filter((c) => c.path === '/api/issues').map((c) => c.body as Record<string, unknown>)

async function open(items: Issue[], route = '/issues') {
  api = stubApi({
    '/api/issues/bulk': (b: { ids: number[] }) => ({ updated: b.ids.length }),
    '/api/issues': { items, by_status: { new: 2, regressed: 1, resolved: 4 } },
  })
  vi.stubGlobal('fetch', api.fetch)
  await mountInApp(Page, {}, route)
  await settle()
}

describe('issues page', () => {
  beforeEach(() => {
    login('analyst')
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
  })
  afterEach(async () => {
    vi.unstubAllGlobals()
    unmountAll()
    await useRouter().replace('/')
  })

  it('lists open issues with counts per tab', async () => {
    await open([issue(), issue({ id: 6, report_type: 'error', title: 'TypeError', culprit: 'cart.js' })])
    expect(lists()[0]).toMatchObject({
      project: 1, status: ['new', 'investigating', 'regressed', 'escalating'], sort: 'last_seen', hide_noise: true, limit: 50, offset: 0, level: [],
    })
    expect(text()).toContain('script-src evil.example')
    expect(text()).toContain('shop.example · app.js')
    expect(text()).toContain('cart.js')
    // Open = new + investigating + regressed + escalating; All = every status.
    expect(byText('button[role=tab]', t('issues.open')).textContent).toContain('3')
    expect(byText('button[role=tab]', t('issues.all')).textContent).toContain('7')
  })

  it('shows integrity issues with their type and page', async () => {
    await open([issue({ id: 9, report_type: 'integrity', title: 'script without integrity: cdn.example.net', document_host: 'shop.example', source_file: '' })])
    expect(text()).toContain(t('reportType.integrity'))
    expect(text()).toContain('script without integrity: cdn.example.net')
    expect(text()).toContain('shop.example')
  })

  it('shows the risk with its reasons, filters and sorts by it', async () => {
    await open([issue({ risk_level: 'high', risk_reasons: ['lookalike:example.com', 'future-signal:x'] }), issue({ id: 6 })])
    expect(lists()[0]).toMatchObject({ risk: [] })
    const badges = [...document.body.querySelectorAll<HTMLElement>('tbody td [tabindex="0"]')].filter((e) => e.textContent?.includes(t('risk.high')))
    expect(badges).toHaveLength(1)
    badges[0]!.focus()
    await vi.waitFor(() => expect(text()).toContain(`${t('risk.reasons.lookalike', { value: 'example.com' })} · future-signal:x`))
    for (const [label, option, want] of [
      [t('issues.risk'), t('risk.medium'), { risk: ['medium'] }],
      [t('issues.sort'), t('issues.highestRisk'), { sort: 'risk' }],
    ] as const) {
      const select = document.body.querySelector<HTMLElement>(`button[aria-label="${label}"]`)!
      select.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, button: 0, pointerType: 'mouse' }))
      const item = await vi.waitFor(() => byText('[role=option]', option))
      item.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, pointerType: 'mouse' }))
      await vi.waitFor(() => expect(lists().at(-1)).toMatchObject(want))
    }
  })

  it('reads the tab from the URL', async () => {
    await open([], '/issues?tab=resolved')
    expect(lists()[0]!.status).toEqual(['resolved'])
    expect(text()).toContain(t('issues.empty'))
  })

  it('searches after a pause', async () => {
    await open([])
    type(document.body.querySelector<HTMLInputElement>(`input[aria-label="${t('issues.search')}"]`)!, 'evil')
    await vi.waitFor(() => expect(lists().at(-1)).toMatchObject({ q: 'evil', offset: 0 }))
  })

  it('pages through full result pages', async () => {
    await open(Array.from({ length: 50 }, (_, n) => issue({ id: n + 1 })))
    const prev = document.body.querySelector<HTMLButtonElement>(`button[aria-label="${t('issues.prevPage')}"]`)!
    expect(prev.disabled).toBe(true)
    document.body.querySelector<HTMLButtonElement>(`button[aria-label="${t('issues.nextPage')}"]`)!.click()
    await vi.waitFor(() => expect(lists().at(-1)!.offset).toBe(50))
    expect(text()).toContain(t('issues.page', { n: 2 }))
  })

  it('sets the status of selected issues', async () => {
    await open([issue(), issue({ id: 6 })])
    document.body.querySelector<HTMLElement>(`[role=checkbox][aria-label="${t('issues.selectAll')}"]`)!.click()
    await settle()
    expect(text()).toContain(t('filter.selected', { n: 2 }))
    byText('button', t('issues.setStatus')).click()
    const item = await vi.waitFor(() => byText('[role=menuitem]', t('issues.markAs', { status: STATUS.resolved!.label })))
    item.click()
    await vi.waitFor(() => expect(api.calls.some((c) => c.path === '/api/issues/bulk')).toBe(true))
    expect(api.calls.find((c) => c.path === '/api/issues/bulk')!.body).toEqual({ ids: [5, 6], status: 'resolved' })
    await vi.waitFor(() => expect(text()).toContain(t('issues.bulkDone', { n: 2, status: STATUS.resolved!.label })))
  })

  it('opens an issue on click', async () => {
    await open([issue()])
    byText('tbody tr', 'script-src evil.example').click()
    await vi.waitFor(() => expect(useRouter().currentRoute.value.path).toBe('/issues/5'))
  })

  it('shows a load error', async () => {
    api = stubApi({ '/api/issues': () => new Response('{}', { status: 500 }) })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(Page, {}, '/issues')
    await settle()
    expect(text()).toContain(t('apiError.server'))
  })

  it('has no selection for viewers', async () => {
    login('viewer')
    await open([issue()])
    expect(text()).toContain('script-src evil.example')
    expect(document.body.querySelector('[role=checkbox]')).toBeNull()
  })
})
