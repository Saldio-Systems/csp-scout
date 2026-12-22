<script setup lang="ts">
import type { ServiceAccount, ServiceAccountToken } from '~/utils/types'

definePageMeta({ admin: true })
const toast = useToast()
const accounts = ref<ServiceAccount[]>([])
const error = ref<string>()
const busy = ref(false)
async function load() {
  try {
    accounts.value = await api<ServiceAccount[]>('/api/service-accounts')
  } catch (e) {
    error.value = errorMessage(e)
  }
}
onMounted(load)

async function act(fn: () => Promise<unknown>, ok: string) {
  busy.value = true
  try {
    await fn()
    toast.add({ title: ok, color: 'success', icon: 'i-lucide-check' })
    await load()
  } catch (e) {
    toast.add({ title: t('common.failed'), description: errorMessage(e), color: 'error' })
  } finally {
    busy.value = false
  }
}

// `id` null: a new account.
const editing = ref<{ id: number | null; name: string; description: string } | null>(null)
const save = () => act(async () => {
  const { id, ...body } = editing.value!
  await api(id ? `/api/service-accounts/${id}` : '/api/service-accounts', { method: id ? 'PATCH' : 'POST', body })
  editing.value = null
}, t('serviceAccounts.saved'))
const setDisabled = (a: ServiceAccount, disabled: boolean) => act(
  () => api(`/api/service-accounts/${a.id}`, { method: 'PATCH', body: { disabled } }),
  disabled ? t('serviceAccounts.disabledDone') : t('serviceAccounts.enabledDone'),
)

const SCOPES = [
  { value: 'projects:create', label: 'projects:create', description: t('serviceAccounts.scopeCreate') },
  { value: 'config:write', label: 'config:write', description: t('serviceAccounts.scopeConfig') },
]
const tokenFor = ref<ServiceAccount | null>(null)
const form = reactive({ name: '', scopes: [] as string[], expires: '' })
const created = ref<{ name: string; token: string } | null>(null)
function openToken(a: ServiceAccount) {
  Object.assign(form, { name: '', scopes: [], expires: '' })
  tokenFor.value = a
}
const createToken = () => act(async () => {
  // The token works until the end of the chosen day, local time.
  const expires_at = form.expires ? new Date(`${form.expires}T23:59:59`).toISOString() : null
  const r = await api<{ token: string }>(`/api/service-accounts/${tokenFor.value!.id}/tokens`, { body: { name: form.name, scopes: form.scopes, expires_at } })
  created.value = { name: form.name, token: r.token }
  tokenFor.value = null
}, t('tokens.created'))

const revoking = ref<{ account: ServiceAccount; token: ServiceAccountToken } | null>(null)
const revoke = () => act(async () => {
  const { account, token } = revoking.value!
  await api(`/api/service-accounts/${account.id}/tokens/${token.id}`, { method: 'DELETE' })
  revoking.value = null
}, t('tokens.revoked'))

const expired = (tk: ServiceAccountToken) => !!tk.expires_at && new Date(tk.expires_at) <= new Date()
</script>

