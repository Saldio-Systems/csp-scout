<script setup lang="ts">
/** Copy for LLM (#84). `text` runs on click, so nothing is built for cases nobody copies. */
const props = defineProps<{ text: () => string }>()
const toast = useToast()
const copied = ref(false)
const label = computed(() => (copied.value ? t('common.copied') : t('llm.copy')))
async function copy() {
  try {
    await navigator.clipboard.writeText(props.text())
    copied.value = true
    setTimeout(() => (copied.value = false), 1500)
  } catch {
    toast.add({ title: t('llm.failed'), color: 'error' })
  }
}
</script>

<template>
  <UButton
    :icon="copied ? 'i-lucide-copy-check' : 'i-lucide-copy'" trailing-icon="i-lucide-sparkles"
    :label="label" :aria-label="label" aria-live="polite" color="neutral" variant="outline" size="sm" @click="copy"
  />
</template>
