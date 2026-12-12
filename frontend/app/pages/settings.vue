<script setup lang="ts">
useHead({ title: 'Einstellungen · CSPScout' })
const can = useCan()
const link = useScopedLink()
const links = computed(() => [
  { label: 'Projekte', icon: 'i-lucide-folder-key', to: link('/settings/projects') },
  ...(can('admin') ? [
    { label: 'Benutzer', icon: 'i-lucide-users', to: link('/settings/users') },
    { label: 'Allgemein', icon: 'i-lucide-sliders-horizontal', to: link('/settings/general') },
    { label: 'Audit-Log', icon: 'i-lucide-scroll-text', to: link('/settings/audit') },
  ] : []),
])
</script>

<template>
  <UDashboardPanel id="settings" :ui="{ body: 'lg:py-8' }">
    <template #header>
      <UDashboardNavbar title="Einstellungen">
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
