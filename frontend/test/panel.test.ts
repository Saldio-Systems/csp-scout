import { beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope, nextTick, ref } from 'vue'

/** A promise the test settles by hand. */
function deferred<T>() {
  let resolve!: (v: T) => void
  let reject!: (e: unknown) => void
  const promise = new Promise<T>((res, rej) => ((resolve = res), (reject = rej)))
  return { promise, resolve, reject }
}

const inScope = <T>(fn: () => T) => effectScope().run(fn)!

describe('usePanel', () => {
  beforeEach(() => {
    useScopeState().value = { project: 1, range: '24h', conds: [], noise: false }
  })

  it('does not load without a project', () => {
    useScopeState().value.project = undefined
    const fn = vi.fn()
    inScope(() => usePanel(fn))
    expect(fn).not.toHaveBeenCalled()
  })

  it('loads data and reports errors as text', async () => {
    const p = inScope(() => usePanel(() => Promise.resolve(42)))
    await vi.waitFor(() => expect(p.data.value).toBe(42))
    expect(p.loading.value).toBe(false)

    const q = inScope(() => usePanel(() => Promise.reject({ statusCode: 503 })))
    await vi.waitFor(() => expect(q.error.value).toBe(t('apiError.server')))
    expect(q.loading.value).toBe(false)
  })

  it('reloads when a dependency changes and drops a late answer', async () => {
    const calls: ReturnType<typeof deferred<string>>[] = []
    const dep = ref(0)
    const p = inScope(() => usePanel(() => {
      const d = deferred<string>()
      calls.push(d)
      return d.promise
    }, [dep]))
    dep.value++
    await nextTick()
    expect(calls).toHaveLength(2)

    calls[1]!.resolve('new')
    await vi.waitFor(() => expect(p.data.value).toBe('new'))
    calls[0]!.resolve('old')
    await new Promise((r) => setTimeout(r))
    expect(p.data.value).toBe('new')
    expect(p.loading.value).toBe(false)
  })
})
