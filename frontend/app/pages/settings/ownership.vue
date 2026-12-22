<script setup lang="ts">
import type { Assignee, Ownership } from '~/utils/types'

const { state } = useScope()
const can = useCan()
const toast = useToast()
const project = computed(() => state.value.project)
const people = ref<Assignee[]>([])
const saved = ref<Ownership>()
const form = reactive({ rules: '', codeowners: '', owners: {} as Record<string, number> })
const error = ref<string>()
const busy = ref(false)

async function load() {
  const id = project.value
  if (!id) return
  try {
    const [o, users] = await Promise.all([api<Ownership>(`/api/projects/${id}/ownership`), api<Assignee[]>('/api/issues/assignees')])
    if (id !== project.value) return
    saved.value = o
    people.value = users
    Object.assign(form, { rules: o.rules, codeowners: o.codeowners, owners: { ...o.owners } })
    error.value = undefined
  } catch (e) {
    // Never show the rules of the project before: saving would copy them.
    saved.value = undefined
    error.value = errorMessage(e)
  }
}
watch(project, load, { immediate: true })

async function save() {
  busy.value = true
  try {
    await api(`/api/projects/${project.value}/ownership`, { method: 'PUT', body: form })
    toast.add({ title: t('ownership.saved'), color: 'success', icon: 'i-lucide-check' })
    await load()
  } catch (e) {
    toast.add({ title: t('common.failed'), description: errorMessage(e), color: 'error' })
  } finally {
    busy.value = false
  }
}

// -1 stands for "nobody": a select item cannot hold null.
const items = (name: string) => {
  const id = form.owners[name]
  return [
    { label: t('issue.unassigned'), value: -1 },
    ...people.value.map((p) => ({ label: p.username, value: p.id })),
    // A disabled user is not in the list but may still be chosen.
    ...(id && !people.value.some((p) => p.id === id) ? [{ label: `#${id}`, value: id }] : []),
  ]
}
function choose(name: string, id: number) {
  if (id === -1) delete form.owners[name]
  else form.owners[name] = id
}
const unmapped = computed(() => saved.value?.names.filter((n) => !form.owners[n]).length ?? 0)
</script>

<template>
  <div class="space-y-6">
    <div>
      <h2 class="text-lg font-semibold">{{ t('settings.ownership') }}</h2>
      <p class="text-sm text-muted">{{ t('ownership.intro') }}</p>
    </div>

    <UAlert v-if="error" color="error" variant="subtle" :title="error" />
    <UAlert v-else-if="!can('analyst')" color="neutral" variant="subtle" icon="i-lucide-eye" :title="t('ownership.readOnly')" />

    <form v-if="saved" id="ownership" class="space-y-5" @submit.prevent="save">
      <UFormField :label="t('ownership.rules')" :help="t('ownership.rulesHelp')">
        <UTextarea
          v-model="form.rules" name="rules" :rows="8" :disabled="!can('analyst')" class="w-full" :ui="{ base: 'mono' }" spellcheck="false"
          placeholder="path:src/checkout/* anna&#10;url:*/account/* ben"
        />
      </UFormField>
      <UFormField :label="t('ownership.codeowners')" :help="t('ownership.codeownersHelp')">
        <UTextarea
          v-model="form.codeowners" name="codeowners" :rows="8" :disabled="!can('analyst')" class="w-full" :ui="{ base: 'mono' }" spellcheck="false"
          placeholder="/src/checkout/ @org/payments"
        />
      </UFormField>
      <UAlert
        v-if="saved.ignored_lines.length" color="warning" variant="subtle" icon="i-lucide-triangle-alert"
        :title="t('ownership.ignored', { lines: saved.ignored_lines.join(', ') })"
      />
      <section v-if="saved.names.length">
        <div class="flex items-center gap-2">
          <h3 class="text-sm font-medium">{{ t('ownership.names') }}</h3>
          <UBadge v-if="unmapped" :label="t('ownership.unmapped', { n: unmapped })" color="warning" variant="subtle" size="sm" />
        </div>
        <p class="mb-2 text-sm text-muted">{{ t('ownership.namesHelp') }}</p>
        <ul class="divide-y divide-default rounded-md border border-default">
          <li v-for="n in saved.names" :key="n" class="flex flex-wrap items-center justify-between gap-3 px-3 py-2">
            <code class="mono break-all">{{ n }}</code>
            <USelect
              :model-value="form.owners[n] ?? -1" :items="items(n)" :disabled="!can('analyst')" :aria-label="n" class="w-48"
              @update:model-value="(v: number) => choose(n, v)"
            />
          </li>
        </ul>
      </section>
      <div v-if="can('analyst')" class="flex flex-wrap items-center gap-3">
        <UButton type="submit" :label="t('common.save')" icon="i-lucide-check" :loading="busy" />
        <p class="text-sm text-muted">{{ t('ownership.later') }}</p>
      </div>
    </form>
  </div>
</template>
