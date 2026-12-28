<script setup lang="ts">
import type { EventCounts, Kpi, PoliciesResponse, TimeSeries } from '~/utils/types'

useHead({ title: `${t('nav.dashboard')} · CSPScout` })
const { body, state, window } = useScope()
const filtered = computed(() => state.value.conds.length > 0)
const link = useScopedLink()
const series = ref<{ data?: TimeSeries }>()
const { data: kpis, error, loading } = usePanel(() => api<{ current: Kpi; previous: Kpi }>('/api/query/kpis', { body: body.value }))
const cur = computed(() => kpis.value?.current)
const prev = computed(() => kpis.value?.previous)
// Errors, feedback, logs, spans and sessions. No `live`, so the backend caches; they ignore the filter.
const { data: events, error: eventsError, loading: eventsLoading } = usePanel(() => {
  const { project, from, to } = body.value
  return api<{ current: EventCounts; previous: EventCounts }>('/api/query/events', { body: { project, from, to } })
})
const issuesOf = (type: string) => {
  const to = link('/issues')
  return { ...to, query: { ...to.query, type } }
}
const kinds = computed(() => ([
  { key: 'errors', icon: 'i-lucide-bug', to: issuesOf('error'), badWhenUp: true },
  { key: 'feedback', icon: 'i-lucide-message-square-text', to: issuesOf('feedback') },
  { key: 'logs', icon: 'i-lucide-logs', to: link('/logs') },
  { key: 'spans', icon: 'i-lucide-waypoints', to: link('/spans') },
  { key: 'sessions', icon: 'i-lucide-monitor-smartphone', to: link('/releases') },
] as const))
// Once per project, not per live tick: a site with per-response nonces has many stored policies.
const policies = ref<PoliciesResponse>()
watch(() => state.value.project, async (p) => {
  policies.value = undefined
  const r = p ? await api<PoliciesResponse>(`/api/projects/${p}/policies`).catch(() => undefined) : undefined
  if (state.value.project === p) policies.value = r // drop a late answer for another project
}, { immediate: true })
const markers = computed(() => (policies.value?.items ?? [])
  .filter((p) => { const ms = Date.parse(p.first_seen); return ms >= Date.parse(window.value.from) && ms < Date.parse(window.value.to) })
  .map((p) => ({ t: p.first_seen, label: t('policies.marker') })))
// Empty project: nothing of any kind in the range, noise included, and nothing in the previous one.
const none = (c: EventCounts) => Object.values(c).every((n) => !n)
const empty = computed(() => cur.value && prev.value && !cur.value.total_with_noise && !prev.value.total_with_noise
  && events.value && none(events.value.current) && none(events.value.previous))
</script>

