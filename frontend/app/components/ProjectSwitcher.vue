<script setup lang="ts">
import type { DropdownMenuItem } from '@nuxt/ui'

defineProps<{ collapsed?: boolean }>()
const projects = useProjectList()
const { state } = useScope()
const can = useCan()

const current = computed(() => projects.value.find((p) => p.id === state.value.project))
const items = computed<DropdownMenuItem[][]>(() => [
  projects.value.filter((p) => !p.archived_at).map((p) => ({
    label: p.name,
    icon: 'i-lucide-folder',
    checked: p.id === state.value.project,
    type: 'checkbox' as const,
    onSelect: () => {
      state.value = { ...state.value, project: p.id, conds: [] }
    },
  })),
  can('admin') ? [{ label: t('project.manage'), icon: 'i-lucide-settings', to: useScopedLink()('/settings/projects') }] : [],
])
</script>

<template>
  <UDropdownMenu :items="items" :content="{ align: 'start' }" :ui="{ content: collapsed ? 'w-48' : 'w-(--reka-dropdown-menu-trigger-width)' }">
    <UButton
      :label="collapsed ? undefined : current?.name ?? t('project.choose')"
      :icon="collapsed ? 'i-lucide-folder' : undefined"
      :trailing-icon="collapsed ? undefined : 'i-lucide-chevrons-up-down'"
      color="neutral" variant="ghost" block :square="collapsed"
      class="data-[state=open]:bg-elevated" :class="[!collapsed && 'py-2']"
      :aria-label="t('project.switch')"
    />
  </UDropdownMenu>
</template>
