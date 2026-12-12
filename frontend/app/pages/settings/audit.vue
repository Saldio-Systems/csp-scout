<script setup lang="ts">
import type { TableColumn } from '@nuxt/ui'

definePageMeta({ admin: true })
interface Entry { id: number; at: string; actor: string | null; action: string; target: string | null; details: unknown }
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
  { accessorKey: 'at', header: 'Zeit', cell: ({ row }) => h('span', { class: 'tabular whitespace-nowrap text-muted' }, dateTime(row.original.at)) },
  { accessorKey: 'actor', header: 'Wer', cell: ({ row }) => row.original.actor ?? 'System' },
  { accessorKey: 'action', header: 'Aktion', cell: ({ row }) => h('code', { class: 'mono' }, row.original.action) },
  { accessorKey: 'target', header: 'Ziel', cell: ({ row }) => h('span', { class: 'mono' }, row.original.target ?? '') },
  {
    accessorKey: 'details', header: 'Details',
    cell: ({ row }) => h('span', { class: 'mono block max-w-80 truncate text-xs text-muted', title: JSON.stringify(row.original.details) }, JSON.stringify(row.original.details)),
  },
]
</script>

<template>
  <div class="space-y-4">
    <div>
      <h2 class="text-lg font-semibold">Audit-Log</h2>
      <p class="text-sm text-muted">Anmeldungen, Änderungen an Benutzern, Projekten, Keys, Einstellungen und Issue-Status.</p>
    </div>
    <UAlert v-if="error" color="error" variant="subtle" :title="error" />
    <UTable :data="items" :columns="columns" :loading="loading && !items.length" class="rounded-lg border border-default" />
    <div class="flex justify-center"><UButton v-if="more" label="Ältere laden" color="neutral" variant="ghost" :loading="loading" @click="load" /></div>
  </div>
</template>
