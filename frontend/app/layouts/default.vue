<script setup lang="ts">
import type { CommandPaletteGroup, NavigationMenuItem } from '@nuxt/ui'
import type { Issue } from '~/utils/types'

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
  const issue = i as Issue
  toast.add({
    title,
    description: `${issue.directive} → ${issue.blocked_host || issue.blocked_kind}`,
    color,
    icon: color === 'error' ? 'i-lucide-rotate-ccw' : 'i-lucide-sparkles',
    actions: [{ label: 'Öffnen', to: link(`/issues/${issue.id}`) }],
  })
}
onLive('issue.new', issueToast('Neues Issue', 'info'))
onLive('issue.regressed', issueToast('Regression', 'error'))

const nav = computed<NavigationMenuItem[]>(() => [
  { label: 'Dashboard', icon: 'i-lucide-layout-dashboard', to: link('/') },
  { label: 'Explorer', icon: 'i-lucide-list-filter', to: link('/explorer') },
  { label: 'Issues', icon: 'i-lucide-shield-alert', to: link('/issues') },
])
const settingsNav = computed<NavigationMenuItem[]>(() => [
  { label: 'Einstellungen', icon: 'i-lucide-settings', to: link('/settings/projects'), active: useRoute().path.startsWith('/settings') },
])
const favorites = computed(() => views.value.filter((v) => v.favorite))

const recentIssues = ref<Issue[]>([])
watch(() => state.value.project, async (p) => {
  if (!p) return
  const r = await api<{ items: Issue[] }>('/api/issues', { body: { project: p, status: ['new', 'investigating', 'regressed'], limit: 30 } }).catch(() => null)
  recentIssues.value = r?.items ?? []
}, { immediate: true })

const groups = computed<CommandPaletteGroup[]>(() => [
  {
    id: 'nav',
    label: 'Navigation',
    items: [
      ...nav.value.map((n) => ({ label: n.label as string, icon: n.icon, to: n.to })),
      { label: 'Projekte & Report-Endpunkte', icon: 'i-lucide-folder-key', to: link('/settings/projects') },
      ...(can('admin') ? [
        { label: 'Benutzer', icon: 'i-lucide-users', to: link('/settings/users') },
        { label: 'Allgemeine Einstellungen', icon: 'i-lucide-sliders-horizontal', to: link('/settings/general') },
        { label: 'Audit-Log', icon: 'i-lucide-scroll-text', to: link('/settings/audit') },
      ] : []),
    ],
  },
  {
    id: 'views',
    label: 'Gespeicherte Views',
    items: views.value.map((v) => ({
      label: v.name, suffix: v.shared ? `geteilt von ${v.owner}` : 'privat', icon: v.favorite ? 'i-lucide-star' : 'i-lucide-bookmark',
      onSelect: () => openView(v),
    })),
  },
  {
    id: 'issues',
    label: 'Offene Issues',
    items: recentIssues.value.map((i) => ({
      label: `${i.directive} → ${i.blocked_host || KIND_LABEL[i.blocked_kind] || i.blocked_kind}`,
      suffix: i.document_host, icon: 'i-lucide-shield-alert', to: link(`/issues/${i.id}`),
    })),
  },
])
</script>

<template>
  <UDashboardGroup unit="rem" storage="local">
    <UDashboardSidebar collapsible resizable :default-size="15" :min-size="12" :max-size="22" :ui="{ footer: 'border-t border-default' }">
      <template #header="{ collapsed }">
        <NuxtLink :to="link('/')" class="flex items-center gap-2 font-semibold" aria-label="CSPScout, zum Dashboard">
          <img src="/favicon.svg" alt="" class="size-6 shrink-0">
          <span v-if="!collapsed" class="truncate">CSPScout</span>
        </NuxtLink>
      </template>

      <template #default="{ collapsed }">
        <ProjectSwitcher :collapsed="collapsed" />
        <UDashboardSearchButton :collapsed="collapsed" class="bg-transparent ring-default" label="Suchen…" />
        <UNavigationMenu :collapsed="collapsed" :items="nav" orientation="vertical" tooltip />

        <div v-if="favorites.length && !collapsed" class="mt-4">
          <p class="px-2.5 pb-1 text-xs font-medium text-muted">Favoriten</p>
          <UButton
            v-for="v in favorites" :key="v.id" :label="v.name" icon="i-lucide-star" color="neutral" variant="ghost"
            block class="justify-start" size="sm" @click="openView(v)"
          />
        </div>

        <UNavigationMenu :collapsed="collapsed" :items="settingsNav" orientation="vertical" tooltip class="mt-auto" />
      </template>

      <template #footer="{ collapsed }">
        <UserMenu :collapsed="collapsed" />
      </template>
    </UDashboardSidebar>

    <UDashboardSearch :groups="groups" placeholder="Seite, View oder Issue suchen…" :color-mode="false" />

    <slot />
  </UDashboardGroup>
</template>
