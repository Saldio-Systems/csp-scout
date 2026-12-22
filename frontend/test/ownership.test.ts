import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { byText, mountInApp, settle, stubApi, type, unmountAll } from './mount'
import { login } from './fixtures'
import Page from '~/pages/settings/ownership.vue'

let api: ReturnType<typeof stubApi>
const text = () => document.body.textContent ?? ''
const area = (name: string) => document.body.querySelector<HTMLTextAreaElement>(`textarea[name="${name}"]`)!

describe('ownership rules', () => {
  beforeEach(() => {
    login('analyst')
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
    api = stubApi({
      '/api/projects/1/ownership': (body: unknown) => (body ? undefined : {
        rules: 'path:src/* ana', codeowners: '* @org/web @org/ops\n!x', owners: { '@org/web': 2 },
        names: ['@org/ops', '@org/web'], ignored_lines: [2],
      }),
      '/api/issues/assignees': [{ id: 2, username: 'ana' }],
    })
    vi.stubGlobal('fetch', api.fetch)
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    unmountAll()
  })

  it('shows names without a user and unusable lines, and saves', async () => {
    await mountInApp(Page)
    await settle()
    expect(area('rules').value).toBe('path:src/* ana')
    expect(text()).toContain(t('ownership.unmapped', { n: 1 }))
    expect(text()).toContain(t('ownership.ignored', { lines: '2' }))
    type(area('rules') as unknown as HTMLInputElement, 'url:*/cart* ana')
    byText('button', t('common.save'))
    document.getElementById('ownership')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    await settle()
    expect(api.calls.filter((c) => c.method !== 'GET')).toEqual([{
      method: 'PUT', path: '/api/projects/1/ownership',
      body: { rules: 'url:*/cart* ana', codeowners: '* @org/web @org/ops\n!x', owners: { '@org/web': 2 } },
    }])
  })

  it('is read-only for viewers', async () => {
    login('viewer')
    await mountInApp(Page)
    await settle()
    expect(area('rules').disabled).toBe(true)
    expect(text()).toContain(t('ownership.readOnly'))
    expect(text()).not.toContain(t('ownership.later'))
  })
})
