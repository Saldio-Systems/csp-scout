<script setup lang="ts">
/** Builds the report endpoint and server snippets for one ingest key. */
const props = defineProps<{ ingestKey: string }>()
const env = ref('prod')
const release = ref('')
const enforce = ref(false)
const policy = ref("default-src 'self'; script-src 'self' 'report-sample'; style-src 'self' 'report-sample'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'")

const endpoint = computed(() => {
  const q = new URLSearchParams()
  if (env.value) q.set('env', env.value)
  if (release.value) q.set('release', release.value)
  const qs = q.toString()
  return `${location.origin}/r/${props.ingestKey}${qs ? `?${qs}` : ''}`
})
const header = computed(() => (enforce.value ? 'Content-Security-Policy' : 'Content-Security-Policy-Report-Only'))
const value = computed(() => `${policy.value.replace(/;\s*$/, '')}; report-uri ${endpoint.value}; report-to cspscout`)
const reporting = computed(() => `cspscout="${endpoint.value}"`)

const tabs = computed(() => [
  { label: t('snippet.httpHeader'), code: `Reporting-Endpoints: ${reporting.value}\n${header.value}: ${value.value}` },
  { label: 'nginx', code: `add_header Reporting-Endpoints '${reporting.value}' always;\nadd_header ${header.value} "${value.value}" always;` },
  { label: 'Apache', code: `Header always set Reporting-Endpoints '${reporting.value}'\nHeader always set ${header.value} "${value.value}"` },
  {
    label: 'Envoy',
    code: `response_headers_to_add:\n  - header: { key: Reporting-Endpoints, value: '${reporting.value}' }\n  - header: { key: ${header.value}, value: "${value.value}" }`,
  },
  {
    label: 'Express',
    code: `app.use((req, res, next) => {\n  res.set('Reporting-Endpoints', '${reporting.value}')\n  res.set('${header.value}', "${value.value}")\n  next()\n})`,
  },
])
</script>

<template>
  <div class="space-y-4">
    <div class="grid gap-3 sm:grid-cols-3">
      <UFormField :label="t('snippet.env')" :hint="t('common.optional')">
        <UInput v-model="env" placeholder="prod" class="w-full" />
      </UFormField>
      <UFormField :label="t('field.release')" :hint="t('common.optional')">
        <UInput v-model="release" :placeholder="t('snippet.releasePlaceholder')" class="w-full" />
      </UFormField>
      <UFormField :label="t('snippet.mode')">
        <USwitch v-model="enforce" :label="enforce ? t('snippet.enforce') : t('snippet.reportOnly')" />
      </UFormField>
    </div>
    <UFormField :label="t('snippet.policy')" :help="t('snippet.policyHelp')">
      <UTextarea v-model="policy" :rows="2" autoresize class="mono w-full" />
    </UFormField>
    <div>
      <p class="mb-1 text-sm font-medium">{{ t('snippet.endpoint') }}</p>
      <CopyCode :code="endpoint" :label="t('snippet.endpoint')" />
    </div>
    <UTabs :items="tabs" variant="link" :ui="{ content: 'pt-3' }">
      <template #content="{ item }">
        <CopyCode :code="item.code" :label="t('snippet.configFor', { name: item.label })" />
      </template>
    </UTabs>
    <p class="text-xs text-muted">
      {{ t('snippet.tagsBefore') }}<code class="mono">?team=shop</code>{{ t('snippet.tagsAfter') }}
    </p>
  </div>
</template>
