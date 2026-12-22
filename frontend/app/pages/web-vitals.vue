<script setup lang="ts">
import type { TableColumn } from '@nuxt/ui'
import type { Vital, VitalsResponse, VitalStats } from '~/utils/types'

// Web Vitals (#21): p75 per page and release, colored by Google's limits.
useHead({ title: `${t('nav.webVitals')} · CSPScout` })
const { state, window } = useScope()
const { data, error, loading } = usePanel(() => api<VitalsResponse>('/api/vitals', { body: { project: state.value.project, ...window.value } }))

const order = Object.keys(VITALS) as Vital[]
type Row = VitalsResponse['items'][number]
const p75 = (v: Vital, s: VitalStats) => s[v]?.p75
const columns: TableColumn<Row>[] = [
  { accessorKey: 'page', header: t('vitals.page'), cell: ({ row }) => h('span', { class: 'mono block max-w-[28rem] truncate font-medium text-highlighted', title: row.original.page }, row.original.page || '–') },
  { accessorKey: 'release', header: t('releases.release'), cell: ({ row }) => h('span', { class: 'mono text-muted' }, row.original.release || '–') },
  ...order.map((v): TableColumn<Row> => ({
    id: v, header: VITALS[v].label,
    cell: ({ row }) => h('span', { class: ['tabular font-medium', vitalTone(v, p75(v, row.original.vitals))], title: t('vitals.samples', { n: num(row.original.vitals[v]?.count ?? 0) }) }, vitalText(v, p75(v, row.original.vitals))),
  })),
]
</script>

<template>
  <UDashboardPanel id="web-vitals">
    <template #header>
      <UDashboardNavbar :title="t('nav.webVitals')">
        <template #leading><UDashboardSidebarCollapse /></template>
        <template #right><ScopeBar /></template>
      </UDashboardNavbar>
    </template>

    <template #body>
      <UAlert v-if="error" color="error" variant="subtle" :title="error" />
      <div v-else class="space-y-4">
        <div class="grid grid-cols-2 gap-3 md:grid-cols-5">
          <div v-for="v in order" :key="v" class="rounded-lg border border-default p-4">
            <p class="flex items-center gap-2 text-sm text-muted">
              <span>{{ VITALS[v].label }} p75</span>
              <UTooltip :text="t(`vitals.${v}`)"><UIcon name="i-lucide-info" class="size-3.5 text-dimmed" /></UTooltip>
            </p>
            <USkeleton v-if="loading && !data" class="mt-1 h-8 w-24" />
            <p v-else class="tabular mt-1 text-2xl font-semibold" :class="vitalTone(v, data?.totals[v]?.p75)">{{ vitalText(v, data?.totals[v]?.p75) }}</p>
            <p class="mt-1 text-xs text-muted">{{ t('vitals.samples', { n: num(data?.totals[v]?.count ?? 0) }) }}</p>
          </div>
        </div>
        <div v-if="data && !data.items.length && !loading" class="rounded-lg border border-default px-4 py-10 text-center">
          <p class="text-sm font-medium">{{ t('vitals.empty') }}</p>
          <p class="mt-1 text-xs text-muted">{{ t('vitals.emptyHint') }}</p>
        </div>
        <UTable v-else :data="data?.items ?? []" :columns="columns" :loading="loading && !data" class="rounded-lg border border-default" :ui="{ td: 'py-2.5' }" />
        <p class="text-xs text-muted">{{ t('vitals.limits') }}</p>
      </div>
    </template>
  </UDashboardPanel>
</template>
