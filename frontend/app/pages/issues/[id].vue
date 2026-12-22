<script setup lang="ts">
import type { DropdownMenuItem } from '@nuxt/ui'
import type { EChartsOption } from 'echarts'
import type { Assignee, Issue, StoredEvent, SuspectCommit, TagCount } from '~/utils/types'

interface Detail {
  issue: Issue
  history: { t: string; count: number }[]
  pages: { value: string; count: number }[]
  browsers: { value: string; count: number }[]
  envs: { value: string; count: number }[]
  releases: { value: string; count: number }[]
  samples: { id: number; received_at: string; document_path: string; blocked_uri: string; sample: string | null; browser_version: string; os: string; env: string; release: string; line_no: number | null }[]
  comments: { id: number; body: string; created_at: string; author: string | null }[]
  latest_event: StoredEvent | null
  tags: TagCount[]
  /** Feedback: the issue of the error it was sent about, while that event is kept. */
  associated_issue_id: number | null
  suspect_commits?: SuspectCommit[]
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
useHead(() => ({ title: `${d.value?.issue.title || 'Issue'} · CSPScout` }))

const i = computed(() => d.value?.issue)
const title = computed(() => i.value?.title ?? '')
const isError = computed(() => i.value?.report_type === 'error')
const isFeedback = computed(() => i.value?.report_type === 'feedback')
/** CSP, integrity, COEP, COOP, Permissions-Policy: the issue has reports, not Sentry events. */
const fromReports = computed(() => !!i.value && !isSentry(i.value.report_type))
const fb = computed(() => (isFeedback.value ? d.value?.latest_event?.feedback : undefined))

async function change(body: Record<string, unknown>, done: string) {
  try {
    await api(`/api/issues/${id.value}`, { method: 'PATCH', body })
    toast.add({ title: done, color: 'success', icon: 'i-lucide-check' })
    load()
  } catch (e) {
    toast.add({ title: t('common.changeFailed'), description: errorMessage(e), color: 'error' })
  }
}
const inHours = (h: number) => new Date(Date.now() + h * 3_600_000).toISOString()
const archive = (label: string, extra: Record<string, unknown> = {}) => ({
  label, onSelect: () => change({ status: 'archived', ...extra }, STATUS.archived!.label),
})
const lifecycle = computed<DropdownMenuItem[][]>(() => [
  [
    { label: t('issue.resolve'), icon: 'i-lucide-check', onSelect: () => change({ status: 'resolved' }, STATUS.resolved!.label) },
    { label: t('issue.resolveNextRelease'), icon: 'i-lucide-package-check', onSelect: () => change({ status: 'resolved', next_release: true }, STATUS.resolved!.label) },
    { label: t('issue.investigate'), icon: 'i-lucide-search', onSelect: () => change({ status: 'investigating' }, STATUS.investigating!.label) },
    { label: t('issue.reopen'), icon: 'i-lucide-rotate-ccw', onSelect: () => change({ status: 'new' }, STATUS.new!.label) },
  ],
  [{
    label: t('issue.archive'), icon: 'i-lucide-archive',
    children: [
      archive(t('issue.archiveForever')),
      // Every feedback is its own issue and never escalates.
      ...(isFeedback.value ? [] : [archive(t('issue.archiveEscalating'), { archive_until_escalating: true })]),
      archive(t('issue.archiveCount', { n: 10 }), { archive_count: 10 }),
      archive(t('issue.archiveCount', { n: 100 }), { archive_count: 100 }),
      archive(t('issue.archiveHours', { n: 24 }), { archive_until: inHours(24) }),
      archive(t('issue.archiveDays', { n: 7 }), { archive_until: inHours(24 * 7) }),
    ],
  }],
  [{ label: t('issue.merge'), icon: 'i-lucide-merge', onSelect: () => (mergeOpen.value = true) }],
])
const priorityItems = Object.entries(PRIORITY).map(([value, label]) => ({ label, value }))

// -1 stands for "nobody": a select item cannot hold null.
const people = ref<Assignee[]>([])
onMounted(async () => (people.value = await api<Assignee[]>('/api/issues/assignees').catch(() => [])))
const assigneeItems = computed(() => [{ label: t('issue.unassigned'), value: -1 }, ...people.value.map((p) => ({ label: p.username, value: p.id }))])
const assignee = computed({
  get: () => i.value?.assignee_id ?? -1,
  set: (v: number) => change({ assignee_id: v === -1 ? null : v }, t('issue.assignee')),
})

const mergeOpen = ref(false)
const mergeIds = ref('')
async function merge() {
  const ids = mergeIds.value.split(/[\s,]+/).map(Number).filter((n) => Number.isInteger(n) && n > 0)
  try {
    const r = await api<{ merged: number }>(`/api/issues/${id.value}/merge`, { body: { ids } })
    toast.add({ title: t('issue.mergeDone', { n: r.merged }), color: 'success', icon: 'i-lucide-check' })
    mergeOpen.value = false
    mergeIds.value = ''
    load()
  } catch (e) {
    toast.add({ title: t('common.changeFailed'), description: errorMessage(e), color: 'error' })
  }
}

// The event on show: the latest unless one was picked from the events list.
const picked = ref<{ id: number; received_at: string; data: StoredEvent } | null>(null)
watch(id, () => (picked.value = null))
const ev = computed(() => picked.value?.data ?? d.value?.latest_event ?? null)
async function pick(eventId: number) {
  try {
    picked.value = await api<{ id: number; received_at: string; data: StoredEvent }>(`/api/events/${eventId}`)
  } catch (e) {
    toast.add({ title: t('common.failed'), description: errorMessage(e), color: 'error' })
  }
}
const traceId = computed(() => {
  const id = ev.value?.contexts?.trace?.trace_id
  return typeof id === 'string' && /^[0-9a-f]{32}$/.test(id) ? id : ''
})
const lifecycleNote = computed(() => {
  const x = i.value
  if (!x) return ''
  if (x.status === 'resolved' && x.resolved_next_release) {
    return x.resolved_in_release ? t('issue.resolvedNextRelease', { release: x.resolved_in_release }) : t('issue.resolvedNextReleaseAny')
  }
  if (x.status !== 'archived') return ''
  if (x.archived_until) return t('issue.archivedUntil', { at: dateTime(x.archived_until) })
  if (x.archived_until_count) return t('issue.archivedUntilCount', { n: num(x.archived_until_count) })
  if (x.archived_until_escalating) return t('issue.archivedUntilEscalating')
  return t('issue.archivedForever')
})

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
            <RiskBadge :level="i.risk_level" />
            <StatusBadge :status="i.status" />
            <template v-if="can('analyst')">
              <USelect :model-value="i.priority" :items="priorityItems" size="sm" class="w-28" icon="i-lucide-flag" :aria-label="t('issue.priority')" @update:model-value="(v: any) => change({ priority: v }, `${t('issue.priority')}: ${PRIORITY[v]}`)" />
              <USelect v-model="assignee" :items="assigneeItems" size="sm" class="w-36" icon="i-lucide-user" :aria-label="t('issue.assignee')" />
              <UDropdownMenu :items="lifecycle">
                <UButton :label="t('issues.setStatus')" icon="i-lucide-list-checks" size="sm" trailing-icon="i-lucide-chevron-down" />
              </UDropdownMenu>
            </template>
          </template>
        </template>
      </UDashboardNavbar>
    </template>

