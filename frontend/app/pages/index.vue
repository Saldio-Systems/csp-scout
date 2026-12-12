<script setup lang="ts">
import type { Kpi, TimeSeries } from '~/utils/types'

useHead({ title: 'Dashboard · CSPScout' })
const { body, state } = useScope()
const filtered = computed(() => state.value.conds.length > 0)
const link = useScopedLink()
const series = ref<{ data?: TimeSeries }>()
const { data: kpis, error, loading } = usePanel(() => api<{ current: Kpi; previous: Kpi }>('/api/query/kpis', { body: body.value }))
const cur = computed(() => kpis.value?.current)
const prev = computed(() => kpis.value?.previous)
// Empty project: no report at all in the range, noise included, and nothing in the previous range.
const empty = computed(() => cur.value && prev.value && !cur.value.total_with_noise && !prev.value.total_with_noise)
</script>

<template>
  <UDashboardPanel id="dashboard">
    <template #header>
      <UDashboardNavbar title="Dashboard">
        <template #leading><UDashboardSidebarCollapse /></template>
        <template #right><ScopeBar /></template>
      </UDashboardNavbar>
      <UDashboardToolbar><FilterBar /></UDashboardToolbar>
    </template>

    <template #body>
      <UAlert v-if="error" color="error" variant="subtle" icon="i-lucide-circle-alert" :title="error" />
      <EmptyIntegration v-else-if="empty" />
      <div v-else class="space-y-4">
        <div class="grid grid-cols-2 gap-3 md:grid-cols-3 xl:grid-cols-6">
          <KpiCard
            label="Reports" icon="i-lucide-activity" :value="cur?.reports" :previous="prev?.reports" bad-when-up :loading="loading"
            :spark="series?.data?.total" :sub="cur ? (filtered ? 'gefiltert' : state.noise ? `inkl. ${pct(cur.noise, cur.total_with_noise)} Rauschen` : `${pct(cur.noise, cur.total_with_noise)} Rauschen ausgeblendet`) : undefined" :to="link('/explorer')"
          />
          <KpiCard
            label="Blockiert" icon="i-lucide-shield-x" :value="cur?.enforce" :previous="prev?.enforce" bad-when-up :loading="loading"
            hint="Verstösse unter einer durchgesetzten Policy: hier ist im Browser tatsächlich etwas nicht geladen oder ausgeführt worden."
            :sub="cur ? `${pct(cur.enforce, cur.reports)} der Reports` : undefined"
          />
          <KpiCard label="Blockierte Hosts" icon="i-lucide-globe-lock" :value="cur?.blocked_hosts" :previous="prev?.blocked_hosts" bad-when-up :loading="loading" hint="Verschiedene fremde Hosts, die geladen werden sollten." />
          <KpiCard label="Neue Hosts" icon="i-lucide-sparkles" :value="cur?.new_hosts" :previous="prev?.new_hosts" bad-when-up :loading="loading" hint="Erstmals in diesem Zeitraum gesehen, im ganzen Projekt. Häufigster Hinweis auf eingeschleuste Skripte." :sub="filtered ? 'projektweit, ohne Filter' : undefined" />
          <KpiCard label="Betroffene Besucher" icon="i-lucide-users" :value="cur?.reporters" :previous="prev?.reporters" :loading="loading" hint="Geschätzt aus einem täglich wechselnden, anonymen Hash. Keine IP gespeichert." />
          <KpiCard label="Issues" icon="i-lucide-shield-alert" :value="cur?.issues" :previous="prev?.issues" bad-when-up :loading="loading" hint="Verschiedene Verstoss-Gruppen mit Aktivität im Zeitraum." :to="link('/issues')" />
        </div>

        <TimeseriesPanel ref="series" />

        <div class="grid gap-4 xl:grid-cols-3">
          <TopList class="xl:col-span-2" title="Blockierte Hosts" field="blocked_host" mono skip-empty hint="Was geladen werden sollte. Klick filtert." :limit="10" />
          <NewSeenPanel />
        </div>

        <div class="grid gap-4 md:grid-cols-2 xl:grid-cols-3">
          <TopList title="Directives" field="directive" mono />
          <TopList title="Art des Verstosses" field="blocked_kind" hint="Inline-Code und eval() deuten auf XSS oder fehlende Nonces, fremde Hosts auf Drittanbieter oder Skimmer." />
          <TopList title="Betroffene Seiten" field="document_host" mono />
        </div>

        <div class="grid gap-4 xl:grid-cols-2">
          <TopList title="Seiten (Pfad)" field="document_path" mono hint="Aus Rohdaten, mit Anzahl betroffener Besucher." />
          <TopList title="Quelldateien" field="source_file" mono skip-empty hint="Welches Skript den Verstoss ausgelöst hat." />
        </div>

        <div class="grid gap-4 md:grid-cols-2 xl:grid-cols-4">
          <DonutPanel title="Modus" field="disposition" hint="enforce: blockiert. report: nur gemeldet (Report-Only)." />
          <DonutPanel title="Browser" field="browser" />
          <DonutPanel title="Gerät" field="device" />
          <DonutPanel title="Umgebung" field="env" hint="Aus dem Query-Parameter env der report-uri." />
        </div>

        <HeatmapPanel />
      </div>
    </template>
  </UDashboardPanel>
</template>
