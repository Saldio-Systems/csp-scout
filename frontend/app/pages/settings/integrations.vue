<script setup lang="ts">
import type { Integration, IntegrationKind } from '~/utils/types'

definePageMeta({ admin: true })
const toast = useToast()
const projects = useProjectList()
const items = ref<Integration[]>([])
const error = ref<string>()
const busy = ref(false)

async function load() {
  try {
    items.value = await api<Integration[]>('/api/integrations')
  } catch (e) {
    error.value = errorMessage(e)
  }
}
onMounted(load)

const blank = () => ({
  id: 0, name: '', kind: 'ntfy' as IntegrationKind, enabled: true, project_ids: [] as number[], has_secret: false,
  server: 'https://ntfy.sh', topic: '', tags: [] as string[], auth: 'none', username: '', token: '', password: '',
  url: '', auth_header: '', header_value: '', to: [] as string[], digest_minutes: 0,
})
const form = reactive(blank())
const formOpen = ref(false)
const signing = ref<{ name: string; secret: string } | null>(null)
const confirmDelete = ref<Integration | null>(null)
const logOf = ref<Integration | null>(null)
const logOpen = computed({ get: () => !!logOf.value, set: (o) => { if (!o) logOf.value = null } })

// Icon names stay in .vue files: the icon bundle scan does not read .ts files.
const ICONS = { ntfy: 'i-lucide-bell', webhook: 'i-lucide-webhook', email: 'i-lucide-mail' }
const KINDS = [{ label: 'ntfy', value: 'ntfy' }, { label: 'Webhook', value: 'webhook' }, { label: t('integrations.email'), value: 'email' }]
const AUTHS = [
  { label: t('integrations.authNone'), value: 'none' },
  { label: t('integrations.authToken'), value: 'token' },
  { label: t('integrations.authBasic'), value: 'basic' },
]
const projectItems = computed(() => projects.value.map((p) => ({ label: p.name, value: p.id })))
const projectNames = (ids: number[]) =>
  ids.length ? ids.map((id) => projects.value.find((p) => p.id === id)?.name ?? `#${id}`).join(', ') : t('integrations.allProjects')

function openNew() {
  Object.assign(form, blank())
  formOpen.value = true
}
function openEdit(i: Integration) {
  const c = (i.config ?? {}) as Record<string, string & string[]>
  Object.assign(form, blank(), {
    id: i.id, name: i.name, kind: i.kind, enabled: i.enabled, project_ids: [...i.project_ids], has_secret: i.has_secret,
    server: c.server ?? '', topic: c.topic ?? '', tags: c.tags ?? [], auth: c.auth ?? 'none', username: c.username ?? '',
    url: c.url ?? '', auth_header: c.auth_header ?? '', to: c.to ?? [], digest_minutes: Number(c.digest_minutes ?? 0),
  })
  formOpen.value = true
}

async function act(fn: () => Promise<unknown>, ok?: string) {
  busy.value = true
  try {
    await fn()
    if (ok) toast.add({ title: ok, color: 'success', icon: 'i-lucide-check' })
    await load()
    return true
  } catch (e) {
    toast.add({ title: t('common.failed'), description: errorMessage(e), color: 'error' })
    return false
  } finally {
    busy.value = false
  }
}

function body() {
  const config = {
    ntfy: { server: form.server, topic: form.topic, tags: form.tags, auth: form.auth, username: form.username },
    webhook: { url: form.url, auth_header: form.auth_header },
    email: { to: form.to, digest_minutes: form.digest_minutes },
  }[form.kind]
  // Empty secret fields keep the stored value; secrets the config no longer uses are dropped by the server.
  const secrets = Object.fromEntries(
    Object.entries({ token: form.token, password: form.password, header_value: form.header_value }).filter(([, v]) => v),
  )
  return { name: form.name, kind: form.kind, config, secrets, project_ids: form.project_ids, enabled: form.enabled }
}

const save = () => act(async () => {
  if (form.id) {
    await api(`/api/integrations/${form.id}`, { method: 'PATCH', body: body() })
  } else {
    const r = await api<{ signing_secret: string | null }>('/api/integrations', { body: body() })
    if (r.signing_secret) signing.value = { name: form.name, secret: r.signing_secret }
  }
  formOpen.value = false
}, form.id ? t('integrations.saved') : t('integrations.created'))

const rotate = () => act(async () => {
  const r = await api<{ signing_secret: string }>(`/api/integrations/${form.id}`, { method: 'PATCH', body: { rotate_signing_secret: true } })
  signing.value = { name: form.name, secret: r.signing_secret }
  formOpen.value = false
}, t('integrations.rotated'))

