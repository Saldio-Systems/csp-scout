<script setup lang="ts">
import type { EChartsOption } from 'echarts'
import type { TimeSeries } from '~/utils/types'

const props = withDefaults(defineProps<{ title?: string; groupBy?: string | null; height?: string; compact?: boolean }>(), {
  title: 'Verstösse über Zeit', groupBy: 'directive', height: '280px',
})
const { body, setRange, addCond } = useScope()
const { data, error, loading } = usePanel(() =>
  api<TimeSeries>('/api/query/timeseries', { body: { ...body.value, group_by: props.groupBy, top: 6 } }),
)
defineExpose({ data })

const option = computed<EChartsOption>(() => {
  const d = data.value
  if (!d) return {}
  const t = d.buckets.map((b) => new Date(b).getTime())
  const fmt = (ms: number) => new Date(ms).toLocaleString('de-CH', d.step >= 86400 ? { dateStyle: 'short' } : { dateStyle: 'short', timeStyle: 'short' })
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
    legend: props.compact ? undefined : { data: d.series.map((s) => s.name), top: 0, left: 0, type: 'scroll', icon: 'roundRect', itemWidth: 10, itemHeight: 10 },
    grid: { left: 8, right: 12, top: props.compact ? 8 : 32, bottom: 4, containLabel: true },
    brush: { toolbox: [], xAxisIndex: 0, brushStyle: { color: 'rgba(99,102,241,0.15)', borderColor: '#6366f1' }, throttleType: 'debounce' },
    xAxis: { type: 'time', splitLine: { show: false } },
    yAxis: { type: 'value', minInterval: 1, axisLabel: { formatter: (v: number) => short(v) } },
    series: [
      ...d.series.map((s, i) => ({
        name: s.name,
        type: 'bar' as const,
        stack: 'total',
        barMaxWidth: 18,
        color: s.name === 'andere' ? '#71717a' : PALETTE[i % PALETTE.length],
        emphasis: { focus: 'series' as const },
        data: s.data.map((v, j) => [t[j], v]),
      })),
      {
        name: 'Anomalie',
        type: 'line' as const,
        data: [],
        markPoint: {
          symbol: 'pin', symbolSize: 34, itemStyle: { color: '#f43f5e' }, label: { formatter: '!', fontWeight: 'bold' },
          data: d.anomalies.map((a) => ({ coord: [new Date(a.t).getTime() + 1800_000, a.value], value: a.value, name: `Erwartet ~${Math.round(a.baseline)}` })),
          tooltip: { formatter: (p: any) => `Anomalie: ${num(p.value)} Reports<br>${p.name}` },
        },
      },
    ],
  }
})

function onClick(p: any) {
  if (props.groupBy && p.seriesType === 'bar' && p.seriesName !== 'andere') addCond({ field: props.groupBy, op: 'in', value: [p.seriesName] })
}
</script>

<template>
  <Panel :title="title" :loading="loading" :error="error" :empty="!!data && !data.total.some((v) => v > 0)" hint="Ziehen wählt einen Zeitraum. Klick auf ein Segment filtert. Rote Pins: Stunden weit über dem 7-Tage-Mittel.">
    <template #actions>
      <span v-if="data" class="text-xs text-dimmed">{{ data.step >= 3600 ? `${data.step / 3600} Std` : `${data.step / 60} Min` }} pro Balken · {{ data.source === 'reports' ? 'Rohdaten' : 'Rollups' }}</span>
    </template>
    <ChartBase :option="option" :height="height" :label="`${title}: gestapelte Balken je Zeitintervall`" @brush="([a, b]) => setRange(new Date(a), new Date(b))" @click="onClick" />
  </Panel>
</template>
