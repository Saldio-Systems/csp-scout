declare module '#app' {
  interface PageMeta { admin?: boolean; public?: boolean }
}

export default defineNuxtRouteMiddleware(async (to) => {
  const me = useMe()
  if (me.value === undefined) await loadMe()
  if (to.path === '/login') return me.value ? navigateTo((to.query.next as string) || '/') : undefined
  if (!me.value) return navigateTo({ path: '/login', query: to.fullPath === '/' ? {} : { next: to.fullPath } })
  if (me.value.must_change_password && to.path !== '/change-password') return navigateTo('/change-password')
  if (to.meta.admin && me.value.role !== 'admin') return navigateTo('/')
})