    <template #body>
      <UAlert v-if="error" color="error" variant="subtle" :title="error" />
      <div v-else-if="!d" class="space-y-3"><USkeleton v-for="n in 6" :key="n" class="h-10" /></div>
      <div v-else class="space-y-4">
        <UAlert v-if="lifecycleNote" color="neutral" variant="subtle" icon="i-lucide-info" :title="lifecycleNote" />
        <UAlert
          v-if="i!.status === 'regressed'" color="error" variant="subtle" icon="i-lucide-rotate-ccw" :title="t('status.regressed')"
          :description="t('issue.regressedAt', { at: dateTime(i!.regressed_at) })"
        />
        <UAlert
          v-if="isEscalated(i!)" color="error" variant="subtle" icon="i-lucide-trending-up" :title="t('status.escalating')"
          :description="t('issue.escalatedAt', { n: num(i!.escalated_count ?? 0), limit: num(i!.escalated_limit ?? 0), at: dateTime(i!.escalated_at ?? null) })"
        />
        <div class="grid grid-cols-2 gap-3 md:grid-cols-4">
          <KpiCard :label="t('issues.count')" icon="i-lucide-activity" :value="i!.report_count" />
          <KpiCard :label="t('issues.visitors')" icon="i-lucide-users" :value="i!.reporters" :hint="fromReports ? t('issue.visitorsHint') : t('issue.usersHint')" />
          <div class="rounded-lg border border-default p-4"><p class="text-sm text-muted">{{ t('issues.firstSeen') }}</p><p class="mt-1 font-medium">{{ dateTime(i!.first_seen) }}</p></div>
          <div class="rounded-lg border border-default p-4"><p class="text-sm text-muted">{{ t('issues.lastSeen') }}</p><p class="mt-1 font-medium">{{ ago(i!.last_seen) }}</p></div>
        </div>

