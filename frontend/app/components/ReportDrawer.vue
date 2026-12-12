<script setup lang="ts">
import type { ReportDetail } from '~/utils/types'

const props = defineProps<{ id: number | null }>()
const emit = defineEmits<{ close: [] }>()
const open = computed({ get: () => props.id != null, set: (v) => !v && emit('close') })
const link = useScopedLink()
const { state } = useScope()

const r = ref<ReportDetail>()
const error = ref<string>()
watch(() => props.id, async (id) => {
  r.value = undefined
  error.value = undefined
  if (id == null) return
  try {
    r.value = await api<ReportDetail>(`/api/reports/${id}`)
  } catch (e) {
    error.value = errorMessage(e)
  }
}, { immediate: true })

const rows = computed(() => {
  const x = r.value
  if (!x) return []
  return [
    ['Empfangen', dateTime(x.received_at)],
    ['Directive', x.directive, true],
    ['Blockiert', x.blocked_uri || KIND_LABEL[x.blocked_kind] || x.blocked_kind, true],
    ['Art', KIND_LABEL[x.blocked_kind] ?? x.blocked_kind],
    ['Seite', `${x.document_host}${x.document_path}`, true],
    ['Referrer', x.referrer, true],
    ['Quelle', x.source_file ? `${x.source_file}${x.line_no ? `:${x.line_no}` : ''}${x.column_no ? `:${x.column_no}` : ''}` : '', true],
    ['HTTP-Status', x.status_code],
    ['Browser', `${x.browser_version || x.browser} · ${x.os} · ${x.device}`],
    ['Sprache', x.language],
    ['Umgebung', [x.env, x.release].filter(Boolean).join(' · ')],
    ['Tags', Object.entries(x.tags ?? {}).map(([k, v]) => `${k}=${v}`).join(', ')],
    ['Format', x.format === 'reporting-api' ? `Reporting API${x.age_ms != null ? ` (${(x.age_ms / 1000).toFixed(1)} s verzögert)` : ''}` : 'report-uri (Legacy)'],
    ['Besucher', x.reporter ? `#${x.reporter} (anonym, wechselt täglich)` : ''],
    ['User-Agent', x.user_agent, true],
  ].filter(([, v]) => v !== '' && v != null) as [string, string, boolean?][]
})

async function similar() {
  const x = r.value!
  state.value.conds = [
    { field: 'directive', op: 'in', value: [x.directive] },
    x.blocked_host ? { field: 'blocked_host', op: 'in', value: [x.blocked_host] } : { field: 'blocked_kind', op: 'in', value: [x.blocked_kind] },
  ]
  emit('close')
  await navigateTo(link('/explorer'))
}
</script>

<template>
  <USlideover v-model:open="open" title="Report" :description="r ? `#${r.id}` : undefined" :ui="{ content: 'sm:max-w-2xl' }">
    <template #body>
      <UAlert v-if="error" color="error" variant="subtle" :title="error" />
      <div v-else-if="!r" class="space-y-3"><USkeleton v-for="i in 8" :key="i" class="h-5" /></div>
      <div v-else class="space-y-6">
        <div class="flex flex-wrap gap-2">
          <UBadge :label="r.disposition === 'enforce' ? 'Blockiert' : 'Nur gemeldet'" :color="r.disposition === 'enforce' ? 'error' : 'warning'" variant="subtle" />
          <UBadge v-if="r.is_noise" label="Rauschen" color="neutral" variant="subtle" />
          <UBadge v-if="r.issue_status" :label="`Issue: ${STATUS[r.issue_status]?.label}`" :color="STATUS[r.issue_status]?.color" variant="subtle" />
        </div>

        <dl class="grid grid-cols-[8rem_1fr] gap-x-4 gap-y-2 text-sm">
          <template v-for="[k, v, mono] in rows" :key="k">
            <dt class="text-muted">{{ k }}</dt>
            <dd :class="mono && 'mono'">{{ v }}</dd>
          </template>
        </dl>

        <div v-if="r.sample">
          <h3 class="mb-1 text-sm font-semibold">Script-Sample</h3>
          <p class="mb-2 text-xs text-muted">Die ersten 40 Zeichen des blockierten Codes, vom Browser gemeldet. Nur als Text angezeigt.</p>
          <CopyCode :code="r.sample" label="Script-Sample" />
        </div>

        <div v-if="r.policy">
          <h3 class="mb-1 text-sm font-semibold">Policy zum Zeitpunkt des Reports</h3>
          <CopyCode :code="r.policy.split(/;\s*/).join(';\n')" label="Policy" />
        </div>

        <UCollapsible>
          <UButton label="Roh-JSON" color="neutral" variant="ghost" trailing-icon="i-lucide-chevron-down" size="sm" />
          <template #content>
            <CopyCode :code="JSON.stringify(r.raw, null, 2)" label="Roh-JSON" class="mt-2" />
          </template>
        </UCollapsible>
      </div>
    </template>
    <template #footer>
      <div v-if="r" class="flex w-full flex-wrap gap-2">
        <UButton label="Ähnliche Reports" icon="i-lucide-list-filter" color="neutral" variant="outline" @click="similar" />
        <UButton v-if="r.issue_id" label="Zum Issue" icon="i-lucide-shield-alert" :to="link(`/issues/${r.issue_id}`)" @click="emit('close')" />
      </div>
    </template>
  </USlideover>
</template>
