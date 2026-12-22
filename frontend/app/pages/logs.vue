<script setup lang="ts">
import type { EChartsOption } from 'echarts'
import type { Cond, LogHistogram, LogRow } from '~/utils/types'

useHead({ title: `${t('nav.logs')} · CSPScout` })
const route = useRoute()
const toast = useToast()
const { state, window, tick, live, setRange } = useScope()
const link = useScopedLink()

// The logs page keeps its own filter: CSP fields do not exist on logs. `?trace=` comes from an error.
const conds = ref<Cond[]>(typeof route.query.trace === 'string' ? [{ field: 'trace_id', op: 'eq', value: route.query.trace }] : [])
const search = ref('')
const searchInput = ref('')
let debounce: ReturnType<typeof setTimeout>
watch(searchInput, (v) => {
  clearTimeout(debounce)
  debounce = setTimeout(() => (search.value = v.trim()), 300)
})

const body = computed(() => ({
  project: state.value.project, ...window.value, filter: { and: conds.value }, search: search.value || undefined,
}))

// shortcut: keeps at most MAX rows in the DOM instead of virtual scrolling, as the explorer does; export for more.
const MAX = 2000
const rows = ref<LogRow[]>([])
const next = ref<unknown>(null)
const loading = ref(false)
const error = ref<string>()
const paused = ref(false)
const fresh = ref(new Set<number>())
const open = ref(new Set<number>())
let seq = 0

async function load(reset: boolean) {
  if (!state.value.project) return
  const mine = ++seq
  loading.value = true
  try {
    const r = await api<{ items: LogRow[]; next: unknown }>('/api/logs', {
      body: { ...body.value, limit: 100, cursor: reset ? undefined : next.value },
    })
    if (mine !== seq) return
    rows.value = reset ? r.items : [...rows.value, ...r.items].slice(0, MAX)
    next.value = rows.value.length >= MAX ? null : r.next
    error.value = undefined
  } catch (e) {
    if (mine === seq) error.value = errorMessage(e)
  } finally {
    if (mine === seq) loading.value = false
  }
}

/** Live tail: the newest page in, new rows on top and briefly highlighted; loaded older rows stay. */
async function mergeNewest() {
  if (loading.value || !rows.value.length) return load(true)
  const r = await api<{ items: LogRow[] }>('/api/logs', { body: { ...body.value, limit: 100 } }).catch(() => null)
  if (!r) return
  const known = new Set(rows.value.map((x) => x.id))
  const added = r.items.filter((x) => !known.has(x.id))
  if (!added.length) return
  fresh.value = new Set(added.map((x) => x.id))
  rows.value = [...added, ...rows.value].slice(0, MAX)
  setTimeout(() => (fresh.value = new Set()), 2500)
}

watch(() => JSON.stringify([state.value.project, state.value.range, state.value.from, state.value.to, conds.value, search.value]), () => load(true), { immediate: true })
watch(tick, () => !paused.value && mergeNewest())

// New logs move the relative window (at most every 2 s); the list and the chart follow the tick.
const canTail = computed(() => live.value && state.value.range !== 'custom' && !paused.value)
let last = 0
let pending: ReturnType<typeof setTimeout> | undefined
onLive('logs', () => {
  if (!canTail.value || pending) return
  pending = setTimeout(() => {
    pending = undefined
    last = Date.now()
    tick.value++
  }, Math.max(0, 2000 - (Date.now() - last)))
})
onBeforeUnmount(() => clearTimeout(pending))

