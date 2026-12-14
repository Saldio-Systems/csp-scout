<script setup lang="ts">
import type { StoredEvent } from '~/utils/types'

const props = defineProps<{ event: StoredEvent }>()
const show = (v: unknown) => (v == null ? '' : typeof v === 'object' ? JSON.stringify(v) : String(v))
/** Sections of label/value rows; empty values and empty sections are left out. */
const sections = computed(() => {
  const e = props.event
  const list: { title: string; rows: [string, unknown][] }[] = [
    { title: t('issue.ctxEvent'), rows: [['event_id', e.event_id], ['timestamp', e.timestamp && dateTime(e.timestamp)], ['release', e.release], ['environment', e.environment], ['dist', e.dist], ['transaction', e.transaction], ['logger', e.logger]] },
    { title: t('issue.ctxRequest'), rows: Object.entries(e.request ?? {}) },
    { title: t('issue.ctxUser'), rows: Object.entries(e.user ?? {}) },
    ...Object.entries(e.contexts ?? {}).map(([name, c]) => ({ title: name, rows: Object.entries(c ?? {}) })),
    { title: 'SDK', rows: [['name', e.sdk?.name], ['version', e.sdk?.version]] },
  ]
  return list
    .map((s) => ({ ...s, rows: s.rows.map(([k, v]) => [k, show(v)] as const).filter(([, v]) => v !== '') }))
    .filter((s) => s.rows.length)
})
</script>

<template>
  <div class="grid gap-x-6 gap-y-4 md:grid-cols-2 xl:grid-cols-3">
    <section v-for="s in sections" :key="s.title" class="min-w-0">
      <h3 class="mb-1 text-xs font-semibold text-highlighted capitalize">{{ s.title }}</h3>
      <dl class="grid grid-cols-[minmax(5rem,auto)_1fr] gap-x-3 gap-y-0.5 text-xs">
        <template v-for="[k, v] in s.rows" :key="k">
          <dt class="mono text-muted">{{ k }}</dt><dd class="mono min-w-0 break-all">{{ v }}</dd>
        </template>
      </dl>
    </section>
  </div>
</template>
