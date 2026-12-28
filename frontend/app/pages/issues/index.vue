<script setup lang="ts">
import type { DropdownMenuItem, TableColumn } from '@nuxt/ui'
import type { Issue, IssueStatus, Level, ReportType, Risk } from '~/utils/types'

useHead({ title: `${t('nav.issues')} · CSPScout` })
const StatusBadge = resolveComponent('StatusBadge')
const RiskBadge = resolveComponent('RiskBadge')
const UCheckbox = resolveComponent('UCheckbox')
const UBadge = resolveComponent('UBadge')
const { state, tick } = useScope()
const can = useCan()
const toast = useToast()
const link = useScopedLink()
const route = useRoute()
const router = useRouter()

const TABS = [
  { value: 'open', label: t('issues.open'), statuses: OPEN_STATUSES },
  { value: 'new', label: t('status.new'), statuses: ['new'] },
  { value: 'investigating', label: t('status.investigating'), statuses: ['investigating'] },
  { value: 'regressed', label: t('status.regressed'), statuses: ['regressed'] },
  { value: 'escalating', label: t('status.escalating'), statuses: ['escalating'] },
  { value: 'resolved', label: t('status.resolved'), statuses: ['resolved'] },
  { value: 'archived', label: t('status.archived'), statuses: ['archived'] },
  { value: 'all', label: t('issues.all'), statuses: [] },
] as const
const tab = computed({
  get: () => (TABS.some((t) => t.value === route.query.tab) ? (route.query.tab as string) : 'open'),
  set: (v) => router.replace({ query: { ...route.query, tab: v === 'open' ? undefined : v } }),
})
const sort = ref<'last_seen' | 'first_seen' | 'count' | 'risk'>('last_seen')
const q = ref('')
const hideNoise = ref(true)
const reportType = computed({
  get: (): ReportType | 'all' => REPORT_TYPES.find((v) => v === route.query.type) ?? 'all',
  set: (v) => router.replace({ query: { ...route.query, type: v === 'all' ? undefined : v } }),
})
const level = ref<Level | 'all'>('all')
const risk = ref<Risk | 'all'>('all')
const onlyMine = ref(false)
const typeItems = [{ label: t('issues.allTypes'), value: 'all' }, ...REPORT_TYPES.map((value) => ({ label: t(`reportType.${value}`), value }))]
const levelItems = [{ label: t('issues.allLevels'), value: 'all' }, ...Object.entries(LEVEL).map(([value, l]) => ({ label: l.label, value }))]
const riskItems = [{ label: t('issues.allRisks'), value: 'all' }, ...Object.entries(RISK).map(([value, r]) => ({ label: r.label, value }))]
const PAGE = 50
const page = ref(0)

const items = ref<Issue[]>([])
const byStatus = ref<Record<string, number>>({})
const loading = ref(false)
const error = ref<string>()
const selected = ref(new Set<number>())
let seq = 0

async function load() {
  if (!state.value.project) return
  const mine = ++seq
  loading.value = true
  try {
    const r = await api<{ items: Issue[]; by_status: Record<string, number> }>('/api/issues', {
      body: {
        project: state.value.project, status: TABS.find((t) => t.value === tab.value)!.statuses, sort: sort.value,
        q: q.value || undefined, hide_noise: hideNoise.value, limit: PAGE, offset: page.value * PAGE,
        report_type: reportType.value === 'all' ? undefined : reportType.value,
        level: level.value === 'all' ? [] : [level.value], risk: risk.value === 'all' ? [] : [risk.value], assigned_to_me: onlyMine.value,
      },
    })
    if (mine !== seq) return
    items.value = r.items
    byStatus.value = r.by_status
    error.value = undefined
  } catch (e) {
    if (mine === seq) error.value = errorMessage(e)
  } finally {
    if (mine === seq) loading.value = false
  }
}
let debounce: ReturnType<typeof setTimeout>
watch(q, () => {
  clearTimeout(debounce)
  debounce = setTimeout(() => { page.value = 0; load() }, 250)
})
watch([tab, sort, hideNoise, reportType, level, risk, onlyMine, () => state.value.project], () => { page.value = 0; selected.value = new Set(); load() })
watch([page, tick], load, { immediate: true })
onLive('issue.new', load)
onLive('issue.regressed', load)

