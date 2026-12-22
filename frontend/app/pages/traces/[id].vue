<script setup lang="ts">
import type { TraceResponse, TraceSpan } from '~/utils/types'

// One trace as a waterfall (#21): spans as a tree in start order, bars on a shared time axis.
const route = useRoute()
const id = computed(() => String(route.params.id))
useHead({ title: () => `${t('trace.title')} ${id.value.slice(0, 8)} · CSPScout` })
const { state, setRange } = useScope()
const link = useScopedLink()

const { data, error, loading } = usePanel(
  () => api<TraceResponse>(`/api/traces/${id.value}`, { query: { project: state.value.project } }),
  [id],
)

const ms = (iso: string) => Date.parse(iso)
/** Depth-first in start order; spans whose parent is not in the trace (yet) are roots. */
const rows = computed(() => {
  const spans = data.value?.spans ?? []
  const ids = new Set(spans.map((s) => s.span_id))
  const children = new Map<string | null, TraceSpan[]>()
  for (const s of spans) {
    const p = s.parent_span_id && ids.has(s.parent_span_id) ? s.parent_span_id : null
    children.set(p, [...(children.get(p) ?? []), s])
  }
  const out: { span: TraceSpan; depth: number }[] = []
  const seen = new Set<string>()
  const walk = (parent: string | null, depth: number) => {
    for (const s of (children.get(parent) ?? []).sort((a, b) => ms(a.start_at) - ms(b.start_at))) {
      if (seen.has(s.span_id)) continue // a span sent twice, or a parent loop
      seen.add(s.span_id)
      out.push({ span: s, depth })
      walk(s.span_id, depth + 1)
    }
  }
  walk(null, 0)
  return out
})
const start = computed(() => Math.min(...(data.value?.spans ?? []).map((s) => ms(s.start_at))))
const end = computed(() => Math.max(...(data.value?.spans ?? []).map((s) => ms(s.start_at) + s.duration_ms)))
const total = computed(() => Math.max(end.value - start.value, 1))
const bar = (s: TraceSpan) => ({
  left: `${((ms(s.start_at) - start.value) / total.value) * 100}%`,
  width: `max(2px, ${(s.duration_ms / total.value) * 100}%)`,
})
const root = computed(() => rows.value[0]?.span)
const failed = (s: TraceSpan) => s.status !== 'ok'

const open = ref(new Set<string>())
function toggle(spanId: string) {
  const s = new Set(open.value)
  if (!s.delete(spanId)) s.add(spanId)
  open.value = s
}

async function openLogs() {
  setRange(new Date(start.value - 3_600_000), new Date(end.value + 3_600_000))
  const to = link('/logs')
  await navigateTo({ ...to, query: { ...to.query, trace: id.value } })
}
</script>

