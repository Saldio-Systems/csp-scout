<script setup lang="ts">
import type { TableColumn } from '@nuxt/ui'

definePageMeta({ admin: true })
interface Entry { id: number; at: string; actor: string | null; service_account_id: number | null; token: string | null; action: string; target: string | null; details: unknown }
const items = ref<Entry[]>([])
const more = ref(true)
const loading = ref(false)
const error = ref<string>()
async function load() {
  loading.value = true
  try {
    const before = items.value.at(-1)?.id
    const r = await api<Entry[]>('/api/audit', { query: { before, limit: 100 } })
    items.value = [...items.value, ...r]
    more.value = r.length === 100
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
}
onMounted(load)
const columns: TableColumn<Entry>[] = [
  { accessorKey: 'at', header: t('explorer.time'), cell: ({ row }) => h('span', { class: 'tabular whitespace-nowrap text-muted' }, dateTime(row.original.at)) },
  { accessorKey: 'actor', header: t('audit.actor'), cell: ({ row }) => row.original.service_account_id
    ? h('div', {}, [row.original.actor, h('div', { class: 'text-xs text-muted' }, t('audit.serviceAccount', { token: row.original.token ?? '' }))])
    : row.original.actor ?? t('audit.system') },
  { accessorKey: 'action', header: t('audit.action'), cell: ({ row }) => h('code', { class: 'mono' }, row.original.action) },
  { accessorKey: 'target', header: t('audit.target'), cell: ({ row }) => h('span', { class: 'mono' }, row.original.target ?? '') },
  {
    accessorKey: 'details', header: t('audit.details'),
    cell: ({ row }) => h('span', { class: 'mono block max-w-80 truncate text-xs text-muted', title: JSON.stringify(row.original.details) }, JSON.stringify(row.original.details)),
  },
]
</script>

<template>
  <div class="space-y-4">
    <div>
      <h2 class="text-lg font-semibold">{{ t('nav.auditLog') }}</h2>
      <p class="text-sm text-muted">{{ t('audit.intro') }}</p>
    </div>
    <UAlert v-if="error" color="error" variant="subtle" :title="error" />
    <UTable :data="items" :columns="columns" :loading="loading && !items.length" class="rounded-lg border border-default" />
    <div class="flex justify-center"><UButton v-if="more" :label="t('audit.loadOlder')" color="neutral" variant="ghost" :loading="loading" @click="load" /></div>
  </div>
</template>
