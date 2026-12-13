<script setup lang="ts">
import type { Me } from '~/utils/types'

definePageMeta({ layout: 'auth' })
useHead({ title: `${t('login.submit')} · CSPScout` })
const route = useRoute()
const username = ref('')
const password = ref('')
const error = ref<string>()
const loading = ref(false)

async function submit() {
  loading.value = true
  error.value = undefined
  try {
    useMe().value = await api<Me>('/api/auth/login', { body: { username: username.value, password: password.value } })
    const next = typeof route.query.next === 'string' && route.query.next.startsWith('/') && !route.query.next.startsWith('//') ? route.query.next : '/'
    await navigateTo(useMe().value?.must_change_password ? '/change-password' : next, { replace: true })
  } catch (e) {
    error.value = errorMessage(e)
    password.value = ''
  } finally {
    loading.value = false
  }
}
</script>

<template>
  <UCard :ui="{ body: 'p-6' }">
    <form class="space-y-4" @submit.prevent="submit">
      <UAlert v-if="error" color="error" variant="subtle" icon="i-lucide-circle-alert" :title="error" role="alert" />
      <UFormField :label="t('login.username')" name="username">
        <UInput v-model="username" autocomplete="username" autofocus class="w-full" autocapitalize="none" spellcheck="false" />
      </UFormField>
      <UFormField :label="t('login.password')" name="password">
        <PasswordInput v-model="password" autocomplete="current-password" />
      </UFormField>
      <UButton type="submit" :label="t('login.submit')" block :loading="loading" :disabled="!username || !password" />
    </form>
  </UCard>
  <p class="mt-6 text-center text-xs text-muted">
    {{ t('login.firstLogin') }} <code class="mono">root</code>, {{ t('login.passwordFrom') }} <code class="mono">ROOT_PASSWORD</code> {{ t('login.orBackendLog') }}
  </p>
</template>
