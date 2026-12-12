<script setup lang="ts">
import { de } from '@nuxt/ui/locale'
</script>

<template>
  <UApp :locale="de" :toaster="{ position: 'bottom-right' }" :tooltip="{ delayDuration: 300 }">
    <NuxtLoadingIndicator color="var(--ui-primary)" :height="2" />
    <NuxtLayout>
      <NuxtPage />
    </NuxtLayout>
  </UApp>
</template>
