<script setup lang="ts">
import type { Issue, ReportDetail } from '~/utils/types'

const props = defineProps<{ id: number | null }>()
const emit = defineEmits<{ close: [] }>()
const open = computed({ get: () => props.id != null, set: (v) => !v && emit('close') })
const link = useScopedLink()
const { state } = useScope()

const r = ref<ReportDetail>()
const error = ref<string>()
/** The issue holds the risk for Copy for LLM. Loaded up front: Safari allows copying only right on the click. */
const issue = ref<Issue>()
const issuePending = ref(false)
watch(() => props.id, async (id) => {
  r.value = undefined
  error.value = undefined
  issue.value = undefined
  issuePending.value = false
  if (id == null) return
  try {
    const report = await api<ReportDetail>(`/api/reports/${id}`)
    if (props.id !== id) return
    issuePending.value = report.issue_id != null
    r.value = report
  } catch (e) {
    if (props.id === id) error.value = errorMessage(e)
    return
  }
  if (!issuePending.value) return
  const d = await api<{ issue: Issue }>(`/api/issues/${r.value.issue_id}`).catch(() => undefined)
  if (props.id !== id) return
  issue.value = d?.issue
  issuePending.value = false
}, { immediate: true })

const rows = computed(() => {
  const x = r.value
  if (!x) return []
  return [
    [t('report.received'), dateTime(x.received_at)],
    [t(`violated.${x.report_type}`), x.directive, true],
    [t('report.blocked'), x.blocked_uri || KIND_LABEL[x.blocked_kind] || x.blocked_kind, true],
    [t('report.kind'), KIND_LABEL[x.blocked_kind] ?? x.blocked_kind],
    [t('report.page'), `${x.document_host}${x.document_path}`, true],
    [t('field.referrer'), x.referrer, true],
    [t('report.source'), x.source_file ? `${x.source_file}${x.line_no ? `:${x.line_no}` : ''}${x.column_no ? `:${x.column_no}` : ''}` : '', true],
    [t('field.status_code'), x.status_code],
    [t('field.browser'), `${x.browser_version || x.browser} · ${x.os} · ${x.device}`],
    [t('field.language'), x.language],
    [t('field.env'), [x.env, x.release].filter(Boolean).join(' · ')],
    [t('field.utm_campaign'), x.utm_campaign],
    [t('field.utm_source'), x.utm_source],
    [t('field.utm_medium'), x.utm_medium],
    [t('report.tags'), Object.entries(x.tags ?? {}).map(([k, v]) => `${k}=${v}`).join(', ')],
    [t('report.format'), x.format === 'reporting-api' ? `Reporting API${x.age_ms != null ? ` (${t('report.delayed', { s: (x.age_ms / 1000).toFixed(1) })})` : ''}` : 'report-uri (Legacy)'],
    [t('report.visitor'), x.reporter ? t('report.visitorId', { id: x.reporter }) : ''],
    [t('field.user_agent'), x.user_agent, true],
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
  <USlideover v-model:open="open" :title="t('report.title')" :description="r ? `#${r.id}` : undefined" :ui="{ content: 'sm:max-w-2xl' }">
    <template #body>
      <UAlert v-if="error" color="error" variant="subtle" :title="error" />
      <div v-else-if="!r" class="space-y-3"><USkeleton v-for="i in 8" :key="i" class="h-5" /></div>
      <div v-else class="space-y-6">
        <div class="flex flex-wrap gap-2">
          <UBadge :label="t(`reportType.${r.report_type}`)" color="neutral" variant="outline" />
          <UBadge :label="r.disposition === 'enforce' ? t('report.enforced') : t('report.reportedOnly')" :color="r.disposition === 'enforce' ? 'error' : 'warning'" variant="subtle" />
          <UBadge v-if="r.is_noise" :label="t('field.is_noise')" color="neutral" variant="subtle" />
          <UBadge v-if="r.issue_status" :label="t('report.issue', { status: STATUS[r.issue_status]?.label ?? r.issue_status })" :color="STATUS[r.issue_status]?.color" variant="subtle" />
        </div>

        <dl class="grid grid-cols-[8rem_1fr] gap-x-4 gap-y-2 text-sm">
          <template v-for="[k, v, mono] in rows" :key="k">
            <dt class="text-muted">{{ k }}</dt>
            <dd :class="mono && 'mono'">{{ v }}</dd>
          </template>
        </dl>

        <div v-if="r.sample">
          <h3 class="mb-1 text-sm font-semibold">{{ t('field.sample') }}</h3>
          <p class="mb-2 text-xs text-muted">{{ t('report.sampleHint') }}</p>
          <CopyCode :code="r.sample" :label="t('field.sample')" />
        </div>

        <div v-if="r.policy">
          <h3 class="mb-1 text-sm font-semibold">{{ t('report.policyAtTime') }}</h3>
          <CopyCode :code="r.policy.split(/;\s*/).join(';\n')" :label="t('snippet.policy')" />
        </div>

        <UCollapsible>
          <UButton :label="t('report.rawJson')" color="neutral" variant="ghost" trailing-icon="i-lucide-chevron-down" size="sm" />
          <template #content>
            <CopyCode :code="JSON.stringify(r.raw, null, 2)" :label="t('report.rawJson')" class="mt-2" />
          </template>
        </UCollapsible>
      </div>
    </template>
    <template #footer>
      <div v-if="r" class="flex w-full flex-wrap gap-2">
        <CopyLlm size="md" :text="() => reportPrompt(r!, issue)" :disabled="issuePending" />
        <UButton :label="t('report.similar')" icon="i-lucide-list-filter" color="neutral" variant="outline" @click="similar" />
        <UButton v-if="r.issue_id" :label="t('report.toIssue')" icon="i-lucide-shield-alert" :to="link(`/issues/${r.issue_id}`)" @click="emit('close')" />
      </div>
    </template>
  </USlideover>
</template>
