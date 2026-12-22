<script setup lang="ts">
import type { Project } from '~/utils/types'

const projects = useProjectList()
const keys = useProjectKeys()
const can = useCan()
const toast = useToast()
const confirmKey = ref<{ project: number; id: number } | null>(null)

const createOpen = ref(false)
const form = reactive({ slug: '', name: '', hosts: [] as string[] })
const newKey = ref<{ name: string; key: string } | null>(null)
const busy = ref(false)

async function run(fn: () => Promise<unknown>, ok: string) {
  busy.value = true
  try {
    await fn()
    await loadProjects()
    toast.add({ title: ok, color: 'success', icon: 'i-lucide-check' })
    return true
  } catch (e) {
    toast.add({ title: t('common.failed'), description: errorMessage(e), color: 'error' })
    return false
  } finally {
    busy.value = false
  }
}

async function create() {
  let key = ''
  const ok = await run(async () => {
    key = (await api<{ key: string }>('/api/projects', { body: { slug: form.slug, name: form.name, allowed_hosts: form.hosts } })).key
  }, t('projects.created'))
  if (ok) {
    newKey.value = { name: form.name, key }
    createOpen.value = false
    Object.assign(form, { slug: '', name: '', hosts: [] })
  }
}
const saveHosts = (p: Project, hosts: string[]) => run(() => api(`/api/projects/${p.id}`, { method: 'PATCH', body: { allowed_hosts: hosts } }), t('projects.hostsSaved'))
const savePaths = (p: Project, paths: string[]) => run(() => api(`/api/projects/${p.id}`, { method: 'PATCH', body: { sensitive_paths: paths } }), t('projects.pathsSaved'))
const savePrivacy = (p: Project, privacy_level: string) => run(() => api(`/api/projects/${p.id}`, { method: 'PATCH', body: { privacy_level } }), t('projects.privacySaved'))
const privacyLevels = computed(() => [
  { label: t('projects.privacyStrict'), value: 'strict' },
  { label: t('projects.privacyIdentified'), value: 'identified' },
])
const saveInterval = (p: Project, escalation_interval_minutes: number) => run(() => api(`/api/projects/${p.id}`, { method: 'PATCH', body: { escalation_interval_minutes } }), t('projects.escalationSaved'))
const intervals = [1, 3, 5, 10, 15, 30, 60].map((value) => ({ value, label: t('projects.escalationMinutes', { n: value }) }))
const archive = (p: Project, archived: boolean) => run(() => api(`/api/projects/${p.id}`, { method: 'PATCH', body: { archived } }), archived ? t('projects.archived') : t('projects.reactivated'))
const addKey = (p: Project) => run(() => api(`/api/projects/${p.id}/keys`, { body: { label: `Key ${new Date().toLocaleDateString(intl)}` } }), t('projects.keyCreated'))
async function revoke() {
  const c = confirmKey.value!
  await run(() => api(`/api/projects/${c.project}/keys/${c.id}`, { method: 'DELETE' }), t('projects.keyRevoked'))
  confirmKey.value = null
}
const sorted = computed(() => [...projects.value].sort((a, b) => a.id - b.id))
const projectKeys = (p: Project) => keys.value.filter((k) => k.project_id === p.id)
const activeKey = (p: Project) => projectKeys(p).find((k) => !k.revoked_at)?.key
const origin = location.origin
const dsn = (p: Project, key: string) => `${location.protocol}//${key}@${location.host}/${p.id}`
const slugFromName = () => { if (!form.slug) form.slug = form.name.toLowerCase().normalize('NFKD').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 63) }
</script>

