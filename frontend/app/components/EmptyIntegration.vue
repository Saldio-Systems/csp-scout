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
        <h2 class="text-lg font-semibold text-highlighted">{{ t('empty.title') }}</h2>
        <p class="mt-1 text-sm text-muted">
          {{ t('empty.text') }}
        </p>
      </div>
    </div>
    <CspSnippet v-if="can('admin') && key" :ingest-key="key" />
    <UAlert
      v-else color="neutral" variant="subtle" icon="i-lucide-key-round"
      :title="t('snippet.endpoint')"
      :description="t('empty.adminHint')"
    />
  </div>
</template>
