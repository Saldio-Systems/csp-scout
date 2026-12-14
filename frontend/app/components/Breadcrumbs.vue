<script setup lang="ts">
import type { Breadcrumb } from '~/utils/types'

const props = defineProps<{ crumbs: Breadcrumb[] }>()
const SHOWN = 15
const all = ref(false)
/** Newest first: the steps right before the error matter most. */
const rows = computed(() => {
  const r = [...props.crumbs].reverse()
  return all.value ? r : r.slice(0, SHOWN)
})
const time = (iso?: string) => (iso ? new Date(iso).toLocaleTimeString(intl, { hour: '2-digit', minute: '2-digit', second: '2-digit' }) : '')
/** The message, else what the SDK records for requests and navigation. */
function text(b: Breadcrumb) {
  if (b.message) return b.message
  const d = b.data ?? {}
  if (d.from || d.to) return `${d.from ?? ''} → ${d.to ?? ''}`
  return [d.method, d.url, d.status_code && `[${d.status_code}]`].filter(Boolean).join(' ')
}
const color = (b: Breadcrumb) => (b.level === 'error' || b.level === 'fatal' || Number(b.data?.status_code) >= 500 ? 'text-error' : b.level === 'warning' ? 'text-warning' : '')
</script>

<template>
  <div>
    <ol class="divide-y divide-default text-xs">
      <li v-for="(b, n) in rows" :key="n" class="flex items-baseline gap-3 py-1.5" :class="color(b)">
        <span class="w-16 shrink-0 tabular text-muted">{{ time(b.timestamp) }}</span>
        <UBadge :label="b.category || b.type || 'default'" color="neutral" variant="subtle" size="sm" class="shrink-0" />
        <span class="mono min-w-0 flex-1 break-all">{{ text(b) }}</span>
      </li>
    </ol>
    <UButton
      v-if="crumbs.length > SHOWN && !all" :label="t('issue.showAll', { n: crumbs.length })" size="xs" color="neutral" variant="ghost"
      class="mt-2" @click="all = true"
    />
  </div>
</template>
