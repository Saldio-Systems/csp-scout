import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { byText, mountInApp, settle, stubApi, unmountAll } from './mount'
import { detail, issue, login } from './fixtures'
import Page from '~/pages/issues/[id].vue'

const text = () => document.body.textContent ?? ''
const hoursAgo = (h: number) => new Date(Date.now() - h * 3_600_000).toISOString()

describe('escalating issues', () => {
  beforeEach(() => {
    login('analyst')
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    unmountAll()
  })

  it('marks an open issue for a day or until someone sets a status', () => {
    const open = issue({ status: 'investigating', escalated_at: hoursAgo(2), escalated_count: 120, escalated_limit: 40 })
    expect(isEscalated(open)).toBe(true)
    expect(isEscalated({ ...open, escalated_at: hoursAgo(25) })).toBe(false)
    expect(isEscalated({ ...open, escalated_count: null })).toBe(false)
    expect(isEscalated(issue({ status: 'escalating', escalated_at: hoursAgo(48) }))).toBe(true)
    expect(isEscalated(issue())).toBe(false)
  })

  it('shows the numbers and archives until the issue escalates', async () => {
    const at = hoursAgo(2)
    const api = stubApi({
      '/api/issues/assignees': [],
      '/api/issues/5': () => detail(issue({ status: 'escalating', escalated_at: at, escalated_count: 120, escalated_limit: 40 })),
    })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(Page, {}, '/issues/5')
    await settle()
    expect(text()).toContain(t('issue.escalatedAt', { n: '120', limit: '40', at: dateTime(at) }))
    byText('button', t('issues.setStatus')).click()
    for (const label of [t('issue.archive'), t('issue.archiveEscalating')]) {
      const item = await vi.waitFor(() => byText('[role=menuitem]', label))
      item.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, pointerType: 'mouse' }))
      item.click()
      await settle()
    }
    expect(api.calls.find((c) => c.method === 'PATCH')?.body).toEqual({ status: 'archived', archive_until_escalating: true })
  })
})
