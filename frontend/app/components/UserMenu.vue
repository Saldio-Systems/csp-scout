<script setup lang="ts">
import type { DropdownMenuItem } from '@nuxt/ui'

defineProps<{ collapsed?: boolean }>()
const me = useMe()
const mode = useColorMode()
const ROLE = { viewer: 'Betrachter', analyst: 'Analyst', admin: 'Admin' }

const items = computed<DropdownMenuItem[][]>(() => [
  [{ type: 'label', label: me.value?.username, description: me.value ? ROLE[me.value.role] : '' }],
  [
    {
      label: mode.value === 'dark' ? 'Helles Design' : 'Dunkles Design',
      icon: mode.value === 'dark' ? 'i-lucide-sun' : 'i-lucide-moon',
      onSelect: (e: Event) => {
        e.preventDefault()
        mode.preference = mode.value === 'dark' ? 'light' : 'dark'
      },
    },
    { label: 'Passwort ändern', icon: 'i-lucide-key-round', to: '/change-password' },
  ],
  [{ label: 'Abmelden', icon: 'i-lucide-log-out', onSelect: () => logout() }],
])
</script>

<template>
  <UDropdownMenu :items="items" :content="{ align: 'center', collisionPadding: 12 }" :ui="{ content: collapsed ? 'w-48' : 'w-(--reka-dropdown-menu-trigger-width)' }">
    <UButton
      :avatar="{ text: me?.username.slice(0, 2).toUpperCase(), size: 'xs' }"
      :label="collapsed ? undefined : me?.username"
      :trailing-icon="collapsed ? undefined : 'i-lucide-chevrons-up-down'"
      color="neutral" variant="ghost" block :square="collapsed" class="data-[state=open]:bg-elevated"
      aria-label="Benutzermenü"
    />
  </UDropdownMenu>
</template>