const count = (t: (typeof TABS)[number]) =>
  t.statuses.length ? t.statuses.reduce((a, s) => a + (byStatus.value[s] ?? 0), 0) : Object.values(byStatus.value).reduce((a, b) => a + b, 0)
const tabItems = computed(() => TABS.map((t) => ({ label: t.label, value: t.value, badge: { label: short(count(t)), color: 'neutral' as const, variant: 'subtle' as const } })))

function toggle(id: number) {
  const s = new Set(selected.value)
  s.has(id) ? s.delete(id) : s.add(id)
  selected.value = s
}
const allSelected = computed(() => items.value.length > 0 && items.value.every((i) => selected.value.has(i.id)))

async function bulk(status: IssueStatus) {
  const ids = [...selected.value]
  try {
    const r = await api<{ updated: number }>('/api/issues/bulk', { body: { ids, status } })
    toast.add({ title: t('issues.bulkDone', { n: r.updated, status: STATUS[status]!.label }), color: 'success', icon: 'i-lucide-check' })
    selected.value = new Set()
    load()
  } catch (e) {
    toast.add({ title: t('common.changeFailed'), description: errorMessage(e), color: 'error' })
  }
}
const bulkItems: DropdownMenuItem[] = (['investigating', 'resolved', 'archived', 'new'] as IssueStatus[]).map((s) => ({
  label: t('issues.markAs', { status: STATUS[s]!.label }), onSelect: () => bulk(s),
}))

const columns = computed<TableColumn<Issue>[]>(() => [
  ...(can('analyst') ? [{
    id: 'select',
    header: () => h(UCheckbox, {
      modelValue: allSelected.value, 'aria-label': t('issues.selectAll'),
      'onUpdate:modelValue': (v: boolean) => (selected.value = new Set(v ? items.value.map((i) => i.id) : [])),
    }),
    cell: ({ row }: any) => h(UCheckbox, {
      modelValue: selected.value.has(row.original.id), 'aria-label': t('issues.select'),
      onClick: (e: Event) => e.stopPropagation(), 'onUpdate:modelValue': () => toggle(row.original.id),
    }),
  } as TableColumn<Issue>] : []),
  { accessorKey: 'status', header: t('issues.status'), cell: ({ row }) => h('div', { class: 'flex flex-wrap gap-1' }, [
    h(StatusBadge, { status: row.original.status }),
    isEscalated(row.original) && row.original.status !== 'escalating' ? h(StatusBadge, { status: 'escalating' }) : null,
  ]) },
  {
    id: 'title', header: t('issues.violation'),
    cell: ({ row }) => h('div', { class: 'min-w-0 max-w-[28rem]' }, [
      h('div', { class: 'flex items-center gap-2' }, [
        h(UBadge, { label: t(`reportType.${row.original.report_type}`), color: row.original.report_type === 'error' ? LEVEL[row.original.level]?.color ?? 'neutral' : 'neutral', variant: 'outline', size: 'sm' }),
        h('span', { class: 'mono truncate font-medium text-highlighted' }, row.original.title),
      ]),
      h('div', { class: 'truncate text-xs text-muted' }, !isSentry(row.original.report_type)
        ? `${row.original.document_host}${row.original.source_file ? ` · ${row.original.source_file}` : ''}`
        : row.original.culprit),
    ]),
  },
  { accessorKey: 'risk_level', header: t('issues.risk'), cell: ({ row }) => h(RiskBadge, { level: row.original.risk_level, reasons: row.original.risk_reasons }) },
  { accessorKey: 'report_count', header: t('issues.count'), cell: ({ row }) => h('span', { class: 'tabular' }, short(row.original.report_count)) },
  { accessorKey: 'reporters', header: t('issues.visitors'), cell: ({ row }) => h('span', { class: 'tabular text-muted' }, short(row.original.reporters)) },
  { accessorKey: 'first_seen', header: t('issues.first'), cell: ({ row }) => h('span', { class: 'whitespace-nowrap text-muted', title: dateTime(row.original.first_seen) }, ago(row.original.first_seen)) },
  { accessorKey: 'last_seen', header: t('issues.last'), cell: ({ row }) => h('span', { class: 'whitespace-nowrap', title: dateTime(row.original.last_seen) }, ago(row.original.last_seen)) },
])
</script>

