<script setup lang="ts">
import type { Issue } from '~/utils/types'

/** Open issues of every type, so errors and feedback show up next to the report analytics. */
const { body, state } = useScope()
const link = useScopedLink()
const { data, error, loading, refresh } = usePanel(() =>
  api<{ items: Issue[] }>('/api/issues', {
    body: { project: body.value.project, status: OPEN_STATUSES, sort: 'last_seen', since: body.value.from, hide_noise: !state.value.noise, limit: 8 },
  }),
)
onLive('issue.new', refresh)
onLive('issue.regressed', refresh)
</script>

<template>
  <Panel :title="t('dashboard.latestIssues')" :hint="t('dashboard.latestIssuesHint')" :loading="loading" :error="error" :empty="!data?.items.length" :empty-text="t('dashboard.latestIssuesEmpty')">
    <template #actions>
      <UButton :label="t('issues.all')" :to="link('/issues')" size="xs" color="neutral" variant="ghost" />
    </template>
    <ul class="divide-y divide-default">
      <li v-for="i in data?.items" :key="i.id">
        <NuxtLink :to="link(`/issues/${i.id}`)" class="flex items-center gap-3 rounded px-2 py-2 text-sm hover:bg-elevated">
          <UBadge :label="t(`reportType.${i.report_type}`)" :color="i.report_type === 'error' ? LEVEL[i.level]?.color ?? 'neutral' : 'neutral'" variant="outline" size="sm" />
          <span class="min-w-0 flex-1">
            <span class="mono block truncate font-medium text-highlighted">{{ i.title }}</span>
            <span class="block truncate text-xs text-muted">{{ isSentry(i.report_type) ? i.culprit : i.document_host }}</span>
          </span>
          <span class="tabular text-xs text-muted">{{ short(i.report_count) }}×</span>
          <span class="whitespace-nowrap text-xs text-muted" :title="dateTime(i.last_seen)">{{ ago(i.last_seen) }}</span>
        </NuxtLink>
      </li>
    </ul>
  </Panel>
</template>
