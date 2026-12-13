<script setup lang="ts">
import type { NewValue } from '~/utils/types'

/** Values seen for the first time in the range: the strongest hint at injected scripts or new exfiltration targets. */
const { body, addCond } = useScope()
const { data, error, loading } = usePanel(() =>
  api<NewValue[]>('/api/query/new', { body: { project: body.value.project, from: body.value.from, to: body.value.to } }),
)
</script>

<template>
  <Panel :title="t('newSeen.title')" :hint="t('newSeen.hint')" :loading="loading" :error="error" :empty="!data?.length" :empty-text="t('newSeen.empty')">
    <ul class="max-h-80 space-y-0.5 overflow-y-auto">
      <li v-for="v in data" :key="v.field + v.value">
        <button type="button" class="w-full rounded px-2 py-1.5 text-left text-sm hover:bg-elevated" :title="v.value" @click="addCond({ field: v.field, op: 'in', value: [v.value] })">
          <span class="flex items-center gap-2">
            <UBadge :label="has(`newSeen.field.${v.field}`) ? t(`newSeen.field.${v.field}`) : v.field" color="secondary" variant="subtle" size="sm" />
            <span class="ml-auto text-xs text-muted" :title="dateTime(v.first_seen)">{{ ago(v.first_seen) }} · {{ short(v.count) }}×</span>
          </span>
          <span class="mono mt-0.5 block truncate">{{ v.value }}</span>
        </button>
      </li>
    </ul>
  </Panel>
</template>
