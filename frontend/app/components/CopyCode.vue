<script setup lang="ts">
const props = defineProps<{ code: string; label?: string }>()
const copied = ref(false)
async function copy() {
  await navigator.clipboard.writeText(props.code)
  copied.value = true
  setTimeout(() => (copied.value = false), 1500)
}
</script>

<template>
  <div class="relative rounded-md border border-default bg-muted">
    <pre class="mono overflow-x-auto p-3 pr-12 text-xs whitespace-pre-wrap" :aria-label="label">{{ code }}</pre>
    <UButton
      :icon="copied ? 'i-lucide-copy-check' : 'i-lucide-copy'" size="xs" color="neutral" variant="ghost"
      class="absolute top-1.5 right-1.5" :aria-label="copied ? t('common.copied') : t('common.copy')" @click="copy"
    />
  </div>
</template>
