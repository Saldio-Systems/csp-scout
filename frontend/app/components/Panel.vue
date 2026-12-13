<script setup lang="ts">
defineProps<{ title: string; hint?: string; loading?: boolean; error?: string; empty?: boolean; emptyText?: string }>()
</script>

<template>
  <section class="flex min-w-0 flex-col rounded-lg border border-default bg-default" :aria-busy="loading">
    <header class="flex items-center gap-2 px-4 pt-3 pb-2">
      <h2 class="text-sm font-semibold text-highlighted">{{ title }}</h2>
      <UTooltip v-if="hint" :text="hint">
        <UIcon name="i-lucide-info" class="size-3.5 text-dimmed" />
      </UTooltip>
      <UIcon v-if="loading" name="i-lucide-loader-circle" class="size-3.5 animate-spin text-dimmed" :aria-label="t('common.loading')" />
      <div class="ml-auto"><slot name="actions" /></div>
    </header>
    <div class="min-h-0 flex-1 px-4 pb-4">
      <UAlert v-if="error" color="error" variant="subtle" icon="i-lucide-circle-alert" :title="error" />
      <slot v-else-if="empty === undefined" />
      <div v-else-if="empty && !loading" class="flex h-full min-h-24 items-center justify-center text-sm text-muted">
        {{ emptyText ?? t('common.noData') }}
      </div>
      <slot v-else-if="!empty" />
      <div v-else class="space-y-2 py-2">
        <USkeleton v-for="i in 4" :key="i" class="h-5" :style="{ width: `${90 - i * 12}%` }" />
      </div>
    </div>
  </section>
</template>
