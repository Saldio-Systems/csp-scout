<script setup lang="ts">
import type { TableColumn } from '@nuxt/ui'
import type { SpanGroup, SpanSample } from '~/utils/types'

// Span explorer (#21): duration per op, then per description within an op; the slowest spans of
// a description open their trace.
useHead({ title: `${t('nav.spans')} · CSPScout` })
const { state, window } = useScope()
const link = useScopedLink()

const op = ref('')
const searchInput = ref('')
const search = ref('')
let debounce: ReturnType<typeof setTimeout>
watch(searchInput, (v) => {
  clearTimeout(debounce)
  debounce = setTimeout(() => (search.value = v.trim()), 300)
})
const picked = ref<SpanGroup | null>(null)
watch([() => state.value.project, op, search], () => (picked.value = null))

const body = computed(() => ({
  project: state.value.project, ...window.value, op: op.value || undefined, search: search.value || undefined,
}))
const { data, error, loading } = usePanel(
  () => api<{ items: SpanGroup[] }>('/api/spans/summary', { body: { ...body.value, group_by: op.value ? 'description' : 'op' } }),
  [op, search],
)
const samples = usePanel(
  async () => picked.value
    ? api<{ items: SpanSample[] }>('/api/spans/samples', { body: { ...body.value, op: picked.value.op, description: picked.value.description } })
    : { items: [] },
  [picked],
)

function select(g: SpanGroup) {
  if (g.description == null) op.value = g.op
  else picked.value = g
}

const ms = (v: number) => h('span', { class: 'tabular' }, duration(v))
const columns = computed<TableColumn<SpanGroup>[]>(() => [
  op.value
    ? { id: 'description', header: t('spans.description'), cell: ({ row }) => h('span', { class: 'mono block max-w-[40rem] truncate', title: row.original.description }, row.original.description || '–') }
    : { accessorKey: 'op', header: t('spans.op'), cell: ({ row }) => h('span', { class: 'mono font-medium text-highlighted' }, row.original.op || '–') },
  { accessorKey: 'count', header: t('spans.count'), cell: ({ row }) => h('span', { class: 'tabular' }, short(row.original.count)) },
  { accessorKey: 'avg_ms', header: t('spans.avg'), cell: ({ row }) => ms(row.original.avg_ms) },
  { accessorKey: 'p75_ms', header: 'p75', cell: ({ row }) => ms(row.original.p75_ms) },
  { accessorKey: 'p95_ms', header: 'p95', cell: ({ row }) => ms(row.original.p95_ms) },
  { accessorKey: 'total_ms', header: t('spans.total'), cell: ({ row }) => h('span', { class: 'tabular text-muted' }, duration(row.original.total_ms)) },
])
</script>

<template>
  <UDashboardPanel id="spans">
    <template #header>
      <UDashboardNavbar :title="t('nav.spans')">
        <template #leading><UDashboardSidebarCollapse /></template>
        <template #right><ScopeBar /></template>
      </UDashboardNavbar>
      <UDashboardToolbar>
        <div class="flex flex-wrap items-center gap-2">
          <UButton v-if="op" :label="t('spans.allOps')" icon="i-lucide-arrow-left" size="sm" color="neutral" variant="ghost" @click="op = ''" />
          <UBadge v-if="op" :label="op" color="primary" variant="subtle" class="mono" />
          <UInput v-model="searchInput" icon="i-lucide-search" :placeholder="t('spans.search')" :aria-label="t('spans.search')" size="sm" class="w-full sm:w-72" spellcheck="false" />
        </div>
      </UDashboardToolbar>
    </template>

    <template #body>
      <UAlert v-if="error" color="error" variant="subtle" :title="error" />
      <div v-else class="space-y-4">
        <div v-if="data && !data.items.length && !loading" class="rounded-lg border border-default px-4 py-10 text-center">
          <p class="text-sm font-medium">{{ t('spans.empty') }}</p>
          <p class="mt-1 text-xs text-muted">{{ t('spans.emptyHint') }}</p>
        </div>
        <Panel v-else :title="op ? t('spans.byDescription') : t('spans.byOp')" :hint="t('spans.hint')" :loading="loading && !data">
          <UTable
            :data="data?.items ?? []" :columns="columns" :ui="{ tr: 'cursor-pointer', td: 'py-2' }"
            @select="(_e: Event, row: any) => select(row.original)"
          />
        </Panel>
        <Panel
          v-if="picked" :title="t('spans.slowest')" :loading="samples.loading.value" :error="samples.error.value"
          :empty="!samples.data.value?.items.length"
        >
          <p class="mono mb-2 truncate text-xs text-muted" :title="picked.description ?? ''">{{ picked.description }}</p>
          <ul class="divide-y divide-default text-sm">
            <li v-for="s in samples.data.value?.items ?? []" :key="s.span_id" class="flex items-baseline gap-3 py-1.5">
              <span class="tabular w-20 shrink-0 text-right" :class="s.status === 'ok' ? '' : 'text-error'">{{ duration(s.duration_ms) }}</span>
              <ULink :to="link(`/traces/${s.trace_id}`)" class="mono min-w-0 flex-1 truncate hover:underline" :title="s.name">{{ s.name }}</ULink>
              <span v-if="s.release" class="mono hidden shrink-0 text-xs text-muted md:inline">{{ s.release }}</span>
              <span class="shrink-0 text-xs text-muted" :title="dateTime(s.start_at)">{{ ago(s.start_at) }}</span>
            </li>
          </ul>
        </Panel>
      </div>
    </template>
  </UDashboardPanel>
</template>
