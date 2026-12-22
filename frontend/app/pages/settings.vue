<script setup lang="ts">
useHead({ title: `${t('nav.settings')} · CSPScout` })
const can = useCan()
const link = useScopedLink()
const links = computed(() => [
  { label: t('settings.projects'), icon: 'i-lucide-folder-key', to: link('/settings/projects') },
  { label: t('settings.alerts'), icon: 'i-lucide-bell-ring', to: link('/settings/alerts') },
  { label: t('settings.ownership'), icon: 'i-lucide-user-check', to: link('/settings/ownership') },
  ...(can('analyst') ? [{ label: t('settings.tokens'), icon: 'i-lucide-key-round', to: link('/settings/tokens') }] : []),
  ...(can('admin') ? [
    { label: t('settings.integrations'), icon: 'i-lucide-plug', to: link('/settings/integrations') },
    { label: t('nav.users'), icon: 'i-lucide-users', to: link('/settings/users') },
    { label: t('settings.serviceAccounts'), icon: 'i-lucide-server-cog', to: link('/settings/service-accounts') },
    { label: t('settings.general'), icon: 'i-lucide-sliders-horizontal', to: link('/settings/general') },
    { label: t('nav.auditLog'), icon: 'i-lucide-scroll-text', to: link('/settings/audit') },
  ] : []),
])
</script>

<template>
  <UDashboardPanel id="settings" :ui="{ body: 'lg:py-8' }">
    <template #header>
      <UDashboardNavbar :title="t('nav.settings')">
        <template #leading><UDashboardSidebarCollapse /></template>
      </UDashboardNavbar>
      <UDashboardToolbar>
        <UNavigationMenu :items="links" highlight class="-mx-1 flex-1" />
      </UDashboardToolbar>
    </template>
    <template #body>
      <div class="mx-auto w-full max-w-4xl">
        <NuxtPage />
      </div>
    </template>
  </UDashboardPanel>
</template>
