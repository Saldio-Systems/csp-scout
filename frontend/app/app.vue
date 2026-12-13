<script setup lang="ts">
import { de, en } from '@nuxt/ui/locale'

useHead({ htmlAttrs: { lang: locale } })
</script>

<template>
  <UApp :locale="locale === 'de' ? de : en" :toaster="{ position: 'bottom-right' }" :tooltip="{ delayDuration: 300 }">
    <NuxtLoadingIndicator color="var(--ui-primary)" :height="2" />
    <NuxtLayout>
      <NuxtPage />
    </NuxtLayout>
  </UApp>
</template>
