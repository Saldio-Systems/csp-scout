import { mountSuspended } from '@nuxt/test-utils/runtime'
import { defineComponent, h, type Component } from 'vue'
import { UApp } from '#components'

/**
 * Mounts inside UApp: Nuxt UI needs its providers (tooltips, toasts). Popovers teleport to document.body.
 * ECharts is stubbed: happy-dom has no canvas.
 */
export async function mountInApp(comp: Component, props: Record<string, unknown> = {}, route?: string) {
  const w = await mountSuspended(defineComponent({ render: () => h(UApp, null, () => h(comp, props)) }), {
    attachTo: document.body, route, global: { stubs: { echarts: true } },
  })
  mounted.push(w)
  return w
}
const mounted: { unmount: () => void }[] = []

/** Unmounts everything mountInApp mounted; call in afterEach. */
export function unmountAll() {
  mounted.splice(0).forEach((w) => w.unmount())
  document.body.innerHTML = ''
}

/** Stubs fetch: `routes` maps a path prefix to a JSON answer (or a function of the request body). */
export function stubApi(routes: Record<string, unknown>) {
  const calls: { method: string; path: string; body: unknown }[] = []
  const fetch = async (req: Request | string, init?: RequestInit) => {
    const url = new URL(typeof req === 'string' ? req : req.url, 'http://x')
    const body = init?.body ? JSON.parse(String(init.body)) : undefined
    calls.push({ method: init?.method ?? 'GET', path: url.pathname, body })
    const key = Object.keys(routes).sort((a, b) => b.length - a.length).find((k) => url.pathname.startsWith(k))
    if (!key) return new Response('{}', { status: 404, headers: { 'content-type': 'application/json' } })
    const r = routes[key]
    const data = typeof r === 'function' ? r(body, url) : r
    if (data instanceof Response) return data
    return new Response(data === undefined ? null : JSON.stringify(data), {
      status: data === undefined ? 204 : 200, headers: { 'content-type': 'application/json' },
    })
  }
  return { fetch, calls }
}

export const flush = () => new Promise((r) => setTimeout(r, 0))

/** Waits until queued fetches, promises and Vue updates have settled. */
export async function settle(times = 5) {
  for (let i = 0; i < times; i++) await flush()
}

/** The first element under document.body matching `selector` whose text contains `text`. */
export function byText(selector: string, text: string): HTMLElement {
  const el = [...document.body.querySelectorAll<HTMLElement>(selector)].find((e) => e.textContent?.includes(text))
  if (!el) throw new Error(`no ${selector} with text "${text}"`)
  return el
}

/** Types into an input like a user, so v-model sees it. */
export function type(input: HTMLInputElement, value: string) {
  input.value = value
  input.dispatchEvent(new Event('input', { bubbles: true }))
}
