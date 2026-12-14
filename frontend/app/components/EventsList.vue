<script setup lang="ts">
import type { EventRow } from '~/utils/types'

const props = defineProps<{ issueId: number; selected: number | null }>()
const emit = defineEmits<{ select: [id: number] }>()
const rows = ref<EventRow[]>([])
const more = ref(false)
const loading = ref(false)
const error = ref<string>()

async function load(offset: number) {
  loading.value = true
  try {
    const r = await api<{ items: EventRow[]; page_size: number }>(`/api/issues/${props.issueId}/events?offset=${offset}`)
    rows.value = offset ? [...rows.value, ...r.items] : r.items
    more.value = r.items.length === r.page_size
    error.value = undefined
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
}
watch(() => props.issueId, () => load(0), { immediate: true })
</script>

<template>
  <Panel :title="t('issue.events')" :loading="loading" :error="error" :empty="!rows.length">
    <ul class="divide-y divide-default">
      <li v-for="(e, n) in rows" :key="e.id">
        <button
          type="button" class="flex w-full flex-wrap items-baseline gap-x-3 gap-y-1 rounded px-2 py-2 text-left text-sm hover:bg-elevated"
          :class="(selected ?? rows[0]?.id) === e.id && 'bg-elevated'" :aria-current="(selected ?? rows[0]?.id) === e.id" @click="emit('select', e.id)"
        >
          <span class="tabular text-muted">{{ dateTime(e.received_at) }}</span>
          <span class="mono min-w-0 flex-1 truncate">{{ e.message || '–' }}</span>
          <span v-if="e.release" class="mono text-xs text-muted">{{ e.release }}</span>
          <span v-if="e.environment" class="text-xs text-muted">{{ e.environment }}</span>
          <span class="text-xs text-muted">{{ [e.browser, e.os].filter(Boolean).join(' · ') }}</span>
          <UBadge v-if="n === 0 && !selected" :label="t('issue.latest')" color="primary" variant="subtle" size="sm" />
        </button>
      </li>
    </ul>
    <UButton v-if="more" :label="t('audit.loadOlder')" size="xs" color="neutral" variant="ghost" class="mt-2" :loading="loading" @click="load(rows.length)" />
  </Panel>
</template>
