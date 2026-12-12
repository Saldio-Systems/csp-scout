import type { Me, Role } from '~/utils/types'

/** undefined: not checked yet; null: logged out. */
export const useMe = () => useState<Me | null | undefined>('me', () => undefined)

export async function loadMe() {
  const me = useMe()
  try {
    me.value = await $fetch<Me>('/api/auth/me', { credentials: 'same-origin' })
  } catch {
    me.value = null
  }
  return me.value
}

const RANK: Record<Role, number> = { viewer: 0, analyst: 1, admin: 2 }
export function useCan() {
  const me = useMe()
  return (role: Role) => !!me.value && RANK[me.value.role] >= RANK[role]
}

export async function logout() {
  await api('/api/auth/logout', { method: 'POST' }).catch(() => {})
  useMe().value = null
  closeLive()
  await navigateTo('/login')
}
