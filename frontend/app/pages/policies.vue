<script setup lang="ts">
import type { TableColumn } from '@nuxt/ui'
import type { CoverageResponse, CoverageRow, PoliciesResponse, PolicyChange, PolicyEntry, FindingSeverity } from '~/utils/types'

useHead({ title: `${t('nav.policies')} · CSPScout` })
const { state, window } = useScope()
const UBadge = resolveComponent('UBadge')

const { data, error, loading } = usePanel(() => api<PoliciesResponse>(`/api/projects/${state.value.project}/policies`))
const { data: coverage, error: coverageError, loading: coverageLoading } = usePanel(
  () => api<CoverageResponse>(`/api/projects/${state.value.project}/policies/coverage`, { query: window.value }),
)
const items = computed(() => data.value?.items ?? [])

const COLOR: Record<FindingSeverity, 'error' | 'warning' | 'neutral' | 'info'> = { high: 'error', medium: 'warning', low: 'neutral', info: 'info' }
const counts = (p: PolicyEntry) =>
  (['high', 'medium', 'low', 'info'] as FindingSeverity[])
    .map((s) => ({ s, n: p.findings.filter((f) => f.severity === s).length }))
    .filter((c) => c.n)

// Compare: the newest policy against the one before it, unless the user picks others.
const from = ref<string>()
const to = ref<string>()
watch(items, (list) => {
  const ids = list.map((p) => p.id)
  if (!to.value || !ids.includes(to.value)) to.value = list[0]?.id
  if (!from.value || !ids.includes(from.value)) from.value = list[1]?.id
}, { immediate: true })
const options = computed(() => items.value.map((p) => ({ label: `${dateTime(p.first_seen)} · ${p.id.slice(0, 8)}`, value: p.id })))
const { data: diff, error: diffError } = usePanel(
  async () => (from.value && to.value
    ? (await api<{ changes: PolicyChange[] }>(`/api/projects/${state.value.project}/policies/diff`, { query: { from: from.value, to: to.value } })).changes
    : undefined),
  [from, to],
)

const mode = (r: CoverageRow) => (r.enforce && r.report ? 'mixed' : r.report ? 'report' : 'enforce')
const MODE = {
  enforce: { label: t('policies.modeEnforce'), color: 'success' },
  report: { label: t('policies.modeReport'), color: 'warning' },
  mixed: { label: t('policies.modeMixed'), color: 'neutral' },
} as const
const columns: TableColumn<CoverageRow>[] = [
  { accessorKey: 'host', header: t('policies.host'), cell: ({ row }) => h('span', { class: 'mono' }, row.original.host || '–') },
  { accessorKey: 'path', header: t('policies.path'), cell: ({ row }) => h('span', { class: 'mono break-all' }, row.original.path || '/') },
  { id: 'mode', header: t('policies.mode'), cell: ({ row }) => h(UBadge, { ...MODE[mode(row.original)], variant: 'subtle', size: 'sm' }) },
  { accessorKey: 'enforce', header: t('policies.enforce'), cell: ({ row }) => h('span', { class: 'tabular' }, short(row.original.enforce)) },
  { accessorKey: 'report', header: t('policies.report'), cell: ({ row }) => h('span', { class: 'tabular' }, short(row.original.report)) },
]
</script>

