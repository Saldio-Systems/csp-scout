<script setup lang="ts">
import type { EChartsOption } from 'echarts'
import type { TimeSeries } from '~/utils/types'

/** `markers`: vertical lines at these times, e.g. where a new policy was first seen. `extra`: merged into the request body. */
const props = withDefaults(defineProps<{ title?: string; groupBy?: string | null; height?: string; compact?: boolean; markers?: { t: string; label: string }[]; extra?: Record<string, unknown> }>(), {
  title: t('timeseries.title'), groupBy: 'directive', height: '280px',
})
const { body, setRange, addCond } = useScope()
const { data, error, loading } = usePanel(() =>
  api<TimeSeries>('/api/query/timeseries', { body: { ...body.value, group_by: props.groupBy, top: 6, ...props.extra } }),
)
defineExpose({ data })

// The backend's fixed name for the series that sums all groups beyond `top`.
const OTHER = 'other'
const seriesName = (n: string) => (n === OTHER ? t('timeseries.other') : n)

const option = computed<EChartsOption>(() => {
  const d = data.value
  if (!d) return {}
  const times = d.buckets.map((b) => new Date(b).getTime())
  const fmt = (ms: number) => new Date(ms).toLocaleString(intl, d.step >= 86400 ? { dateStyle: 'short' } : { dateStyle: 'short', timeStyle: 'short' })
  return {
    tooltip: {
      trigger: 'axis',
      axisPointer: { type: 'line' },
      formatter: (ps: any) => {
        const list = (Array.isArray(ps) ? ps : [ps]).filter((p: any) => p.seriesType === 'bar' && p.value[1] > 0)
        const head = `<b>${fmt(list[0]?.value[0] ?? ps[0]?.value?.[0])}</b>`
        return [head, ...list.map((p: any) => `${p.marker} ${p.seriesName}: <b>${num(p.value[1])}</b>`)].join('<br>')
      },
    },
    legend: props.compact ? undefined : { data: d.series.map((s) => seriesName(s.name)), top: 0, left: 0, type: 'scroll', icon: 'roundRect', itemWidth: 10, itemHeight: 10 },
    grid: { left: 8, right: 12, top: props.compact ? 8 : 32, bottom: 4, containLabel: true },
    brush: { toolbox: [], xAxisIndex: 0, brushStyle: { color: 'rgba(99,102,241,0.15)', borderColor: '#6366f1' }, throttleType: 'debounce' },
    xAxis: { type: 'time', splitLine: { show: false } },
    yAxis: { type: 'value', minInterval: 1, axisLabel: { formatter: (v: number) => short(v) } },
    series: [
      ...d.series.map((s, i) => ({
        name: seriesName(s.name),
        type: 'bar' as const,
        stack: 'total',
        barMaxWidth: 18,
        color: s.name === OTHER ? '#71717a' : PALETTE[i % PALETTE.length],
        emphasis: { focus: 'series' as const },
        data: s.data.map((v, j) => [times[j], v]),
      })),
      {
        name: t('timeseries.anomaly'),
        type: 'line' as const,
        data: [],
        markPoint: {
          symbol: 'pin', symbolSize: 34, itemStyle: { color: '#f43f5e' }, label: { formatter: '!', fontWeight: 'bold' },
          data: d.anomalies.map((a) => ({ coord: [new Date(a.t).getTime() + 1800_000, a.value], value: a.value, name: t('timeseries.expected', { n: Math.round(a.baseline) }) })),
          tooltip: { formatter: (p: any) => `${t('timeseries.anomalyTooltip', { n: num(p.value) })}<br>${p.name}` },
        },
      },
      {
        name: 'markers',
        type: 'line' as const,
        data: [],
        markLine: {
          symbol: 'none', silent: false, lineStyle: { color: '#6366f1', type: 'dashed' }, label: { show: false },
          data: (props.markers ?? []).map((m) => ({ xAxis: new Date(m.t).getTime(), name: m.label })),
          tooltip: { formatter: (p: any) => `${p.name}<br>${fmt(p.value)}` },
        },
      },
    ],
  }
})

function onClick(p: any) {
  if (props.groupBy && p.seriesType === 'bar' && p.seriesName !== seriesName(OTHER)) addCond({ field: props.groupBy, op: 'in', value: [p.seriesName] })
}
</script>

<template>
  <Panel :title="title" :loading="loading" :error="error" :empty="!!data && !data.total.some((v) => v > 0)" :hint="t('timeseries.hint')">
    <template #actions>
      <span v-if="data" class="text-xs text-dimmed">{{ data.step >= 3600 ? t('timeseries.perBarHours', { n: data.step / 3600 }) : t('timeseries.perBarMinutes', { n: data.step / 60 }) }} · {{ data.source === 'reports' ? t('timeseries.raw') : t('timeseries.rollups') }}</span>
    </template>
    <ChartBase :option="option" :height="height" :label="t('timeseries.chartLabel', { title })" @brush="([a, b]) => setRange(new Date(a), new Date(b))" @click="onClick" />
  </Panel>
</template>
