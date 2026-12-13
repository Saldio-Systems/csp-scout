<script setup lang="ts">
import type { EChartsOption } from 'echarts'
import type { TopRow } from '~/utils/types'

const props = defineProps<{ title: string; field: string; hint?: string }>()
const { body, addCond } = useScope()
const { data, error, loading } = usePanel(() => api<TopRow[]>('/api/query/topn', { body: { ...body.value, field: props.field, limit: 7 } }))
const option = computed<EChartsOption>(() => ({
  tooltip: { trigger: 'item', formatter: (p: any) => `${p.name}: <b>${num(p.value)}</b> (${p.percent} %)` },
  legend: { orient: 'vertical', right: 0, top: 'middle', icon: 'circle', itemWidth: 8, itemHeight: 8, textStyle: { fontSize: 11 } },
  series: [{
    type: 'pie', radius: ['55%', '80%'], center: ['30%', '50%'], avoidLabelOverlap: true, label: { show: false },
    itemStyle: { borderColor: 'transparent', borderWidth: 2, borderRadius: 3 },
    data: (data.value ?? []).map((r) => ({ name: valueLabel(props.field, r.value), value: r.count, raw: r.value })),
  }],
}))
</script>

<template>
  <Panel :title="title" :hint="hint" :loading="loading" :error="error" :empty="!data?.length">
    <ChartBase :option="option" height="180px" :label="t('chart.shares', { title })" @click="(p) => addCond({ field, op: 'in', value: [p.data.raw] })" />
  </Panel>
</template>