<template>
  <UDashboardPanel id="trace">
    <template #header>
      <UDashboardNavbar :title="t('trace.title')">
        <template #leading><UDashboardSidebarCollapse /></template>
      </UDashboardNavbar>
    </template>

    <template #body>
      <UAlert v-if="error" color="error" variant="subtle" :title="error" />
      <USkeleton v-else-if="loading && !data" class="h-40 w-full" />
      <div v-else-if="data && !data.spans.length" class="rounded-lg border border-default px-4 py-10 text-center">
        <p class="text-sm font-medium">{{ t('trace.empty') }}</p>
        <p class="mono mt-1 text-xs text-muted">{{ id }}</p>
      </div>
      <div v-else-if="data" class="space-y-4">
        <section class="rounded-lg border border-default p-4">
          <p class="mono truncate text-lg font-semibold text-highlighted">{{ root?.name || root?.op }}</p>
          <dl class="mt-2 flex flex-wrap gap-x-6 gap-y-1 text-sm">
            <div><dt class="inline text-muted">{{ t('trace.duration') }}: </dt><dd class="tabular inline">{{ duration(end - start) }}</dd></div>
            <div><dt class="inline text-muted">{{ t('trace.spans') }}: </dt><dd class="tabular inline">{{ num(data.spans.length) }}</dd></div>
            <div><dt class="inline text-muted">{{ t('trace.started') }}: </dt><dd class="inline">{{ dateTime(root?.start_at) }}</dd></div>
            <div v-if="root?.release"><dt class="inline text-muted">{{ t('releases.release') }}: </dt><dd class="mono inline">{{ root.release }}</dd></div>
            <div v-if="root?.environment"><dt class="inline text-muted">{{ t('releases.environment') }}: </dt><dd class="inline">{{ root.environment }}</dd></div>
            <div><dt class="inline text-muted">{{ t('logs.trace') }}: </dt><dd class="mono inline">{{ id }}</dd></div>
          </dl>
          <div class="mt-3 flex flex-wrap gap-2">
            <CopyLlm size="xs" :text="() => tracePrompt(id, data!)" />
            <UButton v-if="data.logs" :label="t('trace.logs', { n: num(data.logs) })" icon="i-lucide-logs" size="xs" color="neutral" variant="subtle" @click="openLogs" />
          </div>
          <UAlert v-if="data.truncated" class="mt-3" color="warning" variant="subtle" icon="i-lucide-triangle-alert" :title="t('trace.truncated', { n: num(data.spans.length) })" />
        </section>

        <Panel v-if="data.errors.length" :title="t('trace.errors')">
          <ul class="divide-y divide-default text-sm">
            <li v-for="e in data.errors" :key="e.event_id" class="flex items-baseline gap-3 py-1.5">
              <UBadge :label="LEVEL[e.level]?.label ?? e.level" :color="LEVEL[e.level]?.color ?? 'neutral'" variant="subtle" size="sm" class="shrink-0" />
              <ULink :to="link(`/issues/${e.issue_id}`)" class="min-w-0 flex-1 truncate font-medium text-highlighted hover:underline">{{ e.title }}</ULink>
              <span class="shrink-0 text-xs text-muted" :title="dateTime(e.occurred_at)">{{ ago(e.occurred_at) }}</span>
            </li>
          </ul>
        </Panel>

        <section class="overflow-hidden rounded-lg border border-default" :aria-label="t('trace.waterfall')">
          <div class="grid grid-cols-[minmax(14rem,2fr)_3fr_4.5rem] border-b border-default bg-elevated/40 px-3 py-1.5 text-xs text-muted">
            <span>{{ t('trace.span') }}</span>
            <span class="flex justify-between tabular"><span>0</span><span>{{ duration(total / 2) }}</span><span>{{ duration(total) }}</span></span>
            <span />
          </div>
          <ol class="divide-y divide-default text-sm">
            <li v-for="{ span: s, depth } in rows" :key="s.span_id">
              <button
                type="button" class="grid w-full grid-cols-[minmax(14rem,2fr)_3fr_4.5rem] items-center gap-2 px-3 py-1 text-left hover:bg-elevated/50"
                :aria-expanded="open.has(s.span_id)" @click="toggle(s.span_id)"
              >
                <span class="flex min-w-0 items-center gap-2" :style="{ paddingLeft: `${depth * 0.875}rem` }">
                  <span class="mono shrink-0 text-xs text-muted">{{ s.op || '–' }}</span>
                  <span class="mono min-w-0 truncate" :class="failed(s) ? 'text-error' : ''" :title="s.name">{{ s.name }}</span>
                </span>
                <span class="relative h-4">
                  <span class="absolute inset-y-0.5 rounded-sm" :class="failed(s) ? 'bg-error' : s.is_segment ? 'bg-primary' : 'bg-primary/60'" :style="bar(s)" />
                </span>
                <span class="tabular text-right text-xs text-muted">{{ duration(s.duration_ms) }}</span>
              </button>
              <div v-if="open.has(s.span_id)" class="bg-elevated/40 px-4 py-3 text-sm">
                <dl class="grid gap-x-6 gap-y-1 sm:grid-cols-[12rem_1fr]">
                  <dt class="text-muted">{{ t('trace.status') }}</dt><dd :class="failed(s) ? 'text-error' : ''">{{ s.status }}</dd>
                  <dt class="text-muted">{{ t('trace.description') }}</dt><dd class="mono break-all">{{ s.description }}</dd>
                  <dt class="text-muted">{{ t('trace.spanId') }}</dt><dd class="mono">{{ s.span_id }}</dd>
                  <dt class="text-muted">{{ t('trace.offset') }}</dt><dd class="tabular">{{ duration(ms(s.start_at) - start) }}</dd>
                  <template v-for="(x, v) in s.measurements ?? {}" :key="v">
                    <dt class="text-muted">{{ VITALS[v]?.label ?? v }}</dt><dd class="tabular" :class="vitalTone(v, x)">{{ vitalText(v, x) }}</dd>
                  </template>
                  <template v-for="(x, k) in s.attributes" :key="k">
                    <dt class="mono truncate text-muted" :title="String(k)">{{ k }}</dt><dd class="mono break-all">{{ x }}</dd>
                  </template>
                </dl>
              </div>
            </li>
          </ol>
        </section>
      </div>
    </template>
  </UDashboardPanel>
</template>
