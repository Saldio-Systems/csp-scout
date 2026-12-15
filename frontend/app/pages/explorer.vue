<script setup lang="ts">
import type { DropdownMenuItem, TableColumn } from '@nuxt/ui'
import type { Cond, ReportRow } from '~/utils/types'

useHead({ title: `${t('nav.explorer')} · CSPScout` })
const UBadge = resolveComponent('UBadge')
const { state, body, tick, live } = useScope()
const fields = useFieldList()
const toast = useToast()
onMounted(() => loadFields().catch(() => {}))

// shortcut: keeps at most MAX rows in the DOM instead of virtual scrolling; enough for triage, export for more.
const MAX = 2000
const rows = ref<ReportRow[]>([])
const next = ref<unknown>(null)
const loading = ref(false)
const error = ref<string>()
const paused = ref(false)
const fresh = ref(new Set<number>())
const openId = ref<number | null>(null)
const saveOpen = ref(false)
const can = useCan()

/** The current filter, as the explorer applies it, becomes a threshold rule on the alerts page. */
function createAlert() {
  const s = state.value
  const noise: Cond[] = s.noise ? [] : [{ field: 'is_noise', op: 'eq', value: false }]
  useAlertDraft().value = [...s.conds, ...noise]
  navigateTo(useScopedLink()('/settings/alerts'))
}
let seq = 0

