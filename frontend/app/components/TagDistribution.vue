<script setup lang="ts">
import type { TagCount } from '~/utils/types'

defineProps<{ tags: TagCount[] }>()
</script>

<template>
  <div class="grid gap-x-6 gap-y-4 sm:grid-cols-2 xl:grid-cols-3">
    <div v-for="tag in tags" :key="tag.key" class="min-w-0">
      <p class="mono mb-1 text-xs font-semibold text-highlighted">{{ tag.key }}</p>
      <ul class="space-y-0.5 text-sm">
        <li v-for="v in tag.values" :key="v.value" class="relative flex gap-2 rounded px-2 py-0.5">
          <span class="absolute inset-y-0 left-0 rounded bg-primary/10" :style="{ width: `${(v.count / tag.total) * 100}%` }" />
          <span class="relative min-w-0 flex-1 truncate" :title="v.value">{{ v.value }}</span>
          <span class="relative tabular text-xs text-muted">{{ pct(v.count, tag.total) }}</span>
        </li>
      </ul>
    </div>
  </div>
</template>