<template>
  <div class="space-y-6">
    <div class="flex items-center justify-between gap-4">
      <div>
        <h2 class="text-lg font-semibold">{{ t('settings.serviceAccounts') }}</h2>
        <p class="text-sm text-muted">{{ t('serviceAccounts.intro') }}</p>
      </div>
      <UButton :label="t('serviceAccounts.new')" icon="i-lucide-plus" @click="editing = { id: null, name: '', description: '' }" />
    </div>

    <UAlert v-if="error" color="error" variant="subtle" :title="error" />
    <UAlert v-if="created" color="success" variant="subtle" icon="i-lucide-key-round" :title="t('tokens.createdNamed', { name: created.name })" :close="true" @update:open="created = null">
      <template #description>
        <p class="mb-2">{{ t('tokens.showOnce') }}</p>
        <CopyCode :code="created.token" />
      </template>
    </UAlert>

    <p v-if="!accounts.length && !error" class="text-sm text-muted">{{ t('serviceAccounts.empty') }}</p>
    <section v-for="a in accounts" :key="a.id" class="rounded-md border border-default">
      <div class="flex flex-wrap items-center gap-2 px-3 py-2">
        <h3 class="font-medium">{{ a.name }}</h3>
        <UBadge v-if="a.disabled_at" :label="t('users.disabled')" color="neutral" variant="subtle" size="sm" />
        <span class="text-sm text-muted">{{ a.description }}</span>
        <div class="ml-auto flex gap-1">
          <UButton v-if="!a.disabled_at" :label="t('tokens.new')" size="xs" variant="ghost" @click="openToken(a)" />
          <UButton :label="t('common.edit')" size="xs" color="neutral" variant="ghost" @click="editing = { id: a.id, name: a.name, description: a.description }" />
          <UButton v-if="a.disabled_at" :label="t('users.enable')" size="xs" color="neutral" variant="ghost" :loading="busy" @click="setDisabled(a, false)" />
          <UButton v-else :label="t('users.disable')" size="xs" color="error" variant="ghost" :loading="busy" @click="setDisabled(a, true)" />
        </div>
      </div>
      <ul v-if="a.tokens.length" class="divide-y divide-default border-t border-default">
        <li v-for="tk in a.tokens" :key="tk.id" class="flex flex-wrap items-center gap-3 px-3 py-2 text-sm">
          <span class="font-medium" :class="(tk.revoked_at || expired(tk)) && 'line-through text-muted'">{{ tk.name }}</span>
          <code class="mono text-xs text-dimmed">{{ tk.scopes.join(' ') }}</code>
          <span class="text-xs text-dimmed">
            {{ tk.revoked_at ? t('projects.revokedAgo', { ago: ago(tk.revoked_at) }) : t('projects.createdAgo', { ago: ago(tk.created_at) }) }}
            <template v-if="tk.created_by"> {{ t('tokens.createdBy', { user: tk.created_by }) }}</template>
            · {{ tk.last_used_at ? t('tokens.lastUsed', { ago: ago(tk.last_used_at) }) : t('tokens.neverUsed') }}
            <template v-if="tk.expires_at"> · {{ t(expired(tk) ? 'serviceAccounts.expired' : 'serviceAccounts.expires', { at: dateTime(tk.expires_at) }) }}</template>
          </span>
          <UButton v-if="!tk.revoked_at" :label="t('projects.revoke')" color="error" variant="ghost" size="xs" class="ml-auto" @click="revoking = { account: a, token: tk }" />
        </li>
      </ul>
    </section>

    <UModal :open="!!editing" :title="editing?.id ? t('serviceAccounts.edit') : t('serviceAccounts.new')" @update:open="(o: boolean) => !o && (editing = null)">
      <template #body>
        <form v-if="editing" id="service-account" class="space-y-4" @submit.prevent="save">
          <UFormField :label="t('common.name')" required><UInput v-model="editing.name" name="name" class="w-full" autofocus maxlength="120" placeholder="OpenTofu" /></UFormField>
          <UFormField :label="t('serviceAccounts.description')" :hint="t('common.optional')"><UInput v-model="editing.description" name="description" class="w-full" maxlength="500" /></UFormField>
        </form>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="editing = null" />
          <UButton :label="editing?.id ? t('common.save') : t('common.create')" type="submit" form="service-account" :loading="busy" :disabled="!editing?.name.trim()" />
        </div>
      </template>
    </UModal>

    <UModal :open="!!tokenFor" :title="t('serviceAccounts.newTokenFor', { name: tokenFor?.name ?? '' })" @update:open="(o: boolean) => !o && (tokenFor = null)">
      <template #body>
        <form id="service-account-token" class="space-y-4" @submit.prevent="createToken">
          <UFormField :label="t('common.name')" required><UInput v-model="form.name" name="token-name" class="w-full" autofocus maxlength="120" placeholder="CI" /></UFormField>
          <UCheckboxGroup v-model="form.scopes" :legend="t('serviceAccounts.scopes')" :items="SCOPES" />
          <UAlert v-if="form.scopes.includes('config:write')" color="warning" variant="subtle" icon="i-lucide-triangle-alert" :title="t('serviceAccounts.configWarning')" />
          <UFormField :label="t('serviceAccounts.expiry')" :hint="t('common.optional')" :help="t('serviceAccounts.expiryHelp')">
            <UInput v-model="form.expires" name="expires" type="date" />
          </UFormField>
        </form>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="tokenFor = null" />
          <UButton :label="t('common.create')" type="submit" form="service-account-token" :loading="busy" :disabled="!form.name.trim() || !form.scopes.length" />
        </div>
      </template>
    </UModal>

    <UModal :open="!!revoking" :title="t('tokens.revokeTitle')" :description="t('serviceAccounts.revokeText')" @update:open="(o: boolean) => !o && (revoking = null)">
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="revoking = null" />
          <UButton :label="t('projects.revoke')" color="error" :loading="busy" @click="revoke" />
        </div>
      </template>
    </UModal>
  </div>
</template>
