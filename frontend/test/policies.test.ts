import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { mountInApp, settle, stubApi, unmountAll } from './mount'
import { login } from './fixtures'
import Page from '~/pages/policies.vue'
import type { PoliciesResponse, PolicyEntry } from '~/utils/types'

const entry = (over: Partial<PolicyEntry> = {}): PolicyEntry => ({
  id: 'b'.repeat(64), policy: "script-src 'nonce-x'", first_seen: '2026-12-15T12:00:00Z', last_seen: '2026-12-15T13:00:00Z',
  report_count: 3, variants: 4, findings: [], ...over,
})
const list: PoliciesResponse = {
  items: [
    entry(),
    entry({
      id: 'a'.repeat(64), policy: "script-src 'unsafe-inline'", first_seen: '2026-12-14T12:00:00Z', variants: 1,
      findings: [{ severity: 'high', rule: 'unsafe-inline', directive: 'script-src', source: "'unsafe-inline'" }],
    }),
  ],
  truncated: false,
}

let api: ReturnType<typeof stubApi>
const text = () => document.body.textContent ?? ''

describe('policies page', () => {
  beforeEach(() => {
    login('viewer')
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
    api = stubApi({
      '/api/projects/1/policies/diff': { changes: [{ directive: 'script-src', status: 'changed', added: ["'nonce-…'"], removed: ["'unsafe-inline'"] }] },
      '/api/projects/1/policies/coverage': { items: [{ host: 'shop.example.com', path: '/checkout', enforce: 0, report: 7 }], truncated: false },
      '/api/projects/1/policies': list,
    })
    vi.stubGlobal('fetch', api.fetch)
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    unmountAll()
  })

  it('shows findings, the diff of the newest two policies and report-only pages', async () => {
    await mountInApp(Page, {}, '/policies')
    await settle()
    for (const s of [t('policies.rule.unsafe-inline'), t('policies.noFindings'), t('policies.variants', { n: 4 }),
      "+'nonce-…'", "−'unsafe-inline'", '/checkout', t('policies.modeReport')]) {
      expect(text()).toContain(s)
    }
    const diff = api.calls.find((c) => c.path.endsWith('/diff'))!
    expect(diff).toBeDefined()
    const call = api.calls.find((c) => c.path.endsWith('/coverage'))!
    expect(call.method).toBe('GET')
  })

  it('needs two policies to compare', async () => {
    api = stubApi({ '/api/projects/1/policies/coverage': { items: [], truncated: false }, '/api/projects/1/policies': { items: [entry()], truncated: false } })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(Page, {}, '/policies')
    await settle()
    expect(text()).toContain(t('policies.needTwo'))
    expect(text()).toContain(t('policies.coverageEmpty'))
    expect(api.calls.some((c) => c.path.endsWith('/diff'))).toBe(false)
  })
})
