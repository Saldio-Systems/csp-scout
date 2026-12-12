<script setup lang="ts">
definePageMeta({ layout: 'auth' })
useHead({ title: 'Passwort ändern · CSPScout' })
const me = useMe()
const toast = useToast()
const current = ref('')
const next = ref('')
const repeat = ref('')
const error = ref<string>()
const loading = ref(false)

const checks = computed(() => [
  { ok: next.value.length >= 12, text: 'Mindestens 12 Zeichen' },
  { ok: next.value.length > 0 && next.value !== current.value, text: 'Anders als das bisherige' },
  { ok: next.value.length > 0 && next.value === repeat.value, text: 'Wiederholung stimmt überein' },
])
const valid = computed(() => current.value && checks.value.every((c) => c.ok))

async function submit() {
  loading.value = true
  error.value = undefined
  try {
    await api('/api/auth/password', { body: { current: current.value, new: next.value } })
    if (me.value) me.value = { ...me.value, must_change_password: false }
    toast.add({ title: 'Passwort geändert', description: 'Andere Sitzungen wurden abgemeldet.', color: 'success', icon: 'i-lucide-check' })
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
        <h2 class="font-semibold text-highlighted">{{ me?.must_change_password ? 'Neues Passwort festlegen' : 'Passwort ändern' }}</h2>
        <p v-if="me?.must_change_password" class="mt-1 text-sm text-muted">Das Startpasswort gilt nur für die erste Anmeldung.</p>
      </div>
      <UAlert v-if="error" color="error" variant="subtle" icon="i-lucide-circle-alert" :title="error" role="alert" />
      <UFormField label="Aktuelles Passwort">
        <PasswordInput v-model="current" autocomplete="current-password" autofocus />
      </UFormField>
      <UFormField label="Neues Passwort" help="Eine Passphrase aus mehreren Wörtern ist sicher und gut merkbar.">
        <PasswordInput v-model="next" autocomplete="new-password" />
      </UFormField>
      <UFormField label="Wiederholen">
        <PasswordInput v-model="repeat" autocomplete="new-password" />
      </UFormField>
      <ul class="space-y-1 text-xs" aria-live="polite">
        <li v-for="c in checks" :key="c.text" class="flex items-center gap-1.5" :class="c.ok ? 'text-success' : 'text-muted'">
          <UIcon :name="c.ok ? 'i-lucide-circle-check' : 'i-lucide-circle'" class="size-3.5" />{{ c.text }}
        </li>
      </ul>
      <div class="flex gap-2">
        <UButton v-if="!me?.must_change_password" label="Abbrechen" color="neutral" variant="ghost" to="/" />
        <UButton type="submit" label="Passwort speichern" class="flex-1 justify-center" :loading="loading" :disabled="!valid" />
      </div>
      <UButton v-if="me?.must_change_password" label="Abmelden" color="neutral" variant="link" size="sm" block @click="logout()" />
    </form>
  </UCard>
</template>
