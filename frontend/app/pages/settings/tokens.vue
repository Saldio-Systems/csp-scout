<script setup lang="ts">
import type { ApiToken } from '~/utils/types'

const can = useCan()
if (!can('analyst')) navigateTo(useScopedLink()('/settings/projects'))
const projects = useProjectList()
const toast = useToast()
const tokens = ref<ApiToken[]>([])
const busy = ref(false)
const createOpen = ref(false)
const SCOPES = [
  { value: 'uploads:write', label: 'uploads:write', description: t('tokens.scopeUploads') },
  { value: 'releases:write', label: 'releases:write', description: t('tokens.scopeReleases') },
]
const empty = () => ({ name: '', projects: [] as number[], scopes: ['uploads:write'] })
const form = reactive(empty())
const created = ref<{ name: string; token: string; slug: string; scopes: string[] } | null>(null)
const confirm = ref<ApiToken | null>(null)

async function load() {
  tokens.value = await api<ApiToken[]>('/api/tokens').catch((e) => {
    toast.add({ title: t('common.failed'), description: errorMessage(e), color: 'error' })
    return []
  })
}
onMounted(load)

const projectItems = computed(() => projects.value.filter((p) => !p.archived_at).map((p) => ({ label: p.name, value: p.id })))
const slug = (id: number) => projects.value.find((p) => p.id === id)?.slug ?? `#${id}`

async function create() {
  busy.value = true
  try {
    const r = await api<{ token: string }>('/api/tokens', { body: { name: form.name, projects: form.projects, scopes: form.scopes } })
    created.value = { name: form.name, token: r.token, slug: slug(form.projects[0]!), scopes: form.scopes }
    createOpen.value = false
    Object.assign(form, empty())
    toast.add({ title: t('tokens.created'), color: 'success', icon: 'i-lucide-check' })
    await load()
  } catch (e) {
    toast.add({ title: t('common.failed'), description: errorMessage(e), color: 'error' })
  } finally {
    busy.value = false
  }
}

async function revoke() {
  busy.value = true
  try {
    await api(`/api/tokens/${confirm.value!.id}`, { method: 'DELETE' })
    toast.add({ title: t('tokens.revoked'), color: 'success', icon: 'i-lucide-check' })
    confirm.value = null
    await load()
  } catch (e) {
    toast.add({ title: t('common.failed'), description: errorMessage(e), color: 'error' })
  } finally {
    busy.value = false
  }
}

const usage = (c: { token: string; slug: string; scopes: string[] }) => [
  `export SENTRY_URL=${location.origin}`,
  `export SENTRY_AUTH_TOKEN=${c.token}`,
  'export SENTRY_ORG=default',
  `export SENTRY_PROJECT=${c.slug}`,
  ...(c.scopes.includes('uploads:write') ? ['npx @sentry/cli sourcemaps inject ./dist', 'npx @sentry/cli sourcemaps upload ./dist'] : []),
  ...(c.scopes.includes('releases:write') ? ['npx @sentry/cli releases set-commits "$RELEASE" --local'] : []),
].join('\n')
</script>

<template>
  <div class="space-y-6">
    <div class="flex items-center justify-between gap-4">
      <div>
        <h2 class="text-lg font-semibold">{{ t('settings.tokens') }}</h2>
        <p class="text-sm text-muted">{{ t('tokens.intro') }}</p>
      </div>
      <UButton :label="t('tokens.new')" icon="i-lucide-plus" @click="createOpen = true" />
    </div>

    <UAlert v-if="created" color="success" variant="subtle" icon="i-lucide-key-round" :title="t('tokens.createdNamed', { name: created.name })" :close="true" @update:open="created = null">
      <template #description>
        <p class="mb-2">{{ t('tokens.showOnce') }}</p>
        <CopyCode :code="created.token" />
        <p class="mb-2 mt-4">{{ t('tokens.usage') }}</p>
        <CopyCode :code="usage(created)" />
        <p v-if="created.scopes.includes('releases:write')" class="mt-2">{{ t('tokens.usageRelease') }}</p>
      </template>
    </UAlert>

    <p v-if="!tokens.length" class="text-sm text-muted">{{ t('tokens.empty') }}</p>
    <ul v-else class="divide-y divide-default rounded-md border border-default">
      <li v-for="tk in tokens" :key="tk.id" class="flex flex-wrap items-center gap-3 px-3 py-2 text-sm">
        <span class="font-medium" :class="tk.revoked_at && 'line-through text-muted'">{{ tk.name }}</span>
        <UBadge v-for="p in tk.projects" :key="p" :label="slug(p)" color="neutral" variant="subtle" size="sm" class="mono" />
        <code class="mono text-xs text-dimmed">{{ tk.scopes.join(' ') }}</code>
        <span class="text-xs text-dimmed">
          {{ tk.revoked_at ? t('projects.revokedAgo', { ago: ago(tk.revoked_at) }) : t('projects.createdAgo', { ago: ago(tk.created_at) }) }}
          <template v-if="tk.created_by"> {{ t('tokens.createdBy', { user: tk.created_by }) }}</template>
          · {{ tk.last_used_at ? t('tokens.lastUsed', { ago: ago(tk.last_used_at) }) : t('tokens.neverUsed') }}
        </span>
        <UButton v-if="!tk.revoked_at" :label="t('projects.revoke')" color="error" variant="ghost" size="xs" class="ml-auto" @click="confirm = tk" />
      </li>
    </ul>

    <UModal v-model:open="createOpen" :title="t('tokens.new')">
      <template #body>
        <form id="new-token" class="space-y-4" @submit.prevent="create">
          <UFormField :label="t('common.name')" required><UInput v-model="form.name" class="w-full" autofocus maxlength="120" placeholder="CI shop" /></UFormField>
          <UFormField :label="t('tokens.projects')" required>
            <USelectMenu v-model="form.projects" :items="projectItems" value-key="value" multiple class="w-full" />
          </UFormField>
          <UCheckboxGroup v-model="form.scopes" :legend="t('tokens.scopes')" :items="SCOPES" />
        </form>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="createOpen = false" />
          <UButton :label="t('common.create')" type="submit" form="new-token" :loading="busy" :disabled="!form.name.trim() || !form.projects.length || !form.scopes.length" />
        </div>
      </template>
    </UModal>

    <UModal :open="!!confirm" :title="t('tokens.revokeTitle')" :description="t('tokens.revokeText')" @update:open="(o: boolean) => !o && (confirm = null)">
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="confirm = null" />
          <UButton :label="t('projects.revoke')" color="error" :loading="busy" @click="revoke" />
        </div>
      </template>
    </UModal>
  </div>
</template>