const setEnabled = (i: Integration, enabled: boolean) =>
  act(() => api(`/api/integrations/${i.id}`, { method: 'PATCH', body: { enabled } }))

async function remove() {
  const i = confirmDelete.value!
  if (await act(() => api(`/api/integrations/${i.id}`, { method: 'DELETE' }), t('integrations.deleted'))) confirmDelete.value = null
}

async function test(i: Integration) {
  busy.value = true
  try {
    const r = await api<{ ok: boolean; error: string | null }>(`/api/integrations/${i.id}/test`, { method: 'POST' })
    toast.add(r.ok
      ? { title: t('integrations.testOk'), color: 'success', icon: 'i-lucide-send' }
      : { title: t('integrations.testFailed'), description: r.error ?? '', color: 'error' })
    await load()
  } catch (e) {
    toast.add({ title: t('integrations.testFailed'), description: errorMessage(e), color: 'error' })
  } finally {
    busy.value = false
  }
}

function health(i: Integration) {
  const failing = i.last_error_at && (!i.last_success_at || i.last_error_at > i.last_success_at)
  if (failing) return { color: 'error' as const, label: t('integrations.healthError', { ago: ago(i.last_error_at) }), detail: i.last_error }
  if (i.last_success_at) return { color: 'success' as const, label: t('integrations.healthOk', { ago: ago(i.last_success_at) }) }
  return { color: 'neutral' as const, label: t('integrations.healthNever') }
}

const canSave = computed(() => !!form.name.trim() && { ntfy: !!form.server && !!form.topic, webhook: !!form.url, email: form.to.length > 0 }[form.kind])
const target = (i: Integration) => {
  const c = i.config as Record<string, string & string[]> | null
  return { ntfy: `${c?.server}/${c?.topic}`, webhook: c?.url, email: c?.to?.join(', ') }[i.kind]
}
</script>

