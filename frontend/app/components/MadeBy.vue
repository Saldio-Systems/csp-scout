<script setup lang="ts">
// utm_content tells the sidebar link from the login one.
const props = defineProps<{ placement: 'sidebar' | 'login' }>()
const href = `https://saldio-tech.ch/?utm_source=csp-scout&utm_medium=web-app&utm_campaign=made-by&utm_content=${props.placement}`
</script>

<template>
  <a :href="href" target="_blank" rel="noopener" class="text-xs text-muted hover:text-highlighted">
    {{ t('common.madeBy') }} <span class="font-medium">Saldio Systems GmbH</span>
    <UIcon name="i-lucide-arrow-up-right" class="size-3 align-middle" />
  </a>
</template>
