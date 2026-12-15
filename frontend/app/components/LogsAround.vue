<script setup lang="ts">
import type { LogRow } from '~/utils/types'

// Logs of the error's trace, just before and after it (ADR 0017, #19).
const props = defineProps<{ project: number; traceId: string; at: string }>()
const rows = ref<LogRow[]>([])
const loading = ref(false)
const error = ref<string>()
const { setRange } = useScope()
const link = useScopedLink()

async function load() {
  loading.value = true
  try {
    rows.value = (await api<{ items: LogRow[] }>('/api/logs/around', { body: { project: props.project, trace_id: props.traceId, at: props.at } })).items
    error.value = undefined
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
}
watch(() => [props.project, props.traceId, props.at], load, { immediate: true })

/** Where the error falls between the logs: the first log after it. */
const errorAt = computed(() => rows.value.findIndex((l) => Date.parse(l.occurred_at) > Date.parse(props.at)))
const time = (iso: string) => new Date(iso).toLocaleTimeString(intl, { hour: '2-digit', minute: '2-digit', second: '2-digit', fractionalSecondDigits: 3 })

async function openAll() {
  const at = new Date(props.at).getTime()
  setRange(new Date(at - 3_600_000), new Date(at + 3_600_000))
  const to = link('/logs')
  await navigateTo({ ...to, query: { ...to.query, trace: props.traceId } })
}
</script>

<template>
  <Panel :title="t('logs.around')" :hint="t('logs.aroundHint')" :loading="loading" :error="error" :empty="!rows.length" :empty-text="t('logs.aroundEmpty')">
    <template #actions>
      <UButton :label="t('logs.openAll')" icon="i-lucide-logs" size="xs" color="neutral" variant="ghost" @click="openAll" />
    </template>
    <ol class="divide-y divide-default text-sm">
      <template v-for="(l, i) in rows" :key="l.id">
        <li v-if="i === errorAt" class="flex items-center gap-2 py-1 text-xs font-medium text-error">
          <UIcon name="i-lucide-bug" class="size-3.5" />{{ t('logs.errorMark') }} · {{ time(at) }}
        </li>
        <li class="flex items-baseline gap-3 py-1.5">
          <span class="tabular shrink-0 text-xs text-muted" :title="dateTime(l.occurred_at)">{{ time(l.occurred_at) }}</span>
          <UBadge :label="LOG_LEVEL[l.level]?.label ?? l.level" :color="LOG_LEVEL[l.level]?.color ?? 'neutral'" variant="subtle" size="sm" class="w-14 shrink-0 justify-center" />
          <span class="mono min-w-0 flex-1 break-all">{{ l.body }}</span>
        </li>
      </template>
      <li v-if="rows.length && errorAt === -1" class="flex items-center gap-2 py-1 text-xs font-medium text-error">
        <UIcon name="i-lucide-bug" class="size-3.5" />{{ t('logs.errorMark') }} · {{ time(at) }}
      </li>
    </ol>
  </Panel>
</template>
