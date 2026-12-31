<script setup lang="ts">
import type { CommandPaletteGroup, NavigationMenuItem } from '@nuxt/ui'
import type { Issue, LiveIssue } from '~/utils/types'

const me = useMe()
const can = useCan()
const toast = useToast()
const link = useScopedLink()
const { state, tick, live } = useScope()
const views = useViewList()

await loadProjects().catch(() => {})
useScopeSync()
loadViews().catch(() => {})

watch(() => state.value.project, (p) => p && openLive(p), { immediate: true })

// Live: new reports reload the panels (at most every 3 s); the clock moves relative ranges.
let last = 0
let pending: ReturnType<typeof setTimeout> | undefined
onLive('batch', () => {
  if (!live.value || state.value.range === 'custom' || pending) return
  const wait = Math.max(0, 3000 - (Date.now() - last))
  pending = setTimeout(() => {
    pending = undefined
    last = Date.now()
    tick.value++
  }, wait)
})
const clock = setInterval(() => live.value && state.value.range !== 'custom' && tick.value++, 60_000)
onBeforeUnmount(() => clearInterval(clock))

const issueToast = (title: string, color: 'info' | 'error') => (i: unknown) => {
  const issue = i as LiveIssue
  toast.add({
    title,
    description: issue.culprit ? `${issue.title} · ${issue.culprit}` : issue.title,
    color,
    icon: color === 'error' ? 'i-lucide-rotate-ccw' : 'i-lucide-sparkles',
    actions: [{ label: t('common.open'), to: link(`/issues/${issue.id}`) }],
  })
}
onLive('issue.new', issueToast(t('nav.newIssue'), 'info'))
onLive('issue.regressed', issueToast(t('status.regressed'), 'error'))

const nav = computed<NavigationMenuItem[]>(() => [
  { label: t('nav.dashboard'), icon: 'i-lucide-layout-dashboard', to: link('/') },
  { label: t('nav.explorer'), icon: 'i-lucide-list-filter', to: link('/explorer') },
  { label: t('nav.issues'), icon: 'i-lucide-shield-alert', to: link('/issues') },
  { label: t('nav.logs'), icon: 'i-lucide-logs', to: link('/logs') },
  { label: t('nav.spans'), icon: 'i-lucide-waypoints', to: link('/spans'), active: ['/spans', '/traces'].some((p) => useRoute().path.startsWith(p)) },
  { label: t('nav.webVitals'), icon: 'i-lucide-gauge', to: link('/web-vitals') },
  { label: t('nav.releases'), icon: 'i-lucide-package', to: link('/releases') },
  { label: t('nav.policies'), icon: 'i-lucide-shield-check', to: link('/policies') },
  { label: t('nav.campaigns'), icon: 'i-lucide-megaphone', to: link('/campaigns') },
])
const settingsNav = computed<NavigationMenuItem[]>(() => [
  { label: t('nav.settings'), icon: 'i-lucide-settings', to: link('/settings/projects'), active: useRoute().path.startsWith('/settings') },
])
const favorites = computed(() => views.value.filter((v) => v.favorite))

const recentIssues = ref<Issue[]>([])
watch(() => state.value.project, async (p) => {
  if (!p) return
  const r = await api<{ items: Issue[] }>('/api/issues', { body: { project: p, status: ['new', 'investigating', 'regressed', 'escalating'], limit: 30 } }).catch(() => null)
  recentIssues.value = r?.items ?? []
}, { immediate: true })

const groups = computed<CommandPaletteGroup[]>(() => [
  {
    id: 'nav',
    label: t('nav.navigation'),
    items: [
      ...nav.value.map((n) => ({ label: n.label as string, icon: n.icon, to: n.to })),
      { label: t('nav.projectsEndpoints'), icon: 'i-lucide-folder-key', to: link('/settings/projects') },
      ...(can('admin') ? [
        { label: t('nav.users'), icon: 'i-lucide-users', to: link('/settings/users') },
        { label: t('nav.generalSettings'), icon: 'i-lucide-sliders-horizontal', to: link('/settings/general') },
        { label: t('nav.auditLog'), icon: 'i-lucide-scroll-text', to: link('/settings/audit') },
      ] : []),
    ],
  },
  {
    id: 'views',
    label: t('nav.savedViews'),
    items: views.value.map((v) => ({
      label: v.name, suffix: v.shared ? t('views.sharedBy', { owner: v.owner }) : t('views.private'), icon: v.favorite ? 'i-lucide-star' : 'i-lucide-bookmark',
      onSelect: () => openView(v),
    })),
  },
  {
    id: 'issues',
    label: t('nav.openIssues'),
    items: recentIssues.value.map((i) => ({
      label: i.title, suffix: i.culprit,
      icon: ISSUE_ICON[i.report_type], to: link(`/issues/${i.id}`),
    })),
  },
])
</script>

<template>
  <UDashboardGroup unit="rem" storage="local">
    <UDashboardSidebar collapsible resizable :default-size="15" :min-size="12" :max-size="22" :ui="{ footer: 'border-t border-default' }">
      <template #header="{ collapsed }">
        <NuxtLink :to="link('/')" class="flex items-center gap-2 font-semibold" :aria-label="t('nav.home')">
          <img src="/favicon.svg" alt="" class="size-6 shrink-0">
          <span v-if="!collapsed" class="truncate">CSPScout</span>
        </NuxtLink>
      </template>

      <template #default="{ collapsed }">
        <ProjectSwitcher :collapsed="collapsed" />
        <UDashboardSearchButton :collapsed="collapsed" class="bg-transparent ring-default" :label="t('nav.search')" />
        <UNavigationMenu :collapsed="collapsed" :items="nav" orientation="vertical" tooltip />

        <div v-if="favorites.length && !collapsed" class="mt-4">
          <p class="px-2.5 pb-1 text-xs font-medium text-muted">{{ t('nav.favorites') }}</p>
          <UButton
            v-for="v in favorites" :key="v.id" :label="v.name" icon="i-lucide-star" color="neutral" variant="ghost"
            block class="justify-start" size="sm" @click="openView(v)"
          />
        </div>

        <UNavigationMenu :collapsed="collapsed" :items="settingsNav" orientation="vertical" tooltip class="mt-auto" />
      </template>

      <template #footer="{ collapsed }">
        <div class="flex w-full flex-col gap-1">
          <UserMenu :collapsed="collapsed" />
          <MadeBy v-if="!collapsed" placement="sidebar" class="px-2.5" />
          <AppVersion v-if="!collapsed" class="px-2.5" />
        </div>
      </template>
    </UDashboardSidebar>

    <UDashboardSearch :groups="groups" :placeholder="t('nav.searchPlaceholder')" :color-mode="false" />

    <slot />
  </UDashboardGroup>
</template>
