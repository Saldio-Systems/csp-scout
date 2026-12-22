import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { byText, mountInApp, settle, stubApi, type, unmountAll } from './mount'
import { detail, issue, login } from './fixtures'
import Page from '~/pages/issues/[id].vue'
import type { Issue } from '~/utils/types'

let api: ReturnType<typeof stubApi>
let current: Issue
const text = () => document.body.textContent ?? ''
const sent = (path: string) => api.calls.filter((c) => c.path === path && c.method !== 'GET')

async function open(i: Issue, extra: Record<string, unknown> = {}) {
  current = i
  api = stubApi({
    '/api/issues/assignees': [{ id: 2, username: 'ana' }],
    '/api/issues/5/events': { items: [], page_size: 50 },
    '/api/issues/5/comments': undefined,
    '/api/issues/5/merge': { merged: 2 },
    '/api/issues/5': () => detail(current, extra),
  })
  vi.stubGlobal('fetch', api.fetch)
  const w = await mountInApp(Page, {}, '/issues/5')
  await settle()
  return w
}

/** Opens a Nuxt UI dropdown and picks an item. */
async function menu(trigger: string, ...path: string[]) {
  byText('button', trigger).click()
  for (const label of path) {
    const item = await vi.waitFor(() => byText('[role=menuitem]', label))
    item.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, pointerType: 'mouse' }))
    item.click()
    await settle()
  }
}

describe('issue page', () => {
  beforeEach(() => {
    login('analyst')
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    unmountAll()
  })

  it('shows a CSP issue with its numbers, lists and samples', async () => {
    await open(issue({ status: 'regressed', regressed_at: '2026-12-10T00:00:00Z' }))
    for (const s of ['script-src evil.example', t('status.regressed'), '42', 'evil.example', 'app.js', '/cart', 'Firefox 140', 'eval(x)']) {
      expect(text()).toContain(s)
    }
  })

  it('lists the reasons of the risk', async () => {
    await open(issue({ risk_level: 'medium', risk_reasons: ['new-host', 'sensitive-page:checkout'] }))
    for (const s of [t('risk.medium'), t('risk.reasons.new-host'), t('risk.reasons.sensitive-page', { value: 'checkout' })]) {
      expect(text()).toContain(s)
    }
    unmountAll()
    await open(issue({ risk_level: null, risk_reasons: [] }))
    expect(text()).not.toContain(t('issues.risk'))
  })

  it('tells why an issue is archived or resolved', async () => {
    await open(issue({ status: 'archived', archived_until_count: 100 }))
    expect(text()).toContain(t('issue.archivedUntilCount', { n: '100' }))
    unmountAll()
    await open(issue({ status: 'archived' }))
    expect(text()).toContain(t('issue.archivedForever'))
    unmountAll()
    await open(issue({ status: 'resolved', resolved_next_release: true, resolved_in_release: '1.2.0' }))
    expect(text()).toContain(t('issue.resolvedNextRelease', { release: '1.2.0' }))
  })

  it('shows an error issue with its event list', async () => {
    await open(issue({ report_type: 'error', title: 'TypeError: x is undefined', culprit: 'cart.js in add', platform: 'javascript' }))
    expect(text()).toContain('cart.js in add')
    expect(text()).toContain('javascript')
    expect(api.calls.some((c) => c.path === '/api/issues/5/events')).toBe(true)
  })

  it('shows a feedback with its screenshot and the error it was sent about', async () => {
    const feedback = {
      message: 'The pay button does nothing.\nI tried twice.', url: 'https://shop.example.com/checkout', source: 'widget',
      associated_event_id: '233654131f9c4b04a71da67920d3b2db', screenshot: { content_type: 'image/png', size: 70 },
    }
    await open(issue({ report_type: 'feedback', title: 'The pay button does nothing.', level: 'info' }), {
      latest_event: { feedback }, associated_issue_id: 8,
    })
    expect(text()).toContain('I tried twice.')
    expect(text()).toContain('https://shop.example.com/checkout')
    expect(byText('a', t('issue.feedbackErrorLink')).getAttribute('href')).toContain('/issues/8')
    const img = document.querySelector<HTMLImageElement>(`img[alt="${t('issue.screenshotAlt')}"]`)!
    expect(img.getAttribute('src')).toBe('/api/issues/5/screenshot')
    // No name or e-mail stored (strict): no "From" row; no CSP lists, no history chart.
    expect(text()).not.toContain(t('issue.feedbackFrom'))
    expect(text()).not.toContain(t('issue.latestReports'))
    expect(text()).not.toContain(t('issue.history'))
    unmountAll()
    await open(issue({ report_type: 'feedback' }), {
      latest_event: { feedback: { ...feedback, screenshot: undefined, name: 'Anna', contact_email: 'anna@example.com' } },
      associated_issue_id: null,
    })
    expect(byText('a', 'anna@example.com').getAttribute('href')).toBe('mailto:anna@example.com')
    expect(text()).toContain(t('issue.feedbackErrorGone', { id: feedback.associated_event_id }))
    expect(document.querySelector(`img[alt="${t('issue.screenshotAlt')}"]`)).toBeNull()
  })

  it('shows a load error', async () => {
    api = stubApi({ '/api/issues/5': () => new Response('{}', { status: 503 }) })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(Page, {}, '/issues/5')
    await settle()
    expect(text()).toContain(t('apiError.server'))
  })

  it('posts a comment and reloads', async () => {
    await open(issue(), { comments: [{ id: 1, body: 'Looking', created_at: '2026-12-14T00:00:00Z', author: null }] })
    expect(text()).toContain(t('issue.deletedUser'))
    const area = document.body.querySelector<HTMLTextAreaElement>('textarea')!
    type(area as unknown as HTMLInputElement, 'Fixed in 1.3')
    await settle()
    area.form!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    await settle()
    expect(sent('/api/issues/5/comments').map((c) => c.body)).toEqual([{ body: 'Fixed in 1.3' }])
    expect(area.value).toBe('')
  })

  it('changes the status from the menu', async () => {
    await open(issue())
    await menu(t('issues.setStatus'), t('issue.resolveNextRelease'))
    expect(sent('/api/issues/5').map((c) => c.body)).toEqual([{ status: 'resolved', next_release: true }])
  })

  it('merges issues by id', async () => {
    await open(issue())
    await menu(t('issues.setStatus'), t('issue.merge'))
    const input = document.body.querySelector<HTMLInputElement>('input[inputmode=numeric]')!
    type(input, '12, x 15')
    await settle()
    byText('[role=dialog] button', t('issue.merge')).click()
    await settle()
    expect(sent('/api/issues/5/merge').map((c) => c.body)).toEqual([{ ids: [12, 15] }])
  })

  it('opens all reports of the issue in the explorer', async () => {
    await open(issue())
    byText('button', t('issue.allReports')).click()
    await vi.waitFor(() => expect(useRouter().currentRoute.value.path).toBe('/explorer'))
    expect(useScopeState().value).toMatchObject({ conds: [{ field: 'issue_id', op: 'eq', value: 5 }], noise: true })
  })

  it('is read-only for viewers', async () => {
    login('viewer')
    await open(issue())
    expect(document.body.querySelector('textarea')).toBeNull()
    expect(text()).not.toContain(t('issues.setStatus'))
    expect(text()).toContain(t('issue.noComments'))
  })
})