const { data: hist, error: histError, loading: histLoading } = usePanel(
  () => api<LogHistogram>('/api/logs/histogram', { body: body.value }),
  [() => JSON.stringify([conds.value, search.value])],
)
const chart = computed<EChartsOption>(() => {
  const d = hist.value
  if (!d) return {}
  const times = d.buckets.map((b) => new Date(b).getTime())
  return {
    tooltip: { trigger: 'axis' },
    grid: { left: 8, right: 12, top: 8, bottom: 4, containLabel: true },
    brush: { toolbox: [], xAxisIndex: 0, brushStyle: { color: 'rgba(99,102,241,0.15)', borderColor: '#6366f1' }, throttleType: 'debounce' },
    xAxis: { type: 'time', splitLine: { show: false } },
    yAxis: { type: 'value', minInterval: 1, axisLabel: { formatter: (v: number) => short(v) } },
    series: d.series.map((s) => ({
      name: LOG_LEVEL[s.name]?.label ?? s.name, id: s.name, type: 'bar' as const, stack: 'total', barMaxWidth: 18,
      color: LOG_LEVEL[s.name]?.chart, data: s.data.map((v, i) => [times[i], v]),
    })),
  }
})
function onBar(p: any) {
  if (p.seriesId) addCond({ field: 'level', op: 'in', value: [p.seriesId] })
}

function addCond(c: Cond) {
  conds.value = [...conds.value.filter((x) => x.field !== c.field), c]
}
function toggle(id: number) {
  const s = new Set(open.value)
  if (!s.delete(id)) s.add(id)
  open.value = s
}
const time = (iso: string) => new Date(iso).toLocaleTimeString(intl, { hour: '2-digit', minute: '2-digit', second: '2-digit', fractionalSecondDigits: 3 })

const exporting = ref(false)
async function exportAs(format: 'csv' | 'jsonl') {
  exporting.value = true
  try {
    const blob = await $fetch<Blob>('/api/logs/export', { method: 'POST', body: { ...body.value, format }, responseType: 'blob' })
    const a = document.createElement('a')
    a.href = URL.createObjectURL(blob)
    a.download = `cspscout-logs-${new Date().toISOString().slice(0, 16).replace(':', '')}.${format}`
    a.click()
    setTimeout(() => URL.revokeObjectURL(a.href), 1000)
  } catch (e) {
    toast.add({ title: t('explorer.exportFailed'), description: errorMessage(e), color: 'error' })
  } finally {
    exporting.value = false
  }
}
</script>

