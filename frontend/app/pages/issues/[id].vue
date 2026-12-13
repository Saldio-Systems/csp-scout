<script setup lang="ts">
import type { EChartsOption } from 'echarts'
import type { Issue, IssueStatus } from '~/utils/types'

interface Detail {
  issue: Issue
  history: { t: string; count: number }[]
  pages: { value: string; count: number }[]
  browsers: { value: string; count: number }[]
  envs: { value: string; count: number }[]
  releases: { value: string; count: number }[]
  samples: { id: number; received_at: string; document_path: string; blocked_uri: string; sample: string | null; browser_version: string; os: string; env: string; release: string; line_no: number | null }[]
  comments: { id: number; body: string; created_at: string; author: string | null }[]
}

const route = useRoute()
const id = computed(() => Number(route.params.id))
const can = useCan()
const toast = useToast()
const link = useScopedLink()
const { state, tick } = useScope()

const d = ref<Detail>()
const error = ref<string>()
async function load() {
  try {
    d.value = await api<Detail>(`/api/issues/${id.value}`)
    error.value = undefined
  } catch (e) {
    error.value = errorMessage(e)
  }
}
watch([id, tick], load, { immediate: true })
useHead(() => ({ title: `${d.value?.issue.blocked_host || 'Issue'} · CSPScout` }))

const i = computed(() => d.value?.issue)
const title = computed(() => (i.value ? i.value.blocked_host || KIND_LABEL[i.value.blocked_kind] || i.value.blocked_kind : ''))

async function setStatus(status: IssueStatus) {
  try {
    await api(`/api/issues/${id.value}`, { method: 'PATCH', body: { status } })
    toast.add({ title: `${t('issues.status')}: ${STATUS[status]!.label}`, color: 'success', icon: 'i-lucide-check' })
    load()
  } catch (e) {
    toast.add({ title: t('common.changeFailed'), description: errorMessage(e), color: 'error' })
  }
}
const statusItems = (['new', 'investigating', 'resolved', 'ignored'] as IssueStatus[]).map((s) => ({ label: STATUS[s]!.label, value: s }))

const comment = ref('')
const posting = ref(false)
async function postComment() {
  posting.value = true
  try {
    await api(`/api/issues/${id.value}/comments`, { body: { body: comment.value } })
    comment.value = ''
    load()
  } catch (e) {
    toast.add({ title: t('issue.commentFailed'), description: errorMessage(e), color: 'error' })
  } finally {
    posting.value = false
  }
}

const history = computed<EChartsOption>(() => ({
  tooltip: { trigger: 'axis', formatter: (p: any) => `${dateTime(new Date(p[0].value[0]).toISOString())}<br>${t('issue.reportsCount', { n: `<b>${num(p[0].value[1])}</b>` })}` },
  grid: { left: 8, right: 8, top: 8, bottom: 4, containLabel: true },
  xAxis: { type: 'time', splitLine: { show: false } },
  yAxis: { type: 'value', minInterval: 1 },
  series: [{ type: 'bar', barMaxWidth: 10, color: '#6366f1', data: (d.value?.history ?? []).map((h) => [new Date(h.t).getTime(), h.count]) }],
}))

async function showReports() {
  state.value.conds = [{ field: 'issue_id', op: 'eq', value: id.value }]
  state.value.noise = true
  await navigateTo(link('/explorer'))
}
const openId = ref<number | null>(null)
const lists = computed(() => d.value ? [
  { title: t('dashboard.pages'), rows: d.value.pages, mono: true },
  { title: t('field.browser'), rows: d.value.browsers },
  { title: t('issue.envs'), rows: d.value.envs },
  { title: t('issue.releases'), rows: d.value.releases },
] : [])
</script>