<template>
  <UDashboardPanel id="policies">
    <template #header>
      <UDashboardNavbar :title="t('nav.policies')">
        <template #leading><UDashboardSidebarCollapse /></template>
        <template #right><ScopeBar /></template>
      </UDashboardNavbar>
    </template>

    <template #body>
      <UAlert v-if="error" color="error" variant="subtle" :title="error" />
      <div v-else class="space-y-4">
        <Panel :title="t('policies.history')" :hint="t('policies.historyHint')" :loading="loading">
          <div v-if="data && !items.length" class="py-8 text-center">
            <p class="text-sm font-medium">{{ t('policies.empty') }}</p>
            <p class="mt-1 text-xs text-muted">{{ t('policies.emptyHint') }}</p>
          </div>
          <UAlert v-if="data?.truncated" color="warning" variant="subtle" icon="i-lucide-triangle-alert" :title="t('policies.truncated')" class="mb-3" />
          <ol class="space-y-3">
            <li v-for="p in items" :key="p.id" class="rounded-lg border border-default p-3">
              <div class="flex flex-wrap items-center gap-2 text-sm">
                <span class="font-medium text-highlighted">{{ t('policies.firstSeen', { date: dateTime(p.first_seen) }) }}</span>
                <span class="text-muted">· {{ t('policies.lastSeen', { ago: ago(p.last_seen) }) }} · {{ t('policies.reports', { n: short(p.report_count) }) }}</span>
                <span v-if="p.variants > 1" class="text-xs text-dimmed">· {{ t('policies.variants', { n: p.variants }) }}</span>
                <span class="ml-auto flex items-center gap-1">
                  <UBadge v-for="c in counts(p)" :key="c.s" :color="COLOR[c.s]" variant="subtle" size="sm" :label="`${c.n} ${t(`policies.severity.${c.s}`)}`" />
                  <CopyLlm size="xs" :text="() => policyPrompt(p)" />
                </span>
              </div>
              <ul v-if="p.findings.length" class="mt-2 space-y-1 text-sm">
                <li v-for="(f, i) in p.findings" :key="i" class="flex items-baseline gap-2">
                  <UBadge :color="COLOR[f.severity]" variant="subtle" size="sm" :label="t(`policies.severity.${f.severity}`)" class="shrink-0" />
                  <span>
                    <span class="mono text-muted">{{ f.directive }}<template v-if="f.source"> {{ f.source }}</template></span>
                    — {{ t(`policies.rule.${f.rule}`) }}
                  </span>
                </li>
              </ul>
              <p v-else class="mt-2 text-sm text-success">{{ t('policies.noFindings') }}</p>
              <details class="mt-2">
                <summary class="cursor-pointer text-xs text-muted">{{ t('policies.showPolicy') }}</summary>
                <pre class="mono mt-1 whitespace-pre-wrap break-all rounded bg-elevated p-2 text-xs">{{ p.policy }}</pre>
              </details>
            </li>
          </ol>
        </Panel>

        <Panel :title="t('policies.compare')" :hint="t('policies.compareHint')" :error="diffError">
          <p v-if="items.length < 2" class="text-sm text-muted">{{ t('policies.needTwo') }}</p>
          <template v-else>
            <div class="mb-3 flex flex-wrap gap-2">
              <USelect v-model="from" :items="options" size="sm" class="w-64" :aria-label="t('policies.from')" />
              <UIcon name="i-lucide-arrow-right" class="size-4 self-center text-dimmed" />
              <USelect v-model="to" :items="options" size="sm" class="w-64" :aria-label="t('policies.to')" />
            </div>
            <p v-if="diff && !diff.length" class="text-sm text-muted">{{ t('policies.noChanges') }}</p>
            <ul v-else class="mono space-y-1 text-sm">
              <li v-for="c in diff" :key="c.directive">
                <span class="font-medium">{{ c.directive }}</span>
                <span class="text-xs text-dimmed"> ({{ t(`policies.${c.status}`) }})</span>
                <span v-for="s in c.added" :key="`+${s}`" class="ml-2 text-success">+{{ s }}</span>
                <span v-for="s in c.removed" :key="`-${s}`" class="ml-2 text-error line-through">−{{ s }}</span>
              </li>
            </ul>
          </template>
        </Panel>

        <Panel :title="t('policies.coverage')" :hint="t('policies.coverageHint')" :error="coverageError" :loading="coverageLoading">
          <p v-if="coverage && !coverage.items.length" class="text-sm text-muted">{{ t('policies.coverageEmpty') }}</p>
          <UTable v-else :data="coverage?.items ?? []" :columns="columns" :loading="coverageLoading && !coverage" :ui="{ td: 'py-2' }" />
        </Panel>
      </div>
    </template>
  </UDashboardPanel>
</template>
