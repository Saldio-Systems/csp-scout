<script setup lang="ts">
import type { EChartsOption } from 'echarts'
import type { TimeSeries } from '~/utils/types'

/** Weekday × hour of the last 7 days: shows deploy times, bots at night, campaigns. */
const { body, window } = useScope()
const { data, error, loading } = usePanel(() => {
  const to = new Date(window.value.to)
  const from = new Date(to.getTime() - 7 * 86400_000)
  return api<TimeSeries>('/api/query/timeseries', { body: { ...body.value, from: from.toISOString(), group_by: null, step: 3600 } })
})
const DAYS = ['Mo', 'Di', 'Mi', 'Do', 'Fr', 'Sa', 'So']
const cells = computed(() => {
  const grid = new Map<string, number>()
  const d = data.value
  if (!d) return []
  d.buckets.forEach((b, i) => {
    const t = new Date(b)
    const key = `${t.getHours()}:${(t.getDay() + 6) % 7}`
    grid.set(key, (grid.get(key) ?? 0) + (d.total[i] ?? 0))
  })
  return [...grid].map(([k, v]) => [...k.split(':').map(Number), v])
})
const option = computed<EChartsOption>(() => ({
  tooltip: { formatter: (p: any) => `${DAYS[p.value[1]]} ${p.value[0]}–${p.value[0] + 1} Uhr: <b>${num(p.value[2])}</b>` },
  grid: { left: 8, right: 8, top: 4, bottom: 40, containLabel: true },
  xAxis: { type: 'category', data: [...Array(24).keys()].map(String), splitArea: { show: false }, axisLabel: { interval: 2 } },
  yAxis: { type: 'category', data: DAYS, inverse: true, splitLine: { show: false } },
  visualMap: {
    min: 0, max: Math.max(1, ...cells.value.map((c) => c[2]!)), orient: 'horizontal', left: 'center', bottom: 0,
    itemHeight: 120, itemWidth: 10, calculable: false, inRange: { color: ['rgba(99,102,241,0.06)', '#6366f1', '#f43f5e'] },
    textStyle: { fontSize: 10 },
  },
  series: [{ type: 'heatmap', data: cells.value, itemStyle: { borderRadius: 2, borderWidth: 1, borderColor: 'transparent' } }],
}))
</script>

<template>
  <Panel title="Wochenmuster" hint="Reports je Wochentag und Stunde der letzten 7 Tage (lokale Zeit)" :loading="loading" :error="error" :empty="!!data && !cells.some((c) => c[2]! > 0)">
    <ChartBase :option="option" height="240px" label="Heatmap: Reports je Wochentag und Stunde" />
  </Panel>
</template>