        <section v-if="i!.risk_level" class="rounded-lg border border-default p-4 text-sm">
          <div class="flex items-center gap-2"><h2 class="text-muted">{{ t('issues.risk') }}</h2><RiskBadge :level="i!.risk_level" /></div>
          <ul v-if="i!.risk_reasons?.length" class="mt-2 list-disc space-y-1 pl-5">
            <li v-for="r in i!.risk_reasons" :key="r">{{ riskReason(r) }}</li>
          </ul>
          <p v-else class="mt-2 text-muted">{{ t('risk.noReasons') }}</p>
        </section>

        <section v-if="isError" class="rounded-lg border border-default p-4">
          <dl class="grid gap-x-6 gap-y-2 text-sm sm:grid-cols-[9rem_1fr]">
            <dt class="text-muted">{{ t('issue.culprit') }}</dt><dd class="mono">{{ i!.culprit || '–' }}</dd>
            <dt class="text-muted">{{ t('field.level') }}</dt><dd><UBadge :label="LEVEL[i!.level]?.label ?? i!.level" :color="LEVEL[i!.level]?.color ?? 'neutral'" variant="subtle" size="sm" /></dd>
            <dt class="text-muted">{{ t('issue.platform') }}</dt><dd class="mono">{{ i!.platform || '–' }}</dd>
            <dt class="text-muted">{{ t('issue.releaseRange') }}</dt><dd class="mono">{{ i!.first_release || '–' }} / {{ i!.last_release || '–' }}</dd>
          </dl>
        </section>
        <template v-if="isError">
          <Panel v-if="d.suspect_commits?.length" :title="t('issue.suspectCommits')" :hint="t('issue.suspectCommitsHint', { release: i!.first_release })">
            <ul class="divide-y divide-default">
              <li v-for="c in d.suspect_commits" :key="c.sha" class="py-2 text-sm">
                <p class="flex flex-wrap items-baseline gap-x-3">
                  <code class="mono text-xs text-muted" :title="c.sha">{{ c.sha.slice(0, 10) }}</code>
                  <span class="min-w-0 break-words font-medium">{{ c.message || '–' }}</span>
                </p>
                <p class="text-xs text-muted"><template v-if="c.author">{{ c.author }} · </template>{{ dateTime(c.committed_at) }}</p>
                <p v-for="f in c.files" :key="f" class="mono break-all text-xs text-muted">{{ f }}</p>
              </li>
            </ul>
          </Panel>
          <Panel :title="picked ? t('issue.eventAt', { at: dateTime(picked.received_at) }) : t('issue.latestEvent')" :empty="!ev">
            <template v-if="picked || traceId" #actions>
              <UButton v-if="traceId" :label="t('trace.open')" icon="i-lucide-waypoints" size="xs" color="neutral" variant="ghost" :to="link(`/traces/${traceId}`)" />
              <UButton v-if="picked" :label="t('issue.latestEvent')" icon="i-lucide-arrow-up-to-line" size="xs" color="neutral" variant="ghost" @click="picked = null" />
            </template>
            <ExceptionChain v-if="ev" :event="ev" />
          </Panel>
          <Panel v-if="ev?.breadcrumbs?.values.length" :title="t('issue.breadcrumbs')">
            <Breadcrumbs :crumbs="ev.breadcrumbs.values" />
          </Panel>
          <Panel v-if="ev" :title="t('issue.context')"><ContextsPanel :event="ev" /></Panel>
          <LogsAround v-if="ev && traceId" :project="i!.project_id" :trace-id="traceId" :at="ev.timestamp ?? picked?.received_at ?? i!.last_seen" />
        </template>

