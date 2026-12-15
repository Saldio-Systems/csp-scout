import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

describe('errorMessage', () => {
  it('translates known codes and otherwise uses the backend message or the status', () => {
    expect(errorMessage({ data: { error: 'last_admin', message: 'x' } })).toBe(t('apiError.last_admin'))
    expect(errorMessage({ data: { error: 'no_such_code', message: 'Raw text' } })).toBe('Raw text')
    expect(errorMessage({ statusCode: 429 })).toBe(t('apiError.rate_limited'))
    expect(errorMessage({ statusCode: 502 })).toBe(t('apiError.server'))
    expect(errorMessage(new Error('offline'))).toBe(t('apiError.unreachable'))
    expect(errorMessage({ statusCode: 404, message: 'Not Found' })).toBe('Not Found')
    expect(errorMessage({ statusCode: 404 })).toBe(t('apiError.unknown'))
  })
})

describe('api', () => {
  // Logged in, so the auth middleware lets the navigation through.
  beforeEach(() => {
    useMe().value = { id: 1, username: 'a', role: 'admin', must_change_password: false }
    return useRouter().replace('/issues?x=1')
  })
  afterEach(async () => {
    vi.unstubAllGlobals()
    await useRouter().replace('/')
  })

  /** Answers every request with this status and records method and path. */
  function answer(status: (path: string) => number) {
    const seen: string[] = []
    vi.stubGlobal('fetch', async (req: Request | string, init?: RequestInit) => {
      const path = new URL(typeof req === 'string' ? req : req.url, 'http://x').pathname
      seen.push(`${init?.method ?? 'GET'} ${path}`)
      return new Response('{}', { status: status(path), headers: { 'content-type': 'application/json' } })
    })
    return seen
  }

  it('sends GET without a body and POST with one', async () => {
    const seen = answer(() => 200)
    await api('/api/a')
    await api('/api/b', { body: { x: 1 } })
    await api('/api/c', { method: 'DELETE' })
    expect(seen).toEqual(['GET /api/a', 'POST /api/b', 'DELETE /api/c'])
  })

  it('ends the session on 401 and leads to the login page', async () => {
    answer(() => 401)
    await expect(api('/api/issues')).rejects.toMatchObject({ statusCode: 401 })
    expect(useMe().value).toBeNull()
    await vi.waitFor(() => expect(useRouter().currentRoute.value).toMatchObject({ path: '/login', query: { next: '/issues?x=1' } }))
  })

  it('does not redirect for a failed login or other errors', async () => {
    answer((p) => (p === '/api/auth/login' ? 401 : 500))
    await expect(api('/api/auth/login', { body: {} })).rejects.toMatchObject({ statusCode: 401 })
    await expect(api('/api/issues')).rejects.toMatchObject({ statusCode: 500 })
    expect(useRouter().currentRoute.value.path).toBe('/issues')
  })
})
