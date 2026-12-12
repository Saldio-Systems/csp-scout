<script setup lang="ts">
import type { TableColumn } from '@nuxt/ui'
import type { Role, User } from '~/utils/types'

definePageMeta({ admin: true })
const USelect = resolveComponent('USelect')
const UButton = resolveComponent('UButton')
const UDropdownMenu = resolveComponent('UDropdownMenu')
const UBadge = resolveComponent('UBadge')
const me = useMe()
const toast = useToast()
const users = ref<User[]>([])
const error = ref<string>()
const load = async () => {
  try {
    users.value = await api<User[]>('/api/users')
  } catch (e) {
    error.value = errorMessage(e)
  }
}
onMounted(load)

const ROLES = [
  { label: 'Betrachter', value: 'viewer', description: 'Sieht alles, ändert nichts' },
  { label: 'Analyst', value: 'analyst', description: 'Triage: Status, Kommentare, Views' },
  { label: 'Admin', value: 'admin', description: 'Benutzer, Projekte, Einstellungen' },
]
const secret = ref<{ title: string; password: string } | null>(null)
const createOpen = ref(false)
const form = reactive({ username: '', role: 'viewer' as Role })
const busy = ref(false)

async function act(fn: () => Promise<unknown>, ok?: string) {
  busy.value = true
  try {
    await fn()
    if (ok) toast.add({ title: ok, color: 'success', icon: 'i-lucide-check' })
    await load()
  } catch (e) {
    toast.add({ title: 'Fehlgeschlagen', description: errorMessage(e), color: 'error' })
  } finally {
    busy.value = false
  }
}
const create = () => act(async () => {
  const r = await api<{ temporary_password: string }>('/api/users', { body: { ...form, username: form.username.trim().toLowerCase() } })
  secret.value = { title: `Benutzer ${form.username} angelegt`, password: r.temporary_password }
  createOpen.value = false
  form.username = ''
})
const reset = (u: User) => act(async () => {
  const r = await api<{ temporary_password: string }>(`/api/users/${u.id}/reset-password`, { method: 'POST' })
  secret.value = { title: `Passwort von ${u.username} zurückgesetzt`, password: r.temporary_password }
})

const columns: TableColumn<User>[] = [
  {
    accessorKey: 'username', header: 'Benutzer',
    cell: ({ row }) => h('div', { class: 'flex items-center gap-2' }, [
      h('span', { class: 'font-medium' }, row.original.username),
      row.original.id === me.value?.id ? h(UBadge, { label: 'Sie', size: 'sm', variant: 'subtle' }) : null,
      row.original.disabled_at ? h(UBadge, { label: 'Deaktiviert', size: 'sm', color: 'neutral', variant: 'subtle' }) : null,
      row.original.must_change_password && !row.original.disabled_at ? h(UBadge, { label: 'Startpasswort', size: 'sm', color: 'warning', variant: 'subtle' }) : null,
    ]),
  },
  {
    accessorKey: 'role', header: 'Rolle',
    cell: ({ row }) => h(USelect, {
      modelValue: row.original.role, items: ROLES, size: 'sm', class: 'w-36', disabled: row.original.id === me.value?.id,
      'aria-label': `Rolle von ${row.original.username}`,
      'onUpdate:modelValue': (role: Role) => act(() => api(`/api/users/${row.original.id}`, { method: 'PATCH', body: { role } }), 'Rolle geändert'),
    }),
  },
  { accessorKey: 'last_login_at', header: 'Letzte Anmeldung', cell: ({ row }) => h('span', { class: 'text-muted' }, ago(row.original.last_login_at)) },
  {
    id: 'actions', header: '',
    cell: ({ row }) => row.original.id === me.value?.id ? null : h('div', { class: 'flex justify-end' }, h(UDropdownMenu, {
      content: { align: 'end' },
      items: [
        { label: 'Passwort zurücksetzen', icon: 'i-lucide-key-round', onSelect: () => reset(row.original) },
        {
          label: row.original.disabled_at ? 'Aktivieren' : 'Deaktivieren', icon: row.original.disabled_at ? 'i-lucide-user-check' : 'i-lucide-user-x',
          color: row.original.disabled_at ? undefined : 'error',
          onSelect: () => act(() => api(`/api/users/${row.original.id}`, { method: 'PATCH', body: { disabled: !row.original.disabled_at } }), row.original.disabled_at ? 'Aktiviert' : 'Deaktiviert, Sitzungen beendet'),
        },
      ],
    }, () => h(UButton, { icon: 'i-lucide-ellipsis-vertical', color: 'neutral', variant: 'ghost', size: 'sm', 'aria-label': `Aktionen für ${row.original.username}` }))),
  },
]
</script>

<template>
  <div class="space-y-6">
    <div class="flex items-center justify-between">
      <div>
        <h2 class="text-lg font-semibold">Benutzer</h2>
        <p class="text-sm text-muted">Neue Benutzer erhalten ein einmaliges Startpasswort und legen bei der ersten Anmeldung ein eigenes fest.</p>
      </div>
      <UButton label="Benutzer anlegen" icon="i-lucide-user-plus" @click="createOpen = true" />
    </div>
    <UAlert v-if="error" color="error" variant="subtle" :title="error" />
    <UAlert v-if="secret" color="warning" variant="subtle" icon="i-lucide-key-round" :title="secret.title" :close="true" @update:open="secret = null">
      <template #description>
        <p class="mb-2">Startpasswort, wird nur jetzt angezeigt. Sicher übermitteln:</p>
        <CopyCode :code="secret.password" label="Startpasswort" />
      </template>
    </UAlert>
    <UTable :data="users" :columns="columns" class="rounded-lg border border-default" />

    <UModal v-model:open="createOpen" title="Benutzer anlegen">
      <template #body>
        <form id="new-user" class="space-y-4" @submit.prevent="create">
          <UFormField label="Benutzername" required help="Kleinbuchstaben, Ziffern, . _ -">
            <UInput v-model="form.username" class="w-full" autofocus maxlength="64" autocapitalize="none" spellcheck="false" />
          </UFormField>
          <UFormField label="Rolle"><URadioGroup v-model="form.role" :items="ROLES" /></UFormField>
        </form>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton label="Abbrechen" color="neutral" variant="ghost" @click="createOpen = false" />
          <UButton label="Anlegen" type="submit" form="new-user" :loading="busy" :disabled="!/^[a-z0-9._-]{1,64}$/.test(form.username.trim().toLowerCase())" />
        </div>
      </template>
    </UModal>
  </div>
</template>
