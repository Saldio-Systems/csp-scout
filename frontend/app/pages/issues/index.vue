<script setup lang="ts">
import type { DropdownMenuItem, TableColumn } from '@nuxt/ui'
import type { Issue, IssueStatus } from '~/utils/types'

useHead({ title: 'Issues · CSPScout' })
const StatusBadge = resolveComponent('StatusBadge')
const UCheckbox = resolveComponent('UCheckbox')
const { state, tick } = useScope()
const can = useCan()
const toast = useToast()
const link = useScopedLink()
const route = useRoute()
const router = useRouter()

const TABS = [
  { value: 'open', label: 'Offen', statuses: ['new', 'investigating', 'regressed'] },
  { value: 'new', label: 'Neu', statuses: ['new'] },
  { value: 'investigating', label: 'In Prüfung', statuses: ['investigating'] },
  { value: 'regressed', label: 'Regression', statuses: ['regressed'] },
  { value: 'resolved', label: 'Gelöst', statuses: ['resolved'] },
  { value: 'ignored', label: 'Ignoriert', statuses: ['ignored'] },
  { value: 'all', label: 'Alle', statuses: [] },
] as const
const tab = computed({
  get: () => (TABS.some((t) => t.value === route.query.tab) ? (route.query.tab as string) : 'open'),
  set: (v) => router.replace({ query: { ...route.query, tab: v === 'open' ? undefined : v } }),
})
const sort = ref<'last_seen' | 'first_seen' | 'count'>('last_seen')
const q = ref('')
const hideNoise = ref(true)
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
watch([tab, sort, hideNoise, () => state.value.project], () => { page.value = 0; selected.value = new Set(); load() })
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
    toast.add({ title: `${r.updated} Issues: ${STATUS[status]!.label}`, color: 'success', icon: 'i-lucide-check' })
    selected.value = new Set()
    load()
  } catch (e) {
    toast.add({ title: 'Änderung fehlgeschlagen', description: errorMessage(e), color: 'error' })
  }
}
const bulkItems: DropdownMenuItem[] = (['investigating', 'resolved', 'ignored', 'new'] as IssueStatus[]).map((s) => ({
  label: `Als „${STATUS[s]!.label}“ markieren`, onSelect: () => bulk(s),
}))

const title = (i: Issue) => i.blocked_host || KIND_LABEL[i.blocked_kind] || i.blocked_kind
const columns = computed<TableColumn<Issue>[]>(() => [
  ...(can('analyst') ? [{
    id: 'select',
    header: () => h(UCheckbox, {
      modelValue: allSelected.value, 'aria-label': 'Alle auswählen',
      'onUpdate:modelValue': (v: boolean) => (selected.value = new Set(v ? items.value.map((i) => i.id) : [])),
    }),
    cell: ({ row }: any) => h(UCheckbox, {
      modelValue: selected.value.has(row.original.id), 'aria-label': 'Auswählen',
      onClick: (e: Event) => e.stopPropagation(), 'onUpdate:modelValue': () => toggle(row.original.id),
    }),
  } as TableColumn<Issue>] : []),
  { accessorKey: 'status', header: 'Status', cell: ({ row }) => h(StatusBadge, { status: row.original.status }) },
  {
    id: 'title', header: 'Verstoss',
    cell: ({ row }) => h('div', { class: 'min-w-0 max-w-[28rem]' }, [
      h('div', { class: 'mono truncate font-medium text-highlighted' }, title(row.original)),
      h('div', { class: 'truncate text-xs text-muted' }, `${row.original.directive} · ${row.original.document_host}${row.original.source_file ? ` · ${row.original.source_file}` : ''}`),
    ]),
  },
  { accessorKey: 'report_count', header: 'Reports', cell: ({ row }) => h('span', { class: 'tabular' }, short(row.original.report_count)) },
  { accessorKey: 'reporters', header: 'Besucher', cell: ({ row }) => h('span', { class: 'tabular text-muted' }, short(row.original.reporters)) },
  { accessorKey: 'first_seen', header: 'Zuerst', cell: ({ row }) => h('span', { class: 'whitespace-nowrap text-muted', title: dateTime(row.original.first_seen) }, ago(row.original.first_seen)) },
  { accessorKey: 'last_seen', header: 'Zuletzt', cell: ({ row }) => h('span', { class: 'whitespace-nowrap', title: dateTime(row.original.last_seen) }, ago(row.original.last_seen)) },
])
</script>

<template>
  <UDashboardPanel id="issues">
    <template #header>
      <UDashboardNavbar title="Issues">
        <template #leading><UDashboardSidebarCollapse /></template>
      </UDashboardNavbar>
      <UDashboardToolbar>
        <UTabs v-model="tab" :items="tabItems" :content="false" variant="link" size="sm" class="-mb-px" />
      </UDashboardToolbar>
    </template>

    <template #body>
      <div class="flex flex-wrap items-center gap-2">
        <UInput v-model="q" icon="i-lucide-search" placeholder="Host, Directive, Seite, Quelle…" class="w-72" spellcheck="false" aria-label="Issues durchsuchen" />
        <USelect v-model="sort" :items="[{ label: 'Zuletzt gesehen', value: 'last_seen' }, { label: 'Zuerst gesehen', value: 'first_seen' }, { label: 'Meiste Reports', value: 'count' }]" class="w-44" aria-label="Sortierung" />
        <USwitch v-model="hideNoise" label="Erweiterungen ausblenden" size="sm" />
        <div v-if="selected.size" class="ml-auto flex items-center gap-2">
          <span class="text-sm text-muted">{{ selected.size }} ausgewählt</span>
          <UDropdownMenu :items="bulkItems">
            <UButton label="Status setzen" icon="i-lucide-list-checks" size="sm" trailing-icon="i-lucide-chevron-down" />
          </UDropdownMenu>
        </div>
      </div>

      <UAlert v-if="error" color="error" variant="subtle" :title="error" />
      <UTable
        v-else :data="items" :columns="columns" :loading="loading && !items.length" class="rounded-lg border border-default"
        :ui="{ tr: 'cursor-pointer', td: 'py-2.5' }" empty="Keine Issues in dieser Ansicht"
        @select="(_e: Event, row: any) => navigateTo(link(`/issues/${row.original.id}`))"
      />
      <div class="flex items-center justify-between">
        <span class="text-xs text-muted">Seite {{ page + 1 }}</span>
        <div class="flex gap-1">
          <UButton icon="i-lucide-chevron-left" color="neutral" variant="ghost" size="sm" :disabled="page === 0" aria-label="Vorherige Seite" @click="page--" />
          <UButton icon="i-lucide-chevron-right" color="neutral" variant="ghost" size="sm" :disabled="items.length < PAGE" aria-label="Nächste Seite" @click="page++" />
        </div>
      </div>
    </template>
  </UDashboardPanel>
</template>
