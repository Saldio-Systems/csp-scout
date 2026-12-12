<script setup lang="ts">
const { state } = useScope()
const can = useCan()
const keys = useProjectKeys()
const key = computed(() => keys.value.find((k) => k.project_id === state.value.project && !k.revoked_at)?.key)
</script>

<template>
  <div class="mx-auto max-w-3xl space-y-6 rounded-lg border border-dashed border-accented p-6 sm:p-8">
    <div class="flex items-start gap-4">
      <div class="rounded-lg bg-primary/10 p-2.5"><UIcon name="i-lucide-radar" class="size-6 text-primary" /></div>
      <div>
        <h2 class="text-lg font-semibold text-highlighted">Noch keine Reports in diesem Projekt</h2>
        <p class="mt-1 text-sm text-muted">
          Senden Sie die CSP-Reports Ihrer Website an CSPScout. Sobald der erste Report eintrifft, erscheint er hier live.
        </p>
      </div>
    </div>
    <CspSnippet v-if="can('admin') && key" :ingest-key="key" />
    <UAlert
      v-else color="neutral" variant="subtle" icon="i-lucide-key-round"
      title="Report-Endpunkt"
      description="Ein Admin findet den Endpunkt mit dem Ingest-Key unter Einstellungen → Projekte."
    />
  </div>
</template>
