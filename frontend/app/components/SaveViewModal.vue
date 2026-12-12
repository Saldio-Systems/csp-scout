<script setup lang="ts">
const props = defineProps<{ page: string }>()
const open = defineModel<boolean>('open', { default: false })
const { state } = useScope()
const toast = useToast()
const name = ref('')
const shared = ref(false)
const saving = ref(false)

async function save() {
  saving.value = true
  try {
    const s = state.value
    await api('/api/views', {
      body: {
        name: name.value, project_id: s.project, shared: shared.value,
        definition: { filter: s.conds, range: s.range, from: s.from, to: s.to, noise: s.noise, page: props.page },
      },
    })
    await loadViews()
    toast.add({ title: 'View gespeichert', description: name.value, color: 'success', icon: 'i-lucide-bookmark-check' })
    open.value = false
    name.value = ''
  } catch (e) {
    toast.add({ title: 'Speichern fehlgeschlagen', description: errorMessage(e), color: 'error' })
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <UModal v-model:open="open" title="View speichern" description="Filter und Zeitraum unter einem Namen ablegen.">
    <template #body>
      <form id="save-view" class="space-y-4" @submit.prevent="save">
        <UFormField label="Name" required>
          <UInput v-model="name" placeholder="z. B. Checkout: fremde Skripte" class="w-full" autofocus maxlength="120" />
        </UFormField>
        <USwitch v-model="shared" label="Mit dem Team teilen" description="Alle Benutzer sehen und laden diese View." />
      </form>
    </template>
    <template #footer>
      <div class="flex w-full justify-end gap-2">
        <UButton label="Abbrechen" color="neutral" variant="ghost" @click="open = false" />
        <UButton label="Speichern" type="submit" form="save-view" :loading="saving" :disabled="!name.trim()" />
      </div>
    </template>
  </UModal>
</template>
