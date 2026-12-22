<script setup lang="ts">
const props = defineProps<{ level?: string | null; reasons?: string[] }>()
const text = computed(() => (props.reasons ?? []).map(riskReason).join(' · '))
</script>

<template>
  <UTooltip v-if="level" :text="text" :disabled="!text" :ui="{ content: 'h-auto max-w-sm', text: 'whitespace-normal' }">
    <UBadge
      :label="RISK[level]?.label ?? level" :color="RISK[level]?.color ?? 'neutral'" variant="subtle" size="sm"
      :tabindex="text ? 0 : undefined" class="whitespace-nowrap"
    />
  </UTooltip>
</template>
