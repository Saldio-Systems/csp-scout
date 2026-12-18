<script setup lang="ts">
import type { TableColumn } from '@nuxt/ui'
import type { CampaignRow, CampaignsResponse } from '~/utils/types'

useHead({ title: `${t('nav.campaigns')} · CSPScout` })
const { body, addCond } = useScope()
const { data, error, loading } = usePanel(() => api<CampaignsResponse>('/api/query/campaigns', { body: body.value }))
const cur = computed(() => data.value?.current)
const prev = computed(() => data.value?.previous)
const empty = computed(() => cur.value && prev.value && !cur.value.campaign_reports && !prev.value.campaign_reports)

// Panels below read only campaign traffic: the scope's filter plus "the page URL had a UTM value".
const within = (cond: unknown) => computed(() => ({ filter: { and: [body.value.filter, cond] } }))
const utmOnly = within({ or: ['utm_source', 'utm_medium', 'utm_campaign'].map((field) => ({ field, op: 'neq', value: '' })) })
const campaignOnly = within({ field: 'utm_campaign', op: 'neq', value: '' })

function select(r: CampaignRow) {
  addCond({ field: 'utm_campaign', op: 'in', value: [r.campaign] })
  addCond({ field: 'utm_source', op: 'in', value: [r.source] })
  addCond({ field: 'utm_medium', op: 'in', value: [r.medium] })
}

const cell = (v: number) => h('span', { class: 'tabular' }, short(v))
const columns: TableColumn<CampaignRow>[] = [
  {
    id: 'campaign', header: t('campaigns.col.campaign'),
    cell: ({ row }) => h('div', { class: 'min-w-0 max-w-[24rem]' }, [
      h('div', { class: 'truncate font-medium text-highlighted' }, valueLabel('utm_campaign', row.original.campaign)),
      h('div', { class: 'truncate text-xs text-muted' }, `${valueLabel('utm_source', row.original.source)} · ${valueLabel('utm_medium', row.original.medium)}`),
    ]),
  },
  { accessorKey: 'reports', header: t('campaigns.col.reports'), cell: ({ row }) => cell(row.original.reports) },
  {
    accessorKey: 'enforce', header: t('campaigns.col.blocked'),
    cell: ({ row }) => h('span', { class: 'tabular' }, [short(row.original.enforce), h('span', { class: 'ml-1 text-xs text-muted' }, pct(row.original.enforce, row.original.reports))]),
  },
  { accessorKey: 'blocked_hosts', header: t('campaigns.col.hosts'), cell: ({ row }) => cell(row.original.blocked_hosts) },
  { accessorKey: 'pages', header: t('campaigns.col.pages'), cell: ({ row }) => cell(row.original.pages) },
  { accessorKey: 'issues', header: t('campaigns.col.issues'), cell: ({ row }) => cell(row.original.issues) },
  { accessorKey: 'reporters', header: t('campaigns.col.visitors'), cell: ({ row }) => h('span', { class: 'tabular text-muted' }, short(row.original.reporters)) },
  { accessorKey: 'last_seen', header: t('campaigns.col.last'), cell: ({ row }) => h('span', { class: 'whitespace-nowrap text-muted', title: dateTime(row.original.last_seen) }, ago(row.original.last_seen)) },
]
</script>

<template>
  <UDashboardPanel id="campaigns">
    <template #header>
      <UDashboardNavbar :title="t('nav.campaigns')">
        <template #leading><UDashboardSidebarCollapse /></template>
        <template #right><ScopeBar /></template>
      </UDashboardNavbar>
      <UDashboardToolbar><FilterBar /></UDashboardToolbar>
    </template>

    <template #body>
      <UAlert v-if="error" color="error" variant="subtle" icon="i-lucide-circle-alert" :title="error" />
      <div v-else class="space-y-4">
        <UAlert v-if="empty" color="neutral" variant="subtle" icon="i-lucide-megaphone" :title="t('campaigns.emptyTitle')" :description="t('campaigns.emptyText')" />

        <div class="grid grid-cols-2 gap-3 md:grid-cols-3 xl:grid-cols-6">
          <KpiCard
            :label="t('campaigns.reports')" icon="i-lucide-megaphone" :value="cur?.campaign_reports" :previous="prev?.campaign_reports" bad-when-up :loading="loading"
            :hint="t('campaigns.reportsHint')" :sub="cur ? t('campaigns.reportsSub', { pct: pct(cur.campaign_reports, cur.reports) }) : undefined"
          />
          <KpiCard
            :label="t('campaigns.campaigns')" icon="i-lucide-flag" :value="cur?.campaigns" :previous="prev?.campaigns" :loading="loading"
            :sub="cur ? t('campaigns.sourcesSub', { n: num(cur.sources) }) : undefined"
          />
          <KpiCard
            :label="t('campaigns.blocked')" icon="i-lucide-shield-x" :value="cur?.enforce" :previous="prev?.enforce" bad-when-up :loading="loading"
            :hint="t('campaigns.blockedHint')" :sub="cur ? t('campaigns.blockedSub', { pct: pct(cur.enforce, cur.campaign_reports) }) : undefined"
          />
          <KpiCard :label="t('campaigns.blockedHosts')" icon="i-lucide-globe-lock" :value="cur?.blocked_hosts" :previous="prev?.blocked_hosts" bad-when-up :loading="loading" :hint="t('campaigns.blockedHostsHint')" />
          <KpiCard :label="t('campaigns.pages')" icon="i-lucide-file-text" :value="cur?.pages" :previous="prev?.pages" :loading="loading" :hint="t('campaigns.pagesHint')" :sub="cur ? t('campaigns.issuesSub', { n: num(cur.issues) }) : undefined" />
          <KpiCard :label="t('campaigns.visitors')" icon="i-lucide-users" :value="cur?.reporters" :previous="prev?.reporters" :loading="loading" :hint="t('campaigns.visitorsHint')" />
        </div>

        <TimeseriesPanel :title="t('campaigns.overTime')" group-by="utm_campaign" :extra="campaignOnly" />

        <div class="grid gap-4 md:grid-cols-2 xl:grid-cols-3">
          <TopList :title="t('campaigns.campaigns')" field="utm_campaign" skip-empty :hint="t('campaigns.topHint')" />
          <TopList :title="t('campaigns.sources')" field="utm_source" skip-empty />
          <TopList :title="t('campaigns.media')" field="utm_medium" skip-empty />
        </div>

        <div class="grid gap-4 xl:grid-cols-2">
          <TopList :title="t('campaigns.landingPages')" field="document_path" mono :extra="utmOnly" :hint="t('campaigns.landingPagesHint')" />
          <TopList :title="t('campaigns.blockedOnCampaign')" field="blocked_host" mono skip-empty :extra="utmOnly" :hint="t('campaigns.blockedOnCampaignHint')" />
        </div>

        <div class="grid gap-4 xl:grid-cols-2">
          <TopList :title="t('campaigns.terms')" field="tag.utm_term" skip-empty />
          <TopList :title="t('campaigns.content')" field="tag.utm_content" skip-empty />
        </div>

        <Panel :title="t('campaigns.breakdown')" :hint="t('campaigns.breakdownHint')" :loading="loading" :empty="!data?.rows.length">
          <UTable
            :data="data?.rows ?? []" :columns="columns" :ui="{ tr: 'cursor-pointer', td: 'py-2' }"
            @select="(_e: Event, row: any) => select(row.original)"
          />
        </Panel>
      </div>
    </template>
  </UDashboardPanel>
</template>
