import { beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope } from 'vue'
import type { Cond } from '~/utils/types'

const reset = () => {
  useScopeState().value = { range: '24h', conds: [], noise: false }
  useLiveMode().value = true
}

describe('useScope', () => {
  beforeEach(reset)

  it('ends a preset window on a 10 s boundary and spans the range', () => {
    useScopeState().value.range = '1h'
    const { window } = useScope()
    const from = Date.parse(window.value.from)
    const to = Date.parse(window.value.to)
    expect(to % 10_000).toBe(0)
    expect(to - from).toBe(3600 * 1000)
  })

  it('falls back to 24 h for an unknown range and uses from/to when custom', () => {
    const { state, window } = useScope()
    state.value.range = 'bogus'
    expect(Date.parse(window.value.to) - Date.parse(window.value.from)).toBe(86400 * 1000)
    state.value = { ...state.value, range: 'custom', from: '2026-01-01T00:00:00.000Z', to: '2026-01-02T00:00:00.000Z' }
    expect(window.value).toEqual({ from: '2026-01-01T00:00:00.000Z', to: '2026-01-02T00:00:00.000Z' })
  })

  it('hides noise unless asked and is not live for a custom range', () => {
    const { state, filter, body, setRange } = useScope()
    expect(filter.value).toEqual({ and: [{ field: 'is_noise', op: 'eq', value: false }] })
    expect(body.value.live).toBe(true)
    state.value.noise = true
    expect(filter.value).toEqual({ and: [] })
    setRange(new Date('2026-01-01T00:00:00Z'), new Date('2026-01-01T01:00:00Z'))
    expect(state.value.range).toBe('custom')
    expect(body.value.live).toBe(false)
  })

  it('replaces an eq/in condition on the same field and keeps the others', () => {
    const { state, addCond } = useScope()
    const other: Cond = { field: 'directive', op: 'contains', value: 'script' }
    state.value.conds = [{ field: 'directive', op: 'eq', value: 'img-src' }, other]
    addCond({ field: 'directive', op: 'in', value: ['script-src'] })
    expect(state.value.conds).toEqual([other, { field: 'directive', op: 'in', value: ['script-src'] }])
  })
})

describe('useScopedLink', () => {
  beforeEach(reset)

  it('leaves defaults out of the query', () => {
    expect(useScopedLink()('/issues')).toEqual({ path: '/issues', query: {} })
  })

  it('carries project, range, filter and noise', () => {
    const conds: Cond[] = [{ field: 'blocked_host', op: 'eq', value: 'x.example' }]
    useScopeState().value = { project: 3, range: 'custom', from: 'a', to: 'b', conds, noise: true }
    expect(useScopedLink()('/explorer').query).toEqual({
      p: '3', range: 'custom', from: 'a', to: 'b', f: JSON.stringify(conds), noise: '1',
    })
  })
})

describe('useScopeSync', () => {
  beforeEach(reset)

  it('reads the scope from the URL, ignoring broken values, and writes changes back', async () => {
    const router = useRouter()
    await router.replace({ query: { p: '7', range: 'bogus', f: '{not json', noise: '1' } })
    const scope = effectScope()
    scope.run(() => useScopeSync())
    const state = useScopeState()
    expect(state.value).toMatchObject({ project: 7, range: '24h', conds: [], noise: true })

    state.value.range = '7d'
    await vi.waitFor(() => expect(router.currentRoute.value.query).toMatchObject({ p: '7', range: '7d', noise: '1' }))
    expect(router.currentRoute.value.query.f).toBeUndefined()
    scope.stop()
    await router.replace({ query: {} })
  })

  it('keeps valid conditions and drops a custom range without from/to', async () => {
    const router = useRouter()
    const conds = [{ field: 'directive', op: 'eq', value: 'img-src' }, { nope: 1 }]
    await router.replace({ query: { p: '2', range: 'custom', f: JSON.stringify(conds) } })
    const scope = effectScope()
    scope.run(() => useScopeSync())
    expect(useScopeState().value).toMatchObject({ project: 2, range: '24h', conds: [conds[0]] })
    scope.stop()
    await router.replace({ query: {} })
  })
})
