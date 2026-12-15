<script setup lang="ts">
import type { TableColumn } from '@nuxt/ui'
import type { ReleaseHealth, ReleasesResponse } from '~/utils/types'

useHead({ title: `${t('nav.releases')} · CSPScout` })
const { state, window } = useScope()
const UBadge = resolveComponent('UBadge')

// '*' stands for "every environment": a select item cannot hold undefined or ''.
const ALL = '*'
const environment = ref(ALL)
const { data, error, loading } = usePanel(
  () => api<ReleasesResponse>('/api/releases', {
    body: { project: state.value.project, ...window.value, environment: environment.value === ALL ? undefined : environment.value },
  }),
  [environment],
)
watch(() => state.value.project, () => (environment.value = ALL))
// shortcut: sessions without an environment show only under "all"; a sentinel value if someone needs them alone.
const envItems = computed(() => [
  { label: t('releases.allEnvironments'), value: ALL },
  ...(data.value?.environments ?? []).filter(Boolean).map((e) => ({ label: e, value: e })),
])

/** A 0–1 rate as a percentage with up to two decimals, as Sentry shows crash-free rates. */
const rate = (v: number | null | undefined) =>
  v == null ? '–' : `${(v * 100).toLocaleString(intl, { maximumFractionDigits: 2 })} %`
// Below 99 % crash-free is worth a look, below 95 % is bad (Sentry's own colour steps differ by platform).
const tone = (v: number | null) => (v == null ? 'text-muted' : v < 0.95 ? 'text-error' : v < 0.99 ? 'text-warning' : 'text-success')

const totals = computed(() => data.value?.totals)
const kpis = computed<{ label: string; hint?: string; value: string; cls: string }[]>(() => {
  const x = totals.value
  return [
    { label: t('releases.crashFreeSessions'), hint: t('releases.crashFreeSessionsHint'), value: rate(x?.crash_free_sessions), cls: tone(x?.crash_free_sessions ?? null) },
    { label: t('releases.crashFreeUsers'), hint: t('releases.crashFreeUsersHint'), value: rate(x?.crash_free_users), cls: tone(x?.crash_free_users ?? null) },
    { label: t('releases.sessions'), value: x ? short(x.sessions) : '–', cls: '' },
    { label: t('releases.crashes'), value: x ? short(x.crashes) : '–', cls: x?.crashes ? 'text-error' : '' },
  ]
})
const usersMissing = computed(() => !!data.value?.items.length && totals.value?.users == null)

const columns: TableColumn<ReleaseHealth>[] = [
  { accessorKey: 'release', header: t('releases.release'), cell: ({ row }) => h('span', { class: 'mono font-medium text-highlighted' }, row.original.release) },
  {
    accessorKey: 'adoption', header: t('releases.adoption'),
    cell: ({ row }) => h('div', { class: 'flex min-w-28 items-center gap-2' }, [
      h('div', { class: 'h-1.5 w-16 overflow-hidden rounded-full bg-elevated', 'aria-hidden': 'true' }, [
        h('div', { class: 'h-full bg-primary', style: { width: `${(row.original.adoption ?? 0) * 100}%` } }),
      ]),
      h('span', { class: 'tabular text-muted' }, rate(row.original.adoption)),
    ]),
  },
  { accessorKey: 'crash_free_sessions', header: t('releases.crashFreeSessions'), cell: ({ row }) => h('span', { class: ['tabular font-medium', tone(row.original.crash_free_sessions)] }, rate(row.original.crash_free_sessions)) },
  { accessorKey: 'crash_free_users', header: t('releases.crashFreeUsers'), cell: ({ row }) => h('span', { class: ['tabular font-medium', tone(row.original.crash_free_users)] }, rate(row.original.crash_free_users)) },
  { accessorKey: 'sessions', header: t('releases.sessions'), cell: ({ row }) => h('span', { class: 'tabular' }, short(row.original.sessions)) },
  { accessorKey: 'users', header: t('releases.users'), cell: ({ row }) => h('span', { class: 'tabular text-muted' }, row.original.users == null ? '–' : short(row.original.users)) },
  {
    accessorKey: 'crashes', header: t('releases.crashes'),
    cell: ({ row }) => row.original.crashes
      ? h(UBadge, { label: short(row.original.crashes), color: 'error', variant: 'subtle', size: 'sm' })
      : h('span', { class: 'tabular text-muted' }, '0'),
  },
  { accessorKey: 'errors', header: t('releases.errors'), cell: ({ row }) => h('span', { class: 'tabular', title: t('releases.errorsHint') }, short(row.original.errors)) },
  { accessorKey: 'last_seen', header: t('releases.lastSeen'), cell: ({ row }) => h('span', { class: 'whitespace-nowrap text-muted', title: dateTime(row.original.last_seen) }, row.original.last_seen ? ago(row.original.last_seen) : '–') },
]
</script>

<template>
  <UDashboardPanel id="releases">
    <template #header>
      <UDashboardNavbar :title="t('nav.releases')">
        <template #leading><UDashboardSidebarCollapse /></template>
        <template #right><ScopeBar /></template>
      </UDashboardNavbar>
      <UDashboardToolbar>
        <USelect v-model="environment" :items="envItems" icon="i-lucide-server" size="sm" class="w-48" :aria-label="t('releases.environment')" />
      </UDashboardToolbar>
    </template>

    <template #body>
      <UAlert v-if="error" color="error" variant="subtle" :title="error" />
      <div v-else class="space-y-4">
        <div class="grid grid-cols-2 gap-3 md:grid-cols-4">
          <div v-for="k in kpis" :key="k.label" class="rounded-lg border border-default p-4">
            <p class="flex items-center gap-2 text-sm text-muted">
              <span class="truncate">{{ k.label }}</span>
              <UTooltip v-if="k.hint" :text="k.hint"><UIcon name="i-lucide-info" class="size-3.5 text-dimmed" /></UTooltip>
            </p>
            <USkeleton v-if="loading && !data" class="mt-1 h-8 w-24" />
            <p v-else class="tabular mt-1 text-2xl font-semibold" :class="k.cls || 'text-highlighted'">{{ k.value }}</p>
          </div>
        </div>
        <UAlert v-if="usersMissing" color="warning" variant="subtle" icon="i-lucide-triangle-alert" :title="t('releases.usersUnavailable')" />
        <div v-if="data && !data.items.length && !loading" class="rounded-lg border border-default px-4 py-10 text-center">
          <p class="text-sm font-medium">{{ t('releases.empty') }}</p>
          <p class="mt-1 text-xs text-muted">{{ t('releases.emptyHint') }}</p>
        </div>
        <UTable v-else :data="data?.items ?? []" :columns="columns" :loading="loading && !data" class="rounded-lg border border-default" :ui="{ td: 'py-2.5' }" />
      </div>
    </template>
  </UDashboardPanel>
</template>