<template>
  <div class="space-y-6">
    <div class="flex items-center justify-between gap-4">
      <div>
        <h2 class="text-lg font-semibold">{{ t('settings.integrations') }}</h2>
        <p class="text-sm text-muted">{{ t('integrations.intro') }}</p>
      </div>
      <UButton :label="t('integrations.new')" icon="i-lucide-plus" @click="openNew" />
    </div>

    <UAlert v-if="error" color="error" variant="subtle" :title="error" />

    <UAlert
      v-if="signing" color="success" variant="subtle" icon="i-lucide-key-round" :title="signing.name" :close="true"
      @update:open="signing = null"
    >
      <template #description>
        <p class="mb-2">{{ t('integrations.signingSecretOnce') }}</p>
        <CopyCode :code="signing.secret" />
      </template>
    </UAlert>

    <p v-if="!error && !items.length" class="rounded-lg border border-dashed border-default py-10 text-center text-sm text-muted">
      {{ t('integrations.empty') }}
    </p>

    <UCard v-for="i in items" :key="i.id" :class="!i.enabled && 'opacity-70'">
      <div class="flex flex-wrap items-center gap-3">
        <UIcon :name="ICONS[i.kind]" class="size-5 text-muted" />
        <div class="min-w-0 flex-1">
          <p class="font-semibold">{{ i.name }}</p>
          <p class="truncate text-xs text-muted">
            <span class="mono">{{ target(i) }}</span>
            · {{ projectNames(i.project_ids) }}
          </p>
        </div>
        <UTooltip :text="health(i).detail ?? ''" :disabled="!health(i).detail">
          <UBadge :label="health(i).label" :color="health(i).color" variant="subtle" size="sm" />
        </UTooltip>
        <USwitch :model-value="i.enabled" :aria-label="t('integrations.enabled')" @update:model-value="(v: boolean) => setEnabled(i, v)" />
        <UButton :label="t('integrations.test')" icon="i-lucide-send" color="neutral" variant="outline" size="xs" :loading="busy" @click="test(i)" />
        <UDropdownMenu
          :items="[
            { label: t('common.edit'), icon: 'i-lucide-pencil', onSelect: () => openEdit(i) },
            { label: t('alerts.history'), icon: 'i-lucide-history', onSelect: () => (logOf = i) },
            { label: t('integrations.delete'), icon: 'i-lucide-trash-2', color: 'error', onSelect: () => (confirmDelete = i) },
          ]"
        >
          <UButton icon="i-lucide-ellipsis-vertical" color="neutral" variant="ghost" size="xs" :aria-label="i.name" />
        </UDropdownMenu>
      </div>
    </UCard>

    <UModal v-model:open="formOpen" :title="form.id ? t('integrations.edit') : t('integrations.new')">
      <template #body>
        <form id="integration" class="space-y-4" @submit.prevent="save">
          <div class="grid gap-4 sm:grid-cols-[1fr_10rem]">
            <UFormField :label="t('common.name')" required><UInput v-model="form.name" class="w-full" autofocus maxlength="120" /></UFormField>
            <UFormField :label="t('integrations.kind')"><USelect v-model="form.kind" :items="KINDS" :disabled="!!form.id" class="w-full" /></UFormField>
          </div>

          <template v-if="form.kind === 'ntfy'">
            <UFormField :label="t('integrations.server')" :help="t('integrations.serverHelp')" required>
              <UInput v-model="form.server" type="url" class="mono w-full" placeholder="https://ntfy.sh" />
            </UFormField>
            <UFormField :label="t('integrations.topic')" :help="t('integrations.topicHelp')" required>
              <UInput v-model="form.topic" class="mono w-full" maxlength="64" placeholder="csp-alerts-7f3k" />
            </UFormField>
            <UFormField :label="t('integrations.tags')"><UInputTags v-model="form.tags" class="w-full" /></UFormField>
            <UFormField :label="t('integrations.auth')"><USelect v-model="form.auth" :items="AUTHS" class="w-full" /></UFormField>
            <UFormField v-if="form.auth === 'token'" :label="t('integrations.token')" :help="form.has_secret ? t('integrations.secretKeep') : undefined">
              <UInput v-model="form.token" type="password" autocomplete="off" class="w-full" />
            </UFormField>
            <div v-if="form.auth === 'basic'" class="grid gap-4 sm:grid-cols-2">
              <UFormField :label="t('integrations.username')"><UInput v-model="form.username" autocomplete="off" class="w-full" /></UFormField>
              <UFormField :label="t('integrations.password')" :help="form.has_secret ? t('integrations.secretKeep') : undefined">
                <UInput v-model="form.password" type="password" autocomplete="off" class="w-full" />
              </UFormField>
            </div>
          </template>

          <template v-else-if="form.kind === 'webhook'">
            <UFormField :label="t('integrations.url')" required>
              <UInput v-model="form.url" type="url" class="mono w-full" placeholder="https://hooks.example.com/csp" />
            </UFormField>
            <div class="grid gap-4 sm:grid-cols-2">
              <UFormField :label="t('integrations.authHeader')" :help="t('integrations.authHeaderHelp')">
                <UInput v-model="form.auth_header" class="mono w-full" placeholder="Authorization" />
              </UFormField>
              <UFormField v-if="form.auth_header" :label="t('integrations.headerValue')" :help="form.has_secret ? t('integrations.secretKeep') : undefined">
                <UInput v-model="form.header_value" type="password" autocomplete="off" class="w-full" />
              </UFormField>
            </div>
            <UButton v-if="form.id" :label="t('integrations.rotate')" icon="i-lucide-refresh-cw" color="neutral" variant="outline" size="sm" :loading="busy" @click="rotate" />
          </template>

          <template v-else>
            <UFormField :label="t('integrations.recipients')" :help="t('integrations.recipientsHelp')" required>
              <UInputTags v-model="form.to" :max="20" add-on-blur add-on-paste class="mono w-full" placeholder="ops@example.org" />
            </UFormField>
            <UFormField :label="t('integrations.digest')" :help="t('integrations.digestHelp')">
              <UInputNumber v-model="form.digest_minutes" :min="0" :max="1440" class="w-40" />
            </UFormField>
          </template>

          <UFormField :label="t('integrations.projects')" :help="t('integrations.projectsHelp')">
            <USelectMenu v-model="form.project_ids" :items="projectItems" value-key="value" multiple :placeholder="t('integrations.allProjects')" class="w-full" />
          </UFormField>
          <USwitch v-model="form.enabled" :label="t('integrations.enabled')" />
        </form>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="formOpen = false" />
          <UButton :label="form.id ? t('common.save') : t('common.create')" type="submit" form="integration" :loading="busy" :disabled="!canSave" />
        </div>
      </template>
    </UModal>

    <UModal
      :open="!!confirmDelete" :title="t('integrations.deleteTitle')" :description="t('integrations.deleteText')"
      @update:open="(o: boolean) => !o && (confirmDelete = null)"
    >
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="confirmDelete = null" />
          <UButton :label="t('integrations.delete')" color="error" :loading="busy" @click="remove" />
        </div>
      </template>
    </UModal>

    <DeliveryLog v-model:open="logOpen" :url="logOf && `/api/integrations/${logOf.id}/deliveries`" :name="logOf?.name ?? ''" />
  </div>
</template>
