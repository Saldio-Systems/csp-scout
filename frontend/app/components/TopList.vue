<script setup lang="ts">
import type { TopRow } from '~/utils/types'

/** Top values as a ranked list: long hosts and paths stay readable, a click filters by the value. */
/** skipEmpty: hide the '' value (e.g. inline code has no blocked host). */
const props = defineProps<{ title: string; field: string; hint?: string; limit?: number; mono?: boolean; skipEmpty?: boolean; extra?: Record<string, unknown> }>()
const { body, addCond } = useScope()
const { data, error, loading } = usePanel(async () => {
  const limit = props.limit ?? 8
  const rows = await api<TopRow[]>('/api/query/topn', { body: { ...body.value, field: props.field, limit: limit + 1, ...props.extra } })
  return (props.skipEmpty ? rows.filter((r) => r.value !== '') : rows).slice(0, limit)
})
const max = computed(() => Math.max(1, ...(data.value ?? []).map((r) => r.count)))
const total = computed(() => (data.value ?? []).reduce((a, r) => a + r.count, 0))
</script>

<template>
  <Panel :title="title" :hint="hint" :loading="loading" :error="error" :empty="!data?.length">
    <ol class="space-y-0.5">
      <li v-for="r in data" :key="r.value">
        <button
          type="button" class="group relative flex w-full items-center gap-3 rounded px-2 py-1.5 text-left text-sm hover:bg-elevated"
          :title="t('topList.filter', { value: valueLabel(field, r.value) })" @click="addCond({ field, op: 'in', value: [r.value] })"
        >
          <span class="absolute inset-y-0.5 left-0 rounded bg-primary/10 transition-[width]" :style="{ width: `${(r.count / max) * 100}%` }" />
          <span class="relative min-w-0 flex-1 truncate" :class="mono && 'mono'">{{ valueLabel(field, r.value) }}</span>
          <span v-if="r.reporters != null" class="relative tabular text-xs text-muted" :title="t('topList.reporters', { n: num(r.reporters) })">
            <UIcon name="i-lucide-users" class="mr-0.5 inline size-3" />{{ short(r.reporters) }}
          </span>
          <span class="relative w-14 text-right tabular font-medium">{{ short(r.count) }}</span>
          <span class="relative w-10 text-right tabular text-xs text-muted">{{ pct(r.count, total) }}</span>
        </button>
      </li>
    </ol>
  </Panel>
</template>
