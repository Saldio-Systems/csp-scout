<script setup lang="ts">
// The running backend's version; release.yml builds the release tag from the same number.
const version = ref<string>()
onMounted(async () => {
  version.value = (await api<{ version: string }>('/api/health').catch(() => null))?.version
})
</script>

<template>
  <span v-if="version" class="text-xs text-muted">v{{ version }}</span>
</template>
