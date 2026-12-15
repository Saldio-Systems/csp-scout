<script setup lang="ts">
import type { Delivery } from '~/utils/types'

/** Last 50 deliveries of a rule or an integration; `url` is the API path that lists them. */
const props = defineProps<{ url: string | null; name: string }>()
const open = defineModel<boolean>('open', { default: false })
const items = ref<Delivery[]>([])
const loading = ref(false)
const error = ref<string>()
const COLOR = { sent: 'success', pending: 'warning', failed: 'error' } as const

watch(open, async (o) => {
  if (!o || !props.url) return
  loading.value = true
  error.value = undefined
  try {
    items.value = await api<Delivery[]>(props.url)
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
})
</script>

<template>
  <UModal v-model:open="open" :title="t('deliveries.title', { name })" :ui="{ content: 'sm:max-w-2xl' }">
    <template #body>
      <UAlert v-if="error" color="error" variant="subtle" :title="error" />
      <p v-else-if="!loading && !items.length" class="py-6 text-center text-sm text-muted">{{ t('deliveries.empty') }}</p>
      <ul v-else class="divide-y divide-default" :aria-busy="loading">
        <li v-for="d in items" :key="d.id" class="space-y-1 py-2 text-sm">
          <div class="flex flex-wrap items-center gap-2">
            <UBadge :label="t(`deliveries.status.${d.status}`)" :color="COLOR[d.status]" variant="subtle" size="sm" />
            <UBadge :label="t(`deliveries.kind.${d.kind}`)" color="neutral" variant="outline" size="sm" />
            <span class="min-w-0 flex-1 truncate">{{ d.title ?? '' }}</span>
            <span class="text-xs text-dimmed" :title="dateTime(d.created_at)">{{ ago(d.created_at) }}</span>
          </div>
          <p class="text-xs text-muted">
            {{ d.rule ?? '–' }} → {{ d.integration }} · {{ t('deliveries.attempts', { n: d.attempts }) }}
            <template v-if="d.http_status"> · {{ t('deliveries.code', { code: d.http_status }) }}</template>
            <template v-if="d.status === 'pending' && d.attempts"> · {{ t('deliveries.nextAttempt', { ago: ago(d.next_attempt_at) }) }}</template>
            <template v-else-if="d.status === 'pending' && d.kind === 'digest'"> · {{ t('deliveries.sends', { ago: ago(d.next_attempt_at) }) }}</template>
          </p>
          <p v-if="d.error" class="mono text-xs break-all text-error">{{ d.error }}</p>
        </li>
      </ul>
    </template>
  </UModal>
</template>