<template>
  <UDashboardPanel id="issues">
    <template #header>
      <UDashboardNavbar :title="t('nav.issues')">
        <template #leading><UDashboardSidebarCollapse /></template>
      </UDashboardNavbar>
      <UDashboardToolbar>
        <UTabs v-model="tab" :items="tabItems" :content="false" variant="link" size="sm" class="-mb-px" />
      </UDashboardToolbar>
    </template>

    <template #body>
      <div class="flex flex-wrap items-center gap-2">
        <UInput v-model="q" icon="i-lucide-search" :placeholder="t('issues.searchPlaceholder')" class="w-72" spellcheck="false" :aria-label="t('issues.search')" />
        <USelect v-model="sort" :items="[{ label: t('issues.lastSeen'), value: 'last_seen' }, { label: t('issues.firstSeen'), value: 'first_seen' }, { label: t('issues.mostReports'), value: 'count' }, { label: t('issues.highestRisk'), value: 'risk' }]" class="w-44" :aria-label="t('issues.sort')" />
        <USelect v-model="reportType" :items="typeItems" class="w-44" :aria-label="t('issues.type')" />
        <USelect v-model="level" :items="levelItems" class="w-36" :aria-label="t('issues.level')" />
        <USelect v-model="risk" :items="riskItems" class="w-36" :aria-label="t('issues.risk')" />
        <USwitch v-model="onlyMine" :label="t('issues.assignedToMe')" size="sm" />
        <USwitch v-model="hideNoise" :label="t('issues.hideExtensions')" :disabled="isSentry(reportType)" size="sm" />
        <div v-if="selected.size" class="ml-auto flex items-center gap-2">
          <span class="text-sm text-muted">{{ t('filter.selected', { n: selected.size }) }}</span>
          <UDropdownMenu :items="bulkItems">
            <UButton :label="t('issues.setStatus')" icon="i-lucide-list-checks" size="sm" trailing-icon="i-lucide-chevron-down" />
          </UDropdownMenu>
        </div>
      </div>

      <UAlert v-if="error" color="error" variant="subtle" :title="error" />
      <UTable
        v-else :data="items" :columns="columns" :loading="loading && !items.length" class="rounded-lg border border-default"
        :ui="{ tr: 'cursor-pointer', td: 'py-2.5' }" :empty="t('issues.empty')"
        @select="(_e: Event, row: any) => navigateTo(link(`/issues/${row.original.id}`))"
      />
      <div class="flex items-center justify-between">
        <span class="text-xs text-muted">{{ t('issues.page', { n: page + 1 }) }}</span>
        <div class="flex gap-1">
          <UButton icon="i-lucide-chevron-left" color="neutral" variant="ghost" size="sm" :disabled="page === 0" :aria-label="t('issues.prevPage')" @click="page--" />
          <UButton icon="i-lucide-chevron-right" color="neutral" variant="ghost" size="sm" :disabled="items.length < PAGE" :aria-label="t('issues.nextPage')" @click="page++" />
        </div>
      </div>
    </template>
  </UDashboardPanel>
</template>
