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
    toast.add({ title: 'Fehlgeschlagen', description: errorMessage(e), color: 'error' })
    return false
  } finally {
    busy.value = false
  }
}

async function create() {
  let key = ''
  const ok = await run(async () => {
    key = (await api<{ key: string }>('/api/projects', { body: { slug: form.slug, name: form.name, allowed_hosts: form.hosts } })).key
  }, 'Projekt angelegt')
  if (ok) {
    newKey.value = { name: form.name, key }
    createOpen.value = false
    Object.assign(form, { slug: '', name: '', hosts: [] })
  }
}
const saveHosts = (p: Project, hosts: string[]) => run(() => api(`/api/projects/${p.id}`, { method: 'PATCH', body: { allowed_hosts: hosts } }), 'Erlaubte Hosts gespeichert')
const archive = (p: Project, archived: boolean) => run(() => api(`/api/projects/${p.id}`, { method: 'PATCH', body: { archived } }), archived ? 'Archiviert' : 'Reaktiviert')
const addKey = (p: Project) => run(() => api(`/api/projects/${p.id}/keys`, { body: { label: `Key ${new Date().toLocaleDateString('de-CH')}` } }), 'Neuer Key erstellt')
async function revoke() {
  const c = confirmKey.value!
  await run(() => api(`/api/projects/${c.project}/keys/${c.id}`, { method: 'DELETE' }), 'Key widerrufen')
  confirmKey.value = null
}
const sorted = computed(() => [...projects.value].sort((a, b) => a.id - b.id))
const projectKeys = (p: Project) => keys.value.filter((k) => k.project_id === p.id)
const activeKey = (p: Project) => projectKeys(p).find((k) => !k.revoked_at)?.key
const origin = location.origin
const slugFromName = () => { if (!form.slug) form.slug = form.name.toLowerCase().normalize('NFKD').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 63) }
</script>

<template>
  <div class="space-y-6">
    <div class="flex items-center justify-between">
      <div>
        <h2 class="text-lg font-semibold">Projekte</h2>
        <p class="text-sm text-muted">Ein Projekt pro Website oder Anwendung. Jedes hat eigene Report-Endpunkte.</p>
      </div>
      <UButton v-if="can('admin')" label="Neues Projekt" icon="i-lucide-plus" @click="createOpen = true" />
    </div>

    <UAlert v-if="newKey" color="success" variant="subtle" icon="i-lucide-key-round" :title="`Projekt „${newKey.name}“ angelegt`" :close="true" @update:open="newKey = null">
      <template #description>
        <p class="mb-2">Report-Endpunkt (auch später unter dem Projekt sichtbar):</p>
        <CopyCode :code="`${origin}/r/${newKey.key}`" />
      </template>
    </UAlert>

    <UCard v-for="p in sorted" :key="p.id" :ui="{ body: 'space-y-5' }" :class="p.archived_at && 'opacity-70'">
      <template #header>
        <div class="flex flex-wrap items-center gap-2">
          <h3 class="font-semibold">{{ p.name }}</h3>
          <code class="mono text-muted">{{ p.slug }}</code>
          <UBadge v-if="p.archived_at" label="Archiviert" color="neutral" variant="subtle" size="sm" />
          <UButton v-if="can('admin')" :label="p.archived_at ? 'Reaktivieren' : 'Archivieren'" color="neutral" variant="ghost" size="xs" class="ml-auto" @click="archive(p, !p.archived_at)" />
        </div>
      </template>

      <UFormField label="Erlaubte Seiten-Hosts" help="Reports von anderen Seiten werden abgewiesen. Leer: alle erlaubt. Wildcard: *.example.com">
        <UInputTags
          :model-value="p.allowed_hosts" :disabled="!can('admin')" placeholder="shop.example.com" class="w-full"
          @update:model-value="(v: string[]) => saveHosts(p, v)"
        />
      </UFormField>

      <template v-if="can('admin')">
        <div>
          <div class="mb-2 flex items-center justify-between">
            <p class="text-sm font-medium">Ingest-Keys</p>
            <UButton label="Key erzeugen" icon="i-lucide-plus" size="xs" color="neutral" variant="outline" :loading="busy" @click="addKey(p)" />
          </div>
          <ul class="divide-y divide-default rounded-md border border-default">
            <li v-for="k in projectKeys(p)" :key="k.id" class="flex flex-wrap items-center gap-3 px-3 py-2 text-sm">
              <code class="mono" :class="k.revoked_at && 'line-through text-muted'">{{ k.key.slice(0, 8) }}…</code>
              <span class="text-muted">{{ k.label ?? '' }}</span>
              <span class="text-xs text-dimmed">{{ k.revoked_at ? `widerrufen ${ago(k.revoked_at)}` : `erstellt ${ago(k.created_at)}` }}</span>
              <UButton v-if="!k.revoked_at" label="Widerrufen" color="error" variant="ghost" size="xs" class="ml-auto" @click="confirmKey = { project: p.id, id: k.id }" />
            </li>
          </ul>
          <p class="mt-1 text-xs text-muted">Rotieren: neuen Key erzeugen, in der Website eintragen, dann den alten widerrufen.</p>
        </div>

        <UCollapsible v-if="activeKey(p)">
          <UButton label="Integration (Header-Snippets)" icon="i-lucide-code" color="neutral" variant="soft" trailing-icon="i-lucide-chevron-down" size="sm" />
          <template #content><div class="pt-4"><CspSnippet :ingest-key="activeKey(p)!" /></div></template>
        </UCollapsible>
      </template>
    </UCard>

    <UModal v-model:open="createOpen" title="Neues Projekt">
      <template #body>
        <form id="new-project" class="space-y-4" @submit.prevent="create">
          <UFormField label="Name" required><UInput v-model="form.name" class="w-full" autofocus maxlength="120" @blur="slugFromName" /></UFormField>
          <UFormField label="Kurzname (Slug)" required help="a–z, 0–9 und Bindestrich"><UInput v-model="form.slug" class="mono w-full" maxlength="63" /></UFormField>
          <UFormField label="Erlaubte Seiten-Hosts" help="optional, später änderbar"><UInputTags v-model="form.hosts" placeholder="shop.example.com" class="w-full" /></UFormField>
        </form>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton label="Abbrechen" color="neutral" variant="ghost" @click="createOpen = false" />
          <UButton label="Anlegen" type="submit" form="new-project" :loading="busy" :disabled="!form.name || !form.slug" />
        </div>
      </template>
    </UModal>

    <UModal :open="!!confirmKey" title="Key widerrufen?" description="Websites, die diesen Key noch verwenden, können keine Reports mehr senden. Das lässt sich nicht rückgängig machen." @update:open="(o: boolean) => !o && (confirmKey = null)">
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton label="Abbrechen" color="neutral" variant="ghost" @click="confirmKey = null" />
          <UButton label="Widerrufen" color="error" :loading="busy" @click="revoke" />
        </div>
      </template>
    </UModal>
  </div>
</template>
