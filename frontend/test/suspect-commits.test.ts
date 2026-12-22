import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { byText, mountInApp, settle, stubApi, type, unmountAll } from './mount'
import { detail, issue, login } from './fixtures'
import IssuePage from '~/pages/issues/[id].vue'
import TokensPage from '~/pages/settings/tokens.vue'

const text = () => document.body.textContent ?? ''

describe('suspect commits', () => {
  beforeEach(() => {
    login('analyst')
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    unmountAll()
  })

  it('shows the commits on an error issue, and nothing without any', async () => {
    const commit = { sha: 'd'.repeat(40), author: 'Anna Test', message: 'Change the cart', committed_at: '2026-12-04T13:54:28Z', files: ['shop/src/cart.js'] }
    for (const suspect_commits of [[commit], []]) {
      const api = stubApi({
        '/api/issues/assignees': [],
        '/api/issues/5/events': { items: [], page_size: 25 },
        '/api/issues/5': () => detail(issue({ report_type: 'error', first_release: '2.0' }), { suspect_commits }),
      })
      vi.stubGlobal('fetch', api.fetch)
      await mountInApp(IssuePage, {}, '/issues/5')
      await settle()
      const shown = suspect_commits.length > 0
      for (const s of [t('issue.suspectCommits'), 'd'.repeat(10), 'Anna Test', 'Change the cart', 'shop/src/cart.js']) {
        expect(text().includes(s), s).toBe(shown)
      }
      unmountAll()
    }
  })

  it('creates a token with the chosen rights and shows the command', async () => {
    useProjectList().value = [{ id: 1, name: 'Shop', slug: 'shop', archived_at: null }] as never
    const api = stubApi({ '/api/tokens': (body: unknown) => (body ? { id: 1, token: 'sntryu_x' } : []) })
    vi.stubGlobal('fetch', api.fetch)
    await mountInApp(TokensPage, {}, '/settings/tokens')
    await settle()
    byText('button', t('tokens.new')).click()
    await settle()
    type(document.querySelector<HTMLInputElement>('#new-token input')!, 'ci')
    const select = document.querySelector<HTMLElement>('#new-token button[aria-haspopup=listbox]')!
    select.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, button: 0 }))
    select.click()
    const option = await vi.waitFor(() => byText('[role=option]', 'Shop'))
    option.click()
    await settle()
    const boxes = [...document.querySelectorAll<HTMLElement>('#new-token [role=checkbox]')]
    expect(boxes.map((b) => b.getAttribute('aria-checked'))).toEqual(['true', 'false'])
    boxes[0]!.click()
    await settle()
    boxes[1]!.click()
    await settle()
    document.querySelector<HTMLFormElement>('#new-token')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    await settle()
    expect(api.calls.filter((c) => c.method !== 'GET')).toEqual([
      { method: 'POST', path: '/api/tokens', body: { name: 'ci', projects: [1], scopes: ['releases:write'] } },
    ])
    expect(text()).toContain('releases set-commits "$RELEASE" --local')
    expect(text()).not.toContain('sourcemaps upload')
  })
})