<template>
  <UDashboardPanel id="logs">
    <template #header>
      <UDashboardNavbar :title="t('nav.logs')">
        <template #leading><UDashboardSidebarCollapse /></template>
        <template #right><ScopeBar /></template>
      </UDashboardNavbar>
      <UDashboardToolbar>
        <div class="flex w-full flex-wrap items-center gap-2 py-1">
          <UInput v-model="searchInput" icon="i-lucide-search" :placeholder="t('logs.search')" :aria-label="t('logs.search')" size="sm" class="w-full sm:w-72" spellcheck="false" />
          <div class="min-w-0 flex-1"><FilterBar v-model:conds="conds" logs hide-noise-toggle /></div>
        </div>
      </UDashboardToolbar>
    </template>

    <template #body>
      <div class="space-y-4">
        <Panel :title="t('logs.histogram')" :loading="histLoading" :error="histError" :empty="!!hist && !hist.total.some((v) => v > 0)">
          <ChartBase :option="chart" height="140px" :label="t('logs.chartLabel')" @brush="([a, b]) => setRange(new Date(a), new Date(b))" @click="onBar" />
        </Panel>

        <section class="rounded-lg border border-default" :aria-label="t('nav.logs')">
          <div class="flex flex-wrap items-center gap-2 border-b border-default px-4 py-2.5">
            <h2 class="text-sm font-semibold">{{ t('nav.logs') }}</h2>
            <span class="text-xs text-muted tabular">{{ t('explorer.loaded', { n: `${num(rows.length)}${next ? '+' : ''}` }) }}</span>
            <div class="ml-auto flex items-center gap-1.5">
              <UButton
                v-if="live && state.range !== 'custom'" :icon="paused ? 'i-lucide-play' : 'i-lucide-pause'" :label="paused ? t('explorer.resume') : t('explorer.pause')"
                color="neutral" variant="ghost" size="sm" @click="paused = !paused; !paused && mergeNewest()"
              />
              <UDropdownMenu :items="[{ label: 'CSV', icon: 'i-lucide-file-spreadsheet', onSelect: () => exportAs('csv') }, { label: 'JSON Lines', icon: 'i-lucide-file-json', onSelect: () => exportAs('jsonl') }]">
                <UButton icon="i-lucide-download" :label="t('explorer.export')" color="neutral" variant="ghost" size="sm" :loading="exporting" />
              </UDropdownMenu>
            </div>
          </div>
          <UAlert v-if="error" color="error" variant="subtle" :title="error" class="m-4" />
          <div v-else-if="!rows.length && !loading" class="px-4 py-10 text-center">
            <p class="text-sm font-medium">{{ t('logs.empty') }}</p>
            <p class="mt-1 text-xs text-muted">{{ t('logs.emptyHint') }}</p>
          </div>
          <ul v-else class="max-h-[calc(100vh-22rem)] min-h-64 divide-y divide-default overflow-y-auto" :aria-busy="loading">
            <li v-for="l in rows" :key="l.id" :class="fresh.has(l.id) && 'bg-primary/10 transition-colors'">
              <button
                type="button" class="flex w-full items-baseline gap-3 px-4 py-1.5 text-left text-sm hover:bg-elevated"
                :aria-expanded="open.has(l.id)" @click="toggle(l.id)"
              >
                <span class="tabular shrink-0 text-xs text-muted" :title="dateTime(l.occurred_at)">{{ time(l.occurred_at) }}</span>
                <UBadge :label="LOG_LEVEL[l.level]?.label ?? l.level" :color="LOG_LEVEL[l.level]?.color ?? 'neutral'" variant="subtle" size="sm" class="w-14 shrink-0 justify-center" />
                <span class="mono min-w-0 flex-1 truncate">{{ l.body }}</span>
                <span v-if="l.environment || l.release" class="hidden shrink-0 text-xs text-muted md:inline">{{ [l.environment, l.release].filter(Boolean).join(' · ') }}</span>
              </button>
              <div v-if="open.has(l.id)" class="space-y-2 bg-elevated/40 px-4 py-3 text-sm">
                <div class="flex items-start gap-3">
                  <p class="mono min-w-0 flex-1 whitespace-pre-wrap break-all">{{ l.body }}</p>
                  <CopyLlm size="xs" class="shrink-0" :text="() => logPrompt(l)" />
                </div>
                <dl class="grid gap-x-6 gap-y-1 sm:grid-cols-[12rem_1fr]">
                  <template v-if="l.template"><dt class="text-muted">{{ t('logs.template') }}</dt><dd class="mono break-all">{{ l.template }}</dd></template>
                  <template v-if="l.trace_id">
                    <dt class="text-muted">{{ t('logs.trace') }}</dt>
                    <dd class="flex items-center gap-1">
                      <span class="mono">{{ l.trace_id }}</span>
                      <UButton icon="i-lucide-filter" size="xs" color="neutral" variant="ghost" :aria-label="t('logs.filterBy', { field: t('field.trace_id'), value: l.trace_id })" @click="addCond({ field: 'trace_id', op: 'eq', value: l.trace_id })" />
                      <UButton :label="t('trace.open')" icon="i-lucide-waypoints" size="xs" color="neutral" variant="ghost" :to="link(`/traces/${l.trace_id}`)" />
                    </dd>
                  </template>
                  <template v-for="(v, k) in l.attributes" :key="k">
                    <dt class="mono truncate text-muted" :title="String(k)">{{ k }}</dt>
                    <dd class="flex min-w-0 items-center gap-1">
                      <span class="mono min-w-0 break-all">{{ v }}</span>
                      <UButton icon="i-lucide-filter" size="xs" color="neutral" variant="ghost" :aria-label="t('logs.filterBy', { field: k, value: v })" @click="addCond({ field: `attr.${k}`, op: 'eq', value: v })" />
                    </dd>
                  </template>
                </dl>
              </div>
            </li>
          </ul>
          <div class="flex justify-center py-3">
            <UButton v-if="next" :label="t('explorer.loadMore')" color="neutral" variant="ghost" size="sm" :loading="loading" @click="load(false)" />
            <span v-else-if="rows.length >= MAX" class="text-xs text-muted">{{ t('explorer.limited', { n: num(MAX) }) }}</span>
          </div>
        </section>
      </div>
    </template>
  </UDashboardPanel>
</template>
