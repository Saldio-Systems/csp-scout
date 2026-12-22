<script setup lang="ts">
defineProps<{ status: string }>()
</script>

<template>
  <UBadge
    :label="STATUS[status]?.label ?? status" :color="STATUS[status]?.color ?? 'neutral'" variant="subtle" size="sm"
    :icon="status === 'regressed' ? 'i-lucide-rotate-ccw' : status === 'escalating' ? 'i-lucide-trending-up' : undefined" class="whitespace-nowrap"
  />
</template>