<template>
  <UDashboardPanel id="dashboard">
    <template #header>
      <UDashboardNavbar :title="t('nav.dashboard')">
        <template #leading><UDashboardSidebarCollapse /></template>
        <template #right><ScopeBar /></template>
      </UDashboardNavbar>
      <UDashboardToolbar><FilterBar /></UDashboardToolbar>
    </template>

    <template #body>
      <UAlert v-if="error || eventsError" color="error" variant="subtle" icon="i-lucide-circle-alert" :title="error || eventsError" />
      <EmptyIntegration v-else-if="empty" />
      <div v-else class="space-y-4">
        <div class="grid grid-cols-2 gap-3 md:grid-cols-3 xl:grid-cols-6">
          <KpiCard :label="t('dashboard.reports')" icon="i-lucide-shield-alert" :value="cur?.reports" :previous="prev?.reports" bad-when-up :loading="loading" :to="link('/explorer')" />
          <KpiCard
            v-for="k in kinds" :key="k.key" :label="t(`dashboard.${k.key}`)" :icon="k.icon" :value="events?.current[k.key]" :previous="events?.previous[k.key]"
            :bad-when-up="'badWhenUp' in k" :loading="eventsLoading" :sub="filtered ? t('dashboard.projectWide') : undefined" :to="k.to"
          />
        </div>

        <LatestIssuesPanel />

        <h2 class="pt-2 text-sm font-semibold text-highlighted">{{ t('dashboard.cspSection') }}</h2>
        <div class="grid grid-cols-2 gap-3 md:grid-cols-3 xl:grid-cols-6">
          <KpiCard
            :label="t('dashboard.reports')" icon="i-lucide-activity" :value="cur?.reports" :previous="prev?.reports" bad-when-up :loading="loading"
            :spark="series?.data?.total" :sub="cur ? (filtered ? t('dashboard.filtered') : t(state.noise ? 'dashboard.noiseIncluded' : 'dashboard.noiseHidden', { pct: pct(cur.noise, cur.total_with_noise) })) : undefined" :to="link('/explorer')"
          />
          <KpiCard
            :label="t('dashboard.blocked')" icon="i-lucide-shield-x" :value="cur?.enforce" :previous="prev?.enforce" bad-when-up :loading="loading"
            :hint="t('dashboard.blockedHint')"
            :sub="cur ? t('dashboard.ofReports', { pct: pct(cur.enforce, cur.reports) }) : undefined"
          />
          <KpiCard :label="t('dashboard.blockedHosts')" icon="i-lucide-globe-lock" :value="cur?.blocked_hosts" :previous="prev?.blocked_hosts" bad-when-up :loading="loading" :hint="t('dashboard.blockedHostsHint')" />
          <KpiCard :label="t('dashboard.newHosts')" icon="i-lucide-sparkles" :value="cur?.new_hosts" :previous="prev?.new_hosts" bad-when-up :loading="loading" :hint="t('dashboard.newHostsHint')" :sub="filtered ? t('dashboard.projectWide') : undefined" />
          <KpiCard :label="t('dashboard.visitors')" icon="i-lucide-users" :value="cur?.reporters" :previous="prev?.reporters" :loading="loading" :hint="t('dashboard.visitorsHint')" />
          <KpiCard :label="t('nav.issues')" icon="i-lucide-shield-alert" :value="cur?.issues" :previous="prev?.issues" bad-when-up :loading="loading" :hint="t('dashboard.issuesHint')" :to="link('/issues')" />
        </div>

        <TimeseriesPanel ref="series" :markers="markers" />

        <div class="grid gap-4 xl:grid-cols-3">
          <TopList class="xl:col-span-2" :title="t('dashboard.blockedHosts')" field="blocked_host" mono skip-empty :hint="t('dashboard.topBlockedHint')" :limit="10" />
          <NewSeenPanel />
        </div>

        <div class="grid gap-4 md:grid-cols-2 xl:grid-cols-3">
          <TopList :title="t('dashboard.directives')" field="directive" mono />
          <TopList :title="t('dashboard.kind')" field="blocked_kind" :hint="t('dashboard.kindHint')" />
          <TopList :title="t('dashboard.pages')" field="document_host" mono />
        </div>

        <div class="grid gap-4 md:grid-cols-2 xl:grid-cols-3">
          <TopList :title="t('field.document_path')" field="document_path" mono :hint="t('dashboard.pathsHint')" />
          <TopList :title="t('dashboard.sourceFiles')" field="source_file" mono skip-empty :hint="t('dashboard.sourceFilesHint')" />
          <TopList :title="t('dashboard.campaigns')" field="utm_campaign" skip-empty :hint="t('dashboard.campaignsHint')" />
        </div>

        <div class="grid gap-4 md:grid-cols-2 xl:grid-cols-4">
          <DonutPanel :title="t('field.disposition')" field="disposition" :hint="t('dashboard.modeHint')" />
          <DonutPanel :title="t('field.browser')" field="browser" />
          <DonutPanel :title="t('field.device')" field="device" />
          <DonutPanel :title="t('field.env')" field="env" :hint="t('dashboard.envHint')" />
        </div>

        <HeatmapPanel />
      </div>
    </template>
  </UDashboardPanel>
</template>
