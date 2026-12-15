import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { mountInApp, settle, stubApi, unmountAll } from './mount'
import { login } from './fixtures'
import Page from '~/pages/releases.vue'
import type { ReleaseHealth, ReleasesResponse } from '~/utils/types'

const release = (over: Partial<ReleaseHealth> = {}): ReleaseHealth => ({
  release: 'demo@1.0.0', first_seen: '2026-12-15T12:00:00Z', last_seen: '2026-12-15T12:00:00Z', sessions: 5, crashes: 2,
  abnormal: 0, crash_free_sessions: 0.6, users: 3, crashed_users: 1, crash_free_users: 2 / 3, adoption: 0.25, errors: 1, ...over,
})
const answer = (over: Partial<ReleasesResponse> = {}): ReleasesResponse => ({
  items: [release(), release({ release: 'api@2.0.0', sessions: 15, crashes: 1, crash_free_sessions: 14 / 15, users: 0, crashed_users: 0, crash_free_users: null, adoption: 0.75, errors: 0 })],
  environments: ['production', 'test'],
  totals: { sessions: 20, crashes: 3, crash_free_sessions: 0.85, users: 3, crash_free_users: 2 / 3 },
  ...over,
})

let api: ReturnType<typeof stubApi>
let next: ReleasesResponse
const text = () => document.body.textContent ?? ''
const calls = () => api.calls.filter((c) => c.path === '/api/releases')

describe('releases page', () => {
  beforeEach(() => {
    login('viewer')
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
    next = answer()
    api = stubApi({ '/api/releases': () => next })
    vi.stubGlobal('fetch', api.fetch)
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    unmountAll()
  })

  it('shows crash-free rates, adoption and errors per release', async () => {
    await mountInApp(Page, {}, '/releases')
    await settle()
    for (const s of ['demo@1.0.0', 'api@2.0.0', '60 %', '66.67 %', '93.33 %', '85 %', '25 %', '75 %']) {
      expect(text()).toContain(s)
    }
    expect(calls()[0]!.body).toMatchObject({ project: 1 })
    expect(calls()[0]!.body).not.toHaveProperty('environment')
  })

  it('explains an empty range and missing user estimates', async () => {
    next = answer({ items: [], environments: [] })
    await mountInApp(Page, {}, '/releases')
    await settle()
    expect(text()).toContain(t('releases.empty'))
    unmountAll()
    next = answer({ totals: { sessions: 20, crashes: 3, crash_free_sessions: 0.85, users: null, crash_free_users: null } })
    await mountInApp(Page, {}, '/releases')
    await settle()
    expect(text()).toContain(t('releases.usersUnavailable'))
  })
})