<template>
  <UDashboardPanel id="issue">
    <template #header>
      <UDashboardNavbar :title="title || 'Issue'" :ui="{ title: 'mono' }">
        <template #leading>
          <UButton icon="i-lucide-arrow-left" color="neutral" variant="ghost" :to="link('/issues')" :aria-label="t('issue.back')" />
        </template>
        <template #right>
          <template v-if="i">
            <StatusBadge :status="i.status" />
            <USelect v-if="can('analyst')" :model-value="i.status === 'regressed' ? undefined : i.status" :items="statusItems" :placeholder="t('issues.setStatus')" size="sm" class="w-40" :aria-label="t('issues.status')" @update:model-value="(v: any) => setStatus(v)" />
          </template>
        </template>
      </UDashboardNavbar>
    </template>

    <template #body>
      <UAlert v-if="error" color="error" variant="subtle" :title="error" />
      <div v-else-if="!d" class="space-y-3"><USkeleton v-for="n in 6" :key="n" class="h-10" /></div>
      <div v-else class="space-y-4">
        <UAlert
          v-if="i!.status === 'regressed'" color="error" variant="subtle" icon="i-lucide-rotate-ccw" :title="t('status.regressed')"
          :description="t('issue.regressedAt', { at: dateTime(i!.regressed_at) })"
        />
        <div class="grid grid-cols-2 gap-3 md:grid-cols-4">
          <KpiCard :label="t('dashboard.reports')" icon="i-lucide-activity" :value="i!.report_count" />
          <KpiCard :label="t('issues.visitors')" icon="i-lucide-users" :value="i!.reporters" :hint="t('issue.visitorsHint')" />
          <div class="rounded-lg border border-default p-4"><p class="text-sm text-muted">{{ t('issues.firstSeen') }}</p><p class="mt-1 font-medium">{{ dateTime(i!.first_seen) }}</p></div>
          <div class="rounded-lg border border-default p-4"><p class="text-sm text-muted">{{ t('issues.lastSeen') }}</p><p class="mt-1 font-medium">{{ ago(i!.last_seen) }}</p></div>
        </div>

        <section class="rounded-lg border border-default p-4">
          <dl class="grid gap-x-6 gap-y-2 text-sm sm:grid-cols-[9rem_1fr]">
            <dt class="text-muted">{{ t('field.directive') }}</dt><dd class="mono">{{ i!.directive }}</dd>
            <dt class="text-muted">{{ t('report.kind') }}</dt><dd>{{ KIND_LABEL[i!.blocked_kind] ?? i!.blocked_kind }}</dd>
            <dt class="text-muted">{{ t('field.blocked_host') }}</dt><dd class="mono">{{ i!.blocked_host || '–' }}</dd>
            <dt class="text-muted">{{ t('report.page') }}</dt><dd class="mono">{{ i!.document_host }}</dd>
            <dt class="text-muted">{{ t('report.source') }}</dt><dd class="mono">{{ i!.source_file || '–' }}</dd>
          </dl>
        </section>

        <Panel :title="t('issue.history')" :empty="!d.history.length">
          <template #actions><UButton :label="t('issue.allReports')" icon="i-lucide-list-filter" size="xs" color="neutral" variant="ghost" @click="showReports" /></template>
          <ChartBase :option="history" height="160px" :label="t('issue.historyLabel')" />
        </Panel>

        <div class="grid gap-4 md:grid-cols-2 xl:grid-cols-4">
          <Panel v-for="l in lists" :key="l.title" :title="l.title" :empty="!l.rows.length" empty-text="–">
            <ul class="space-y-1 text-sm">
              <li v-for="r in l.rows" :key="r.value" class="flex gap-2">
                <span class="min-w-0 flex-1 truncate" :class="l.mono && 'mono'" :title="r.value">{{ r.value }}</span>
                <span class="tabular text-muted">{{ short(r.count) }}</span>
              </li>
            </ul>
          </Panel>
        </div>

        <Panel :title="t('issue.latestReports')" :empty="!d.samples.length">
          <ul class="divide-y divide-default">
            <li v-for="s in d.samples" :key="s.id">
              <button type="button" class="flex w-full flex-wrap items-baseline gap-x-3 gap-y-1 py-2 text-left text-sm hover:bg-elevated" @click="openId = s.id">
                <span class="tabular text-muted">{{ dateTime(s.received_at) }}</span>
                <span class="mono min-w-0 flex-1 truncate">{{ s.document_path }}</span>
                <span class="text-muted">{{ s.browser_version }} · {{ s.os }}</span>
                <code v-if="s.sample" class="mono basis-full truncate text-xs text-muted">{{ s.sample }}</code>
              </button>
            </li>
          </ul>
        </Panel>

        <Panel :title="t('issue.comments')">
          <ul v-if="d.comments.length" class="mb-4 space-y-3">
            <li v-for="c in d.comments" :key="c.id" class="rounded-md bg-elevated/50 p-3 text-sm">
              <p class="mb-1 text-xs text-muted"><b class="text-default">{{ c.author ?? t('issue.deletedUser') }}</b> · {{ dateTime(c.created_at) }}</p>
              <p class="whitespace-pre-wrap">{{ c.body }}</p>
            </li>
          </ul>
          <form v-if="can('analyst')" class="space-y-2" @submit.prevent="postComment">
            <UTextarea v-model="comment" :placeholder="t('issue.commentPlaceholder')" :rows="3" autoresize class="w-full" maxlength="4000" :aria-label="t('issue.comment')" />
            <div class="flex justify-end"><UButton type="submit" :label="t('issue.postComment')" size="sm" :loading="posting" :disabled="!comment.trim()" /></div>
          </form>
          <p v-else-if="!d.comments.length" class="text-sm text-muted">{{ t('issue.noComments') }}</p>
        </Panel>
      </div>
      <ReportDrawer :id="openId" @close="openId = null" />
    </template>
  </UDashboardPanel>
</template>
