import { afterEach, describe, expect, it, vi } from 'vitest'
import { mountInApp, settle, stubApi, unmountAll } from './mount'
import AppVersion from '~/components/AppVersion.vue'

const show = async (health: unknown) => {
  vi.stubGlobal('fetch', stubApi({ '/api/health': health }).fetch)
  await mountInApp(AppVersion)
  await settle()
  return document.body.textContent ?? ''
}

describe('app version', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
    unmountAll()
  })

  it('shows the version of the running backend', async () => {
    expect(await show({ status: 'ok', version: '1.2.3' })).toContain('v1.2.3')
  })

  it('shows nothing when the backend does not answer', async () => {
    expect(await show(() => new Response('{}', { status: 400 }))).not.toMatch(/v\d|undefined/)
  })
})