async function load(reset: boolean) {
  if (!state.value.project) return
  const mine = ++seq
  loading.value = true
  try {
    const r = await api<{ items: ReportRow[]; next: unknown }>('/api/reports', {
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

/** Live: newest page in, new rows on top and briefly highlighted; loaded older rows stay. */
async function mergeNewest() {
  if (paused.value || loading.value || !rows.value.length) return load(true)
  const r = await api<{ items: ReportRow[] }>('/api/reports', { body: { ...body.value, limit: 100 } }).catch(() => null)
  if (!r) return
  const known = new Set(rows.value.map((x) => x.id))
  const added = r.items.filter((x) => !known.has(x.id))
  if (!added.length) return
  fresh.value = new Set(added.map((x) => x.id))
  rows.value = [...added, ...rows.value].slice(0, MAX)
  setTimeout(() => (fresh.value = new Set()), 2500)
}

watch(() => JSON.stringify(state.value), () => load(true), { immediate: true })
watch(tick, () => !paused.value && mergeNewest())

const sentinel = ref<HTMLElement>()
let observer: IntersectionObserver | undefined
onMounted(() => {
  observer = new IntersectionObserver(([e]) => e?.isIntersecting && next.value && !loading.value && load(false))
  if (sentinel.value) observer.observe(sentinel.value)
})
onBeforeUnmount(() => observer?.disconnect())

const columnVisibility = ref<Record<string, boolean>>({ os: false, env: false, document_path: true, source_file: true })
const columns: TableColumn<ReportRow>[] = [
  {
    accessorKey: 'received_at', header: t('explorer.time'),
    cell: ({ row }) => h('span', { class: 'tabular whitespace-nowrap text-muted', title: dateTime(row.original.received_at) },
      new Date(row.original.received_at).toLocaleTimeString(intl)),
  },
  {
    accessorKey: 'disposition', header: t('field.disposition'),
    cell: ({ row }) => h(UBadge, {
      label: row.original.disposition === 'enforce' ? t('explorer.enforced') : t('explorer.reported'), size: 'sm', variant: 'subtle',
      color: row.original.disposition === 'enforce' ? 'error' : 'warning',
    }),
  },
  {
    accessorKey: 'report_type', header: t('field.report_type'),
    cell: ({ row }) => h(UBadge, { label: t(`reportType.${row.original.report_type}`), size: 'sm', color: 'neutral', variant: 'outline' }),
  },
  { accessorKey: 'directive', header: t('field.directive'), cell: ({ row }) => h('span', { class: 'mono' }, row.original.directive) },
  {
    accessorKey: 'blocked_host', header: t('report.blocked'),
    cell: ({ row }) => h('div', { class: 'flex items-center gap-1.5 max-w-80' }, [
      h('span', { class: 'mono truncate', title: row.original.blocked_uri }, row.original.blocked_host || KIND_LABEL[row.original.blocked_kind] || row.original.blocked_kind),
      row.original.is_noise ? h(UBadge, { label: t('field.is_noise'), size: 'sm', color: 'neutral', variant: 'subtle' }) : null,
    ]),
  },
  { accessorKey: 'document_host', header: t('report.page'), cell: ({ row }) => h('span', { class: 'mono' }, row.original.document_host) },
  { accessorKey: 'document_path', header: t('explorer.path'), cell: ({ row }) => h('span', { class: 'mono block max-w-64 truncate', title: row.original.document_path }, row.original.document_path) },
  { accessorKey: 'source_file', header: t('report.source'), cell: ({ row }) => h('span', { class: 'mono block max-w-64 truncate', title: row.original.source_file }, row.original.source_file) },
  { accessorKey: 'browser', header: t('field.browser'), cell: ({ row }) => row.original.browser_version || row.original.browser },
  { accessorKey: 'os', header: t('explorer.os') },
  { accessorKey: 'env', header: t('field.env'), cell: ({ row }) => [row.original.env, row.original.release].filter(Boolean).join(' · ') },
]
const columnItems = computed<DropdownMenuItem[]>(() =>
  columns.filter((c) => !['received_at', 'directive'].includes((c as any).accessorKey)).map((c) => {
    const id = (c as any).accessorKey as string
    return {
      label: c.header as string, type: 'checkbox' as const, checked: columnVisibility.value[id] !== false,
      onUpdateChecked: (v: boolean) => (columnVisibility.value = { ...columnVisibility.value, [id]: v }),
      onSelect: (e: Event) => e.preventDefault(),
    }
  }),
)

const groupField = ref('blocked_host')
const groupItems = computed(() => fields.value.filter((f) => f.pick && f.kind !== 'bool').map((f) => ({ label: fieldLabel(f.name), value: f.name })))
const isMono = (f: string) => ['blocked_host', 'document_host', 'document_path', 'source_file', 'directive'].includes(f)

const exporting = ref(false)
async function exportAs(format: 'csv' | 'json') {
  exporting.value = true
  try {
    const blob = await $fetch<Blob>('/api/reports/export', { method: 'POST', body: { ...body.value, format }, responseType: 'blob' })
    const a = document.createElement('a')
    a.href = URL.createObjectURL(blob)
    a.download = `cspscout-reports-${new Date().toISOString().slice(0, 16).replace(':', '')}.${format}`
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
  <UDashboardPanel id="explorer">
    <template #header>
      <UDashboardNavbar :title="t('nav.explorer')">
        <template #leading><UDashboardSidebarCollapse /></template>
        <template #right><ScopeBar /></template>
      </UDashboardNavbar>
      <UDashboardToolbar><FilterBar /></UDashboardToolbar>
    </template>

    <template #body>
      <div class="space-y-4">
        <TimeseriesPanel :title="t('explorer.trend')" :group-by="null" height="140px" compact />

        <div class="grid gap-4 xl:grid-cols-4">
          <section class="min-w-0 rounded-lg border border-default xl:col-span-3" :aria-label="t('dashboard.reports')">
            <div class="flex flex-wrap items-center gap-2 border-b border-default px-4 py-2.5">
              <h2 class="text-sm font-semibold">{{ t('dashboard.reports') }}</h2>
              <span class="text-xs text-muted tabular">{{ t('explorer.loaded', { n: `${num(rows.length)}${next ? '+' : ''}` }) }}</span>
              <div class="ml-auto flex flex-wrap items-center gap-1.5">
                <UButton
                  v-if="live && state.range !== 'custom'" :icon="paused ? 'i-lucide-play' : 'i-lucide-pause'" :label="paused ? t('explorer.resume') : t('explorer.pause')"
                  color="neutral" variant="ghost" size="sm" @click="paused = !paused; !paused && mergeNewest()"
                />
                <UDropdownMenu :items="columnItems">
                  <UButton icon="i-lucide-columns-3" :label="t('explorer.columns')" color="neutral" variant="ghost" size="sm" />
                </UDropdownMenu>
                <UDropdownMenu :items="[{ label: 'CSV', icon: 'i-lucide-file-spreadsheet', onSelect: () => exportAs('csv') }, { label: 'JSON', icon: 'i-lucide-file-json', onSelect: () => exportAs('json') }]">
                  <UButton icon="i-lucide-download" :label="t('explorer.export')" color="neutral" variant="ghost" size="sm" :loading="exporting" />
                </UDropdownMenu>
                <UButton icon="i-lucide-bookmark-plus" :label="t('saveView.title')" color="neutral" variant="outline" size="sm" @click="saveOpen = true" />
                <UTooltip v-if="can('analyst')" :text="t('alerts.createHint')">
                  <UButton icon="i-lucide-bell-plus" :label="t('alerts.create')" color="neutral" variant="outline" size="sm" @click="createAlert" />
                </UTooltip>
              </div>
            </div>
            <UAlert v-if="error" color="error" variant="subtle" :title="error" class="m-4" />
            <UTable
              v-else v-model:column-visibility="columnVisibility" :data="rows" :columns="columns" :loading="loading && !rows.length"
              sticky class="max-h-[calc(100vh-24rem)] min-h-64" :empty="t('explorer.empty')"
              :ui="{ td: 'py-2 text-sm', tr: 'cursor-pointer' }"
              :meta="{ class: { tr: (row: any) => fresh.has(row.original.id) ? 'bg-primary/10 transition-colors' : '' } }"
              @select="(_e: Event, row: any) => (openId = row.original.id)"
            />
            <div ref="sentinel" class="flex justify-center py-3">
              <UButton v-if="next" :label="t('explorer.loadMore')" color="neutral" variant="ghost" size="sm" :loading="loading" @click="load(false)" />
              <span v-else-if="rows.length >= MAX" class="text-xs text-muted">{{ t('explorer.limited', { n: num(MAX) }) }}</span>
            </div>
          </section>

          <div class="space-y-2">
            <USelect v-model="groupField" :items="groupItems" class="w-full" :aria-label="t('explorer.groupBy')" icon="i-lucide-group" />
            <TopList :key="groupField" :title="t('explorer.by', { field: fieldLabel(groupField) })" :field="groupField" :limit="15" :mono="isMono(groupField)" />
          </div>
        </div>
      </div>
      <ReportDrawer :id="openId" @close="openId = null" />
      <SaveViewModal v-model:open="saveOpen" page="/explorer" />
    </template>
  </UDashboardPanel>
</template>
