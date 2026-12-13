<script setup lang="ts">
defineProps<{ autocomplete: string; placeholder?: string; autofocus?: boolean }>()
const model = defineModel<string>({ default: '' })
const show = ref(false)
const caps = ref(false)
const onKey = (e: KeyboardEvent) => (caps.value = e.getModifierState?.('CapsLock') ?? false)
</script>

<template>
  <div>
    <UInput
      v-model="model" :type="show ? 'text' : 'password'" :autocomplete="autocomplete" :placeholder="placeholder"
      :autofocus="autofocus" class="w-full" :ui="{ trailing: 'pe-1' }" @keydown="onKey" @keyup="onKey"
    >
      <template #trailing>
        <UButton
          :icon="show ? 'i-lucide-eye-off' : 'i-lucide-eye'" color="neutral" variant="link" size="sm"
          :aria-label="show ? t('password.hide') : t('password.show')" :aria-pressed="show" @click="show = !show"
        />
      </template>
    </UInput>
    <p v-if="caps" class="mt-1 flex items-center gap-1 text-xs text-warning" role="status">
      <UIcon name="i-lucide-arrow-big-up" class="size-3.5" /> {{ t('password.capsLock') }}
    </p>
  </div>
</template>
