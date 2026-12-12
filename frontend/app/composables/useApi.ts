import type { FetchError } from 'ofetch'

/** Messages from the backend come as { error, message }. */
export function errorMessage(e: unknown): string {
  const err = e as FetchError<{ message?: string }>
  if (err?.data?.message) return err.data.message
  if (err?.statusCode === 429) return 'Zu viele Anfragen. Bitte kurz warten'
  if (err?.statusCode && err.statusCode >= 500) return 'Serverfehler. Bitte später erneut versuchen'
  if (err?.statusCode === undefined) return 'Server nicht erreichbar'
  return err?.message ?? 'Unbekannter Fehler'
}

type Opts = { method?: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE'; body?: unknown; query?: Record<string, unknown> }

/** Same-origin JSON calls. A 401 ends the session and leads to the login page. */
export function api<T>(path: string, opts: Opts = {}): Promise<T> {
  return $fetch<T>(path, {
    method: opts.method ?? (opts.body === undefined ? 'GET' : 'POST'),
    body: opts.body as Record<string, unknown> | undefined,
    query: opts.query,
    credentials: 'same-origin',
    async onResponseError({ response }) {
      if (response.status === 401 && !path.startsWith('/api/auth/login')) {
        useMe().value = null
        const route = useRoute()
        if (route.path !== '/login') await navigateTo({ path: '/login', query: { next: route.fullPath } })
      }
    },
  })
}