        <template v-else-if="isFeedback">
          <Panel :title="t('issue.feedback')" :empty="!fb">
            <template v-if="fb">
              <p class="whitespace-pre-wrap break-words text-sm">{{ fb.message }}</p>
              <dl class="mt-4 grid gap-x-6 gap-y-2 text-sm sm:grid-cols-[9rem_1fr]">
                <template v-if="fb.name || fb.contact_email">
                  <dt class="text-muted">{{ t('issue.feedbackFrom') }}</dt>
                  <dd>{{ fb.name }}<a v-if="fb.contact_email" :href="`mailto:${fb.contact_email}`" class="ml-2 text-primary hover:underline">{{ fb.contact_email }}</a></dd>
                </template>
                <template v-if="fb.url"><dt class="text-muted">{{ t('issue.feedbackPage') }}</dt><dd class="mono break-all">{{ fb.url }}</dd></template>
                <template v-if="fb.source"><dt class="text-muted">{{ t('issue.feedbackSource') }}</dt><dd>{{ fb.source }}</dd></template>
                <template v-if="fb.associated_event_id">
                  <dt class="text-muted">{{ t('issue.feedbackError') }}</dt>
                  <dd>
                    <ULink v-if="d.associated_issue_id" :to="link(`/issues/${d.associated_issue_id}`)" class="text-primary hover:underline">{{ t('issue.feedbackErrorLink') }}</ULink>
                    <span v-else class="mono text-muted">{{ t('issue.feedbackErrorGone', { id: fb.associated_event_id }) }}</span>
                  </dd>
                </template>
                <template v-if="fb.replay_id"><dt class="text-muted">{{ t('issue.feedbackReplay') }}</dt><dd class="mono">{{ fb.replay_id }}</dd></template>
              </dl>
            </template>
          </Panel>
          <Panel v-if="fb?.screenshot" :title="t('issue.screenshot')">
            <a :href="`/api/issues/${id}/screenshot`" target="_blank" rel="noopener" class="inline-block">
              <img :src="`/api/issues/${id}/screenshot`" :alt="t('issue.screenshotAlt')" loading="lazy" class="max-h-[32rem] max-w-full rounded border border-default">
            </a>
          </Panel>
          <Panel v-if="ev" :title="t('issue.context')"><ContextsPanel :event="ev" /></Panel>
        </template>

        <section v-else class="rounded-lg border border-default p-4">
          <dl class="grid gap-x-6 gap-y-2 text-sm sm:grid-cols-[9rem_1fr]">
            <dt class="text-muted">{{ t('field.directive') }}</dt><dd class="mono">{{ i!.directive }}</dd>
            <dt class="text-muted">{{ t('report.kind') }}</dt><dd>{{ KIND_LABEL[i!.blocked_kind] ?? i!.blocked_kind }}</dd>
            <dt class="text-muted">{{ t('field.blocked_host') }}</dt><dd class="mono">{{ i!.blocked_host || '–' }}</dd>
            <dt class="text-muted">{{ t('report.page') }}</dt><dd class="mono">{{ i!.document_host }}</dd>
            <dt class="text-muted">{{ t('report.source') }}</dt><dd class="mono">{{ i!.source_file || '–' }}</dd>
          </dl>
        </section>

        <Panel v-if="!isFeedback" :title="t('issue.history')" :empty="!d.history.length">
          <template v-if="fromReports" #actions><UButton :label="t('issue.allReports')" icon="i-lucide-list-filter" size="xs" color="neutral" variant="ghost" @click="showReports" /></template>
          <ChartBase :option="history" height="160px" :label="t('issue.historyLabel')" />
        </Panel>

        <div v-if="fromReports" class="grid gap-4 md:grid-cols-2 xl:grid-cols-4">
          <Panel v-for="l in lists" :key="l.title" :title="l.title" :empty="!l.rows.length" empty-text="–">
            <ul class="space-y-1 text-sm">
              <li v-for="r in l.rows" :key="r.value" class="flex gap-2">
                <span class="min-w-0 flex-1 truncate" :class="l.mono && 'mono'" :title="r.value">{{ r.value }}</span>
                <span class="tabular text-muted">{{ short(r.count) }}</span>
              </li>
            </ul>
          </Panel>
        </div>

        <Panel v-if="fromReports" :title="t('issue.latestReports')" :empty="!d.samples.length">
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

        <template v-if="isError">
          <Panel :title="t('issue.tags')" :hint="t('issue.tagsHint')" :empty="!d.tags.length" empty-text="–">
            <TagDistribution :tags="d.tags" />
          </Panel>
          <EventsList :issue-id="id" :selected="picked?.id ?? null" @select="pick" />
        </template>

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
      <UModal v-model:open="mergeOpen" :title="t('issue.mergeTitle')" :description="t('issue.mergeHelp')">
        <template #body>
          <UFormField :label="t('issue.mergeIds')">
            <UInput v-model="mergeIds" placeholder="12, 15" class="w-full" inputmode="numeric" />
          </UFormField>
        </template>
        <template #footer>
          <div class="flex w-full justify-end gap-2">
            <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="mergeOpen = false" />
            <UButton :label="t('issue.merge')" icon="i-lucide-merge" color="error" :disabled="!mergeIds.trim()" @click="merge" />
          </div>
        </template>
      </UModal>
    </template>
  </UDashboardPanel>
</template>
