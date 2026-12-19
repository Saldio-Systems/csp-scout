import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { mountInApp, settle, stubApi, unmountAll } from './mount'
import { login } from './fixtures'
import Page from '~/pages/campaigns.vue'
import type { CampaignKpi, CampaignsResponse } from '~/utils/types'

const kpi = (over: Partial<CampaignKpi> = {}): CampaignKpi => ({
  reports: 200, campaign_reports: 50, enforce: 20, campaigns: 3, sources: 2, blocked_hosts: 4, pages: 6, issues: 5, reporters: 30, ...over,
})
const answer: CampaignsResponse = {
  current: kpi(),
  previous: kpi({ campaign_reports: 10 }),
  rows: [{
    campaign: 'winter-sale', source: 'newsletter', medium: 'email', reports: 40, enforce: 16, blocked_hosts: 3, pages: 4,
    issues: 2, reporters: 25, first_seen: '2026-12-15T10:00:00Z', last_seen: '2026-12-15T12:00:00Z',
  }],
}
const series = { step: 3600, buckets: [], series: [], total: [], anomalies: [], source: 'reports' }

let api: ReturnType<typeof stubApi>
const text = () => document.body.textContent ?? ''

describe('campaigns page', () => {
  beforeEach(() => {
    login('viewer')
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
    useLiveMode().value = false
    api = stubApi({
      '/api/fields': [],
      '/api/query/campaigns': answer,
      '/api/query/timeseries': series,
      '/api/query/topn': (body: { field: string }) => (body.field === 'utm_source' ? [{ value: 'newsletter', count: 40, reporters: 25 }] : []),
    })
    vi.stubGlobal('fetch', api.fetch)
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    unmountAll()
  })

  it('shows campaign KPIs, top lists and the breakdown, and reads campaign traffic only', async () => {
    await mountInApp(Page, {}, '/campaigns')
    await settle()
    for (const s of [t('campaigns.reports'), t('campaigns.reportsSub', { pct: pct(50, 200) }), t('campaigns.blockedSub', { pct: pct(20, 50) }),
      t('campaigns.sourcesSub', { n: '2' }), 'winter-sale', 'newsletter · email']) {
      expect(text()).toContain(s)
    }
    expect(text()).not.toContain(t('campaigns.emptyTitle'))
    const landing = api.calls.find((c) => c.path === '/api/query/topn' && (c.body as { field: string }).field === 'document_path')!
    expect(JSON.stringify(landing.body)).toContain('"utm_campaign","op":"neq"')
    const ts = api.calls.find((c) => c.path === '/api/query/timeseries')!
    expect(ts.body).toMatchObject({ group_by: 'utm_campaign' })
  })

  it('filters by campaign, source and medium when a row is clicked', async () => {
    await mountInApp(Page, {}, '/campaigns')
    await settle()
    const row = [...document.querySelectorAll('tbody tr')].find((tr) => tr.textContent?.includes('winter-sale')) as HTMLElement
    row.click()
    await settle()
    expect(useScopeState().value.conds).toEqual([
      { field: 'utm_campaign', op: 'in', value: ['winter-sale'] },
      { field: 'utm_source', op: 'in', value: ['newsletter'] },
      { field: 'utm_medium', op: 'in', value: ['email'] },
    ])
  })

  it('explains how campaigns are captured when there is no campaign traffic', async () => {
    api = stubApi({
      '/api/fields': [], '/api/query/timeseries': series, '/api/query/topn': [],
      '/api/query/campaigns': { current: kpi({ campaign_reports: 0 }), previous: kpi({ campaign_reports: 0 }), rows: [] },
    })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(Page, {}, '/campaigns')
    await settle()
    expect(text()).toContain(t('campaigns.emptyTitle'))
  })
})
