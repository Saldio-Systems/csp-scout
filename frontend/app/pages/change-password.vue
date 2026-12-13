<script setup lang="ts">
definePageMeta({ layout: 'auth' })
useHead({ title: `${t('menu.changePassword')} · CSPScout` })
const me = useMe()
const toast = useToast()
const current = ref('')
const next = ref('')
const repeat = ref('')
const error = ref<string>()
const loading = ref(false)

const checks = computed(() => [
  { ok: next.value.length >= 12, text: t('changePassword.minLength', { n: 12 }) },
  { ok: next.value.length > 0 && next.value !== current.value, text: t('changePassword.different') },
  { ok: next.value.length > 0 && next.value === repeat.value, text: t('changePassword.matches') },
])
const valid = computed(() => current.value && checks.value.every((c) => c.ok))

async function submit() {
  loading.value = true
  error.value = undefined
  try {
    await api('/api/auth/password', { body: { current: current.value, new: next.value } })
    if (me.value) me.value = { ...me.value, must_change_password: false }
    toast.add({ title: t('changePassword.changed'), description: t('changePassword.otherSessions'), color: 'success', icon: 'i-lucide-check' })
    await navigateTo('/', { replace: true })
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    loading.value = false
  }
}
</script>

<template>
  <UCard :ui="{ body: 'p-6' }">
    <form class="space-y-4" @submit.prevent="submit">
      <div>
        <h2 class="font-semibold text-highlighted">{{ me?.must_change_password ? t('changePassword.setNew') : t('menu.changePassword') }}</h2>
        <p v-if="me?.must_change_password" class="mt-1 text-sm text-muted">{{ t('changePassword.tempOnlyOnce') }}</p>
      </div>
      <UAlert v-if="error" color="error" variant="subtle" icon="i-lucide-circle-alert" :title="error" role="alert" />
      <UFormField :label="t('changePassword.current')">
        <PasswordInput v-model="current" autocomplete="current-password" autofocus />
      </UFormField>
      <UFormField :label="t('changePassword.new')" :help="t('changePassword.newHelp')">
        <PasswordInput v-model="next" autocomplete="new-password" />
      </UFormField>
      <UFormField :label="t('changePassword.repeat')">
        <PasswordInput v-model="repeat" autocomplete="new-password" />
      </UFormField>
      <ul class="space-y-1 text-xs" aria-live="polite">
        <li v-for="c in checks" :key="c.text" class="flex items-center gap-1.5" :class="c.ok ? 'text-success' : 'text-muted'">
          <UIcon :name="c.ok ? 'i-lucide-circle-check' : 'i-lucide-circle'" class="size-3.5" />{{ c.text }}
        </li>
      </ul>
      <div class="flex gap-2">
        <UButton v-if="!me?.must_change_password" :label="t('common.cancel')" color="neutral" variant="ghost" to="/" />
        <UButton type="submit" :label="t('changePassword.save')" class="flex-1 justify-center" :loading="loading" :disabled="!valid" />
      </div>
      <UButton v-if="me?.must_change_password" :label="t('menu.logout')" color="neutral" variant="link" size="sm" block @click="logout()" />
    </form>
  </UCard>
</template>