<template>
  <div class="space-y-6">
    <div class="flex items-center justify-between">
      <div>
        <h2 class="text-lg font-semibold">{{ t('settings.projects') }}</h2>
        <p class="text-sm text-muted">{{ t('projects.intro') }}</p>
      </div>
      <UButton v-if="can('admin')" :label="t('projects.new')" icon="i-lucide-plus" @click="createOpen = true" />
    </div>

    <UAlert v-if="newKey" color="success" variant="subtle" icon="i-lucide-key-round" :title="t('projects.createdNamed', { name: newKey.name })" :close="true" @update:open="newKey = null">
      <template #description>
        <p class="mb-2">{{ t('projects.endpointLater') }}</p>
        <CopyCode :code="`${origin}/r/${newKey.key}`" />
      </template>
    </UAlert>

    <UCard v-for="p in sorted" :key="p.id" :ui="{ body: 'space-y-5' }" :class="p.archived_at && 'opacity-70'">
      <template #header>
        <div class="flex flex-wrap items-center gap-2">
          <h3 class="font-semibold">{{ p.name }}</h3>
          <code class="mono text-muted">{{ p.slug }}</code>
          <UBadge v-if="p.archived_at" :label="t('projects.archived')" color="neutral" variant="subtle" size="sm" />
          <UButton v-if="can('admin')" :label="p.archived_at ? t('projects.reactivate') : t('projects.archive')" color="neutral" variant="ghost" size="xs" class="ml-auto" @click="archive(p, !p.archived_at)" />
        </div>
      </template>

      <UFormField :label="t('projects.allowedHosts')" :help="t('projects.allowedHostsHelp')">
        <UInputTags
          :model-value="p.allowed_hosts" :disabled="!can('admin')" placeholder="shop.example.com" class="w-full"
          @update:model-value="(v: string[]) => saveHosts(p, v)"
        />
      </UFormField>

      <UFormField :label="t('projects.sensitivePaths')" :help="t('projects.sensitivePathsHelp')">
        <UInputTags
          :model-value="p.sensitive_paths" :disabled="!can('admin')" placeholder="checkout" class="w-full"
          @update:model-value="(v: string[]) => savePaths(p, v)"
        />
      </UFormField>

      <UFormField :label="t('projects.escalationInterval')" :help="t('projects.escalationHelp')">
        <USelect
          :model-value="p.escalation_interval_minutes" :items="intervals" :disabled="!can('admin')" class="w-60"
          @update:model-value="(v: number) => saveInterval(p, v)"
        />
      </UFormField>

      <UFormField :label="t('projects.privacyLevel')" :help="t('projects.privacyHelp')">
        <USelect
          :model-value="p.privacy_level" :items="privacyLevels" :disabled="!can('admin')" class="w-60"
          @update:model-value="(v: string) => savePrivacy(p, v)"
        />
      </UFormField>

      <template v-if="can('admin')">
        <div>
          <div class="mb-2 flex items-center justify-between">
            <p class="text-sm font-medium">{{ t('projects.ingestKeys') }}</p>
            <UButton :label="t('projects.createKey')" icon="i-lucide-plus" size="xs" color="neutral" variant="outline" :loading="busy" @click="addKey(p)" />
          </div>
          <ul class="divide-y divide-default rounded-md border border-default">
            <li v-for="k in projectKeys(p)" :key="k.id" class="flex flex-wrap items-center gap-3 px-3 py-2 text-sm">
              <code class="mono" :class="k.revoked_at && 'line-through text-muted'">{{ k.key.slice(0, 8) }}…</code>
              <span class="text-muted">{{ k.label ?? '' }}</span>
              <span class="text-xs text-dimmed">{{ k.revoked_at ? t('projects.revokedAgo', { ago: ago(k.revoked_at) }) : t('projects.createdAgo', { ago: ago(k.created_at) }) }}</span>
              <UButton v-if="!k.revoked_at" :label="t('projects.revoke')" color="error" variant="ghost" size="xs" class="ml-auto" @click="confirmKey = { project: p.id, id: k.id }" />
            </li>
          </ul>
          <p class="mt-1 text-xs text-muted">{{ t('projects.rotateHint') }}</p>
        </div>

        <div v-if="activeKey(p)">
          <p class="mb-1 text-sm font-medium">{{ t('projects.dsn') }}</p>
          <CopyCode :code="dsn(p, activeKey(p)!)" :label="t('projects.dsn')" />
          <p class="mt-1 text-xs text-muted">{{ t('projects.dsnHelp', { id: p.id }) }}</p>
        </div>

        <UCollapsible v-if="activeKey(p)">
          <UButton :label="t('projects.integration')" icon="i-lucide-code" color="neutral" variant="soft" trailing-icon="i-lucide-chevron-down" size="sm" />
          <template #content><div class="pt-4"><CspSnippet :ingest-key="activeKey(p)!" /></div></template>
        </UCollapsible>
      </template>
    </UCard>

    <UModal v-model:open="createOpen" :title="t('projects.new')">
      <template #body>
        <form id="new-project" class="space-y-4" @submit.prevent="create">
          <UFormField :label="t('common.name')" required><UInput v-model="form.name" class="w-full" autofocus maxlength="120" @blur="slugFromName" /></UFormField>
          <UFormField :label="t('projects.slug')" required :help="t('projects.slugHelp')"><UInput v-model="form.slug" class="mono w-full" maxlength="63" /></UFormField>
          <UFormField :label="t('projects.allowedHosts')" :help="t('projects.allowedHostsLater')"><UInputTags v-model="form.hosts" placeholder="shop.example.com" class="w-full" /></UFormField>
        </form>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="createOpen = false" />
          <UButton :label="t('common.create')" type="submit" form="new-project" :loading="busy" :disabled="!form.name || !form.slug" />
        </div>
      </template>
    </UModal>

    <UModal :open="!!confirmKey" :title="t('projects.revokeTitle')" :description="t('projects.revokeText')" @update:open="(o: boolean) => !o && (confirmKey = null)">
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="confirmKey = null" />
          <UButton :label="t('projects.revoke')" color="error" :loading="busy" @click="revoke" />
        </div>
      </template>
    </UModal>
  </div>
</template>
