<script setup lang="ts">
import type { DropdownMenuItem } from '@nuxt/ui'

defineProps<{ collapsed?: boolean }>()
const me = useMe()
const mode = useColorMode()

const items = computed<DropdownMenuItem[][]>(() => [
  [{ type: 'label', label: me.value?.username, description: me.value ? t(`role.${me.value.role}`) : '' }],
  [
    {
      label: mode.value === 'dark' ? t('menu.lightTheme') : t('menu.darkTheme'),
      icon: mode.value === 'dark' ? 'i-lucide-sun' : 'i-lucide-moon',
      onSelect: (e: Event) => {
        e.preventDefault()
        mode.preference = mode.value === 'dark' ? 'light' : 'dark'
      },
    },
    {
      label: t('menu.language'),
      icon: 'i-lucide-languages',
      // Language names stay in their own language, so everyone finds theirs.
      children: [
        { label: 'English', type: 'checkbox', checked: locale === 'en', onSelect: () => setLocale('en') },
        { label: 'Deutsch', type: 'checkbox', checked: locale === 'de', onSelect: () => setLocale('de') },
      ],
    },
    { label: t('menu.changePassword'), icon: 'i-lucide-key-round', to: '/change-password' },
  ],
  [{ label: t('menu.logout'), icon: 'i-lucide-log-out', onSelect: () => logout() }],
])
</script>

<template>
  <UDropdownMenu :items="items" :content="{ align: 'center', collisionPadding: 12 }" :ui="{ content: collapsed ? 'w-48' : 'w-(--reka-dropdown-menu-trigger-width)' }">
    <UButton
      :avatar="{ text: me?.username.slice(0, 2).toUpperCase(), size: 'xs' }"
      :label="collapsed ? undefined : me?.username"
      :trailing-icon="collapsed ? undefined : 'i-lucide-chevrons-up-down'"
      color="neutral" variant="ghost" block :square="collapsed" class="data-[state=open]:bg-elevated"
      :aria-label="t('menu.userMenu')"
    />
  </UDropdownMenu>
</template>
