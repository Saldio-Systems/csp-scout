import type { WatchSource } from 'vue'

/**
 * Loads one dashboard panel and reloads it when the scope, the tick or `deps` change.
 * Old data stays visible while reloading, so live updates do not flicker; late answers are dropped.
 */
export function usePanel<T>(fn: () => Promise<T>, deps: WatchSource[] = []) {
  const data = shallowRef<T>()
  const error = ref<string>()
  const loading = ref(false)
  const { key, state } = useScope()
  let seq = 0

  async function run() {
    if (!state.value.project) return
    const mine = ++seq
    loading.value = true
    try {
      const r = await fn()
      if (mine === seq) {
        data.value = r
        error.value = undefined
      }
    } catch (e) {
      if (mine === seq) error.value = errorMessage(e)
    } finally {
      if (mine === seq) loading.value = false
    }
  }

  watch([key, ...deps], run, { immediate: true })
  return { data, error, loading, refresh: run }
}
