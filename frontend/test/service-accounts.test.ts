import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { byText, mountInApp, settle, stubApi, type, unmountAll } from './mount'
import { login } from './fixtures'
import Page from '~/pages/settings/service-accounts.vue'
import AuditPage from '~/pages/settings/audit.vue'
import type { ServiceAccount } from '~/utils/types'

const token = { id: 7, name: 'ci', scopes: ['config:write'], created_by: 'root', created_at: '2026-12-01T00:00:00Z', expires_at: null, last_used_at: null, revoked_at: null }
const accounts: ServiceAccount[] = [
  { id: 1, name: 'opentofu', description: 'Infra repo', created_by: 'root', created_at: '2026-12-01T00:00:00Z', disabled_at: null, tokens: [token, { ...token, id: 8, name: 'old', expires_at: '2020-01-01T00:00:00Z' }] },
  { id: 2, name: 'legacy', description: '', created_by: null, created_at: '2026-12-01T00:00:00Z', disabled_at: '2026-12-02T00:00:00Z', tokens: [] },
]
const SECRET = `cspsa_${'a'.repeat(64)}`

let api: ReturnType<typeof stubApi>
const text = () => document.body.textContent ?? ''
const writes = () => api.calls.filter((c) => c.method !== 'GET')
const input = (name: string) => document.body.querySelector<HTMLInputElement>(`input[name="${name}"]`)!
async function click(selector: string, label: string) {
  byText(selector, label).click()
  await settle()
}
async function submit(form: string) {
  document.getElementById(form)!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
  await settle()
}

describe('service accounts', () => {
  beforeEach(() => {
    login('admin')
    api = stubApi({
      '/api/service-accounts': (body: unknown) => (body ? { id: 3 } : accounts),
      '/api/service-accounts/1': () => undefined,
      '/api/service-accounts/2': () => undefined,
      '/api/service-accounts/1/tokens': (body: unknown) => (body ? { id: 9, token: SECRET } : undefined),
      '/api/audit': [
        { id: 2, at: '2026-12-01T00:00:00Z', actor: 'opentofu', service_account_id: 1, token_id: 7, token: 'ci', action: 'project.create', target: 'shop', details: {} },
        { id: 1, at: '2026-12-01T00:00:00Z', actor: null, service_account_id: null, token_id: null, token: null, action: 'x', target: null, details: {} },
      ],
    })
    vi.stubGlobal('fetch', api.fetch)
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    unmountAll()
  })

  it('lists accounts with their tokens and creates an account', async () => {
    await mountInApp(Page)
    await settle()
    for (const s of ['opentofu', 'Infra repo', 'ci', 'config:write', 'legacy', t('users.disabled')]) expect(text()).toContain(s)
    expect(text()).toContain(t('serviceAccounts.expired', { at: dateTime('2020-01-01T00:00:00Z') }))
    await click('button', t('serviceAccounts.new'))
    type(input('name'), 'terraform')
    await submit('service-account')
    expect(writes()).toEqual([{ method: 'POST', path: '/api/service-accounts', body: { name: 'terraform', description: '' } }])
  })

  it('warns about config:write and shows a new token once', async () => {
    await mountInApp(Page)
    await settle()
    await click('button', t('tokens.new'))
    expect(text()).not.toContain(t('serviceAccounts.configWarning'))
    type(input('token-name'), 'deploy')
    type(input('expires'), '2099-01-31')
    document.body.querySelectorAll<HTMLElement>('[role="checkbox"]')[1]!.click()
    await settle()
    expect(text()).toContain(t('serviceAccounts.configWarning'))
    await submit('service-account-token')
    expect(writes()).toEqual([{
      method: 'POST', path: '/api/service-accounts/1/tokens',
      body: { name: 'deploy', scopes: ['config:write'], expires_at: new Date('2099-01-31T23:59:59').toISOString() },
    }])
    expect(text()).toContain(SECRET)
  })

  it('disables, enables and revokes', async () => {
    await mountInApp(Page)
    await settle()
    await click('button', t('users.disable'))
    await click('button', t('users.enable'))
    await click('button', t('projects.revoke'))
    await click('[role="dialog"] button', t('projects.revoke'))
    expect(writes()).toEqual([
      { method: 'PATCH', path: '/api/service-accounts/1', body: { disabled: true } },
      { method: 'PATCH', path: '/api/service-accounts/2', body: { disabled: false } },
      { method: 'DELETE', path: '/api/service-accounts/1/tokens/7', body: undefined },
    ])
  })

  it('names the service account and its token in the audit log', async () => {
    await mountInApp(AuditPage)
    await settle()
    expect(text()).toContain('opentofu')
    expect(text()).toContain(t('audit.serviceAccount', { token: 'ci' }))
    expect(text()).toContain(t('audit.system'))
  })
})
