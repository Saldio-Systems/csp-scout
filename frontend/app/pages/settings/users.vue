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
  { label: t('role.viewer'), value: 'viewer', description: t('users.viewerHint') },
  { label: t('role.analyst'), value: 'analyst', description: t('users.analystHint') },
  { label: t('role.admin'), value: 'admin', description: t('users.adminHint') },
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
    toast.add({ title: t('common.failed'), description: errorMessage(e), color: 'error' })
  } finally {
    busy.value = false
  }
}
const create = () => act(async () => {
  const r = await api<{ temporary_password: string }>('/api/users', { body: { ...form, username: form.username.trim().toLowerCase() } })
  secret.value = { title: t('users.created', { name: form.username }), password: r.temporary_password }
  createOpen.value = false
  form.username = ''
})
const reset = (u: User) => act(async () => {
  const r = await api<{ temporary_password: string }>(`/api/users/${u.id}/reset-password`, { method: 'POST' })
  secret.value = { title: t('users.passwordReset', { name: u.username }), password: r.temporary_password }
})

const columns: TableColumn<User>[] = [
  {
    accessorKey: 'username', header: t('users.user'),
    cell: ({ row }) => h('div', { class: 'flex items-center gap-2' }, [
      h('span', { class: 'font-medium' }, row.original.username),
      row.original.id === me.value?.id ? h(UBadge, { label: t('users.you'), size: 'sm', variant: 'subtle' }) : null,
      row.original.disabled_at ? h(UBadge, { label: t('users.disabled'), size: 'sm', color: 'neutral', variant: 'subtle' }) : null,
      row.original.must_change_password && !row.original.disabled_at ? h(UBadge, { label: t('users.tempPassword'), size: 'sm', color: 'warning', variant: 'subtle' }) : null,
    ]),
  },
  {
    accessorKey: 'role', header: t('users.role'),
    cell: ({ row }) => h(USelect, {
      modelValue: row.original.role, items: ROLES, size: 'sm', class: 'w-36', disabled: row.original.id === me.value?.id,
      'aria-label': t('users.roleOf', { name: row.original.username }),
      'onUpdate:modelValue': (role: Role) => act(() => api(`/api/users/${row.original.id}`, { method: 'PATCH', body: { role } }), t('users.roleChanged')),
    }),
  },
  { accessorKey: 'last_login_at', header: t('users.lastLogin'), cell: ({ row }) => h('span', { class: 'text-muted' }, ago(row.original.last_login_at)) },
  {
    id: 'actions', header: '',
    cell: ({ row }) => row.original.id === me.value?.id ? null : h('div', { class: 'flex justify-end' }, h(UDropdownMenu, {
      content: { align: 'end' },
      items: [
        { label: t('users.resetPassword'), icon: 'i-lucide-key-round', onSelect: () => reset(row.original) },
        {
          label: row.original.disabled_at ? t('users.enable') : t('users.disable'), icon: row.original.disabled_at ? 'i-lucide-user-check' : 'i-lucide-user-x',
          color: row.original.disabled_at ? undefined : 'error',
          onSelect: () => act(() => api(`/api/users/${row.original.id}`, { method: 'PATCH', body: { disabled: !row.original.disabled_at } }), row.original.disabled_at ? t('users.enabled') : t('users.disabledDone')),
        },
      ],
    }, () => h(UButton, { icon: 'i-lucide-ellipsis-vertical', color: 'neutral', variant: 'ghost', size: 'sm', 'aria-label': t('users.actionsFor', { name: row.original.username }) }))),
  },
]
</script>

<template>
  <div class="space-y-6">
    <div class="flex items-center justify-between">
      <div>
        <h2 class="text-lg font-semibold">{{ t('nav.users') }}</h2>
        <p class="text-sm text-muted">{{ t('users.intro') }}</p>
      </div>
      <UButton :label="t('users.create')" icon="i-lucide-user-plus" @click="createOpen = true" />
    </div>
    <UAlert v-if="error" color="error" variant="subtle" :title="error" />
    <UAlert v-if="secret" color="warning" variant="subtle" icon="i-lucide-key-round" :title="secret.title" :close="true" @update:open="secret = null">
      <template #description>
        <p class="mb-2">{{ t('users.tempShownOnce') }}</p>
        <CopyCode :code="secret.password" :label="t('users.tempPassword')" />
      </template>
    </UAlert>
    <UTable :data="users" :columns="columns" class="rounded-lg border border-default" />

    <UModal v-model:open="createOpen" :title="t('users.create')">
      <template #body>
        <form id="new-user" class="space-y-4" @submit.prevent="create">
          <UFormField :label="t('login.username')" required :help="t('users.usernameHelp')">
            <UInput v-model="form.username" class="w-full" autofocus maxlength="64" autocapitalize="none" spellcheck="false" />
          </UFormField>
          <UFormField :label="t('users.role')"><URadioGroup v-model="form.role" :items="ROLES" /></UFormField>
        </form>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="createOpen = false" />
          <UButton :label="t('common.create')" type="submit" form="new-user" :loading="busy" :disabled="!/^[a-z0-9._-]{1,64}$/.test(form.username.trim().toLowerCase())" />
        </div>
      </template>
    </UModal>
  </div>
</template>
