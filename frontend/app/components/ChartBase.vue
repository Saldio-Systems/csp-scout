<script setup lang="ts">
import VChart from 'vue-echarts'
import type { EChartsOption } from 'echarts'
import { PALETTE } from '~/utils/format'

const props = defineProps<{ option: EChartsOption; height?: string; label: string }>()
const emit = defineEmits<{ click: [params: any]; brush: [range: [number, number]] }>()
const chart = ref<InstanceType<typeof VChart>>()
const mode = useColorMode()

// Colours follow the theme tokens, so charts match dark and light mode.
const theme = computed(() => {
  const dark = mode.value === 'dark'
  return {
    text: dark ? '#a1a1aa' : '#52525b',
    strong: dark ? '#f4f4f5' : '#18181b',
    line: dark ? '#27272a' : '#e4e4e7',
    tooltip: dark ? '#18181b' : '#ffffff',
  }
})

const merged = computed<EChartsOption>(() => {
  const t = theme.value
  return {
    color: PALETTE,
    backgroundColor: 'transparent',
    animationDuration: 300,
    animationDurationUpdate: 300,
    textStyle: { fontFamily: 'Inter, ui-sans-serif, system-ui', color: t.text },
    grid: { left: 8, right: 12, top: 24, bottom: 4, containLabel: true },
    tooltip: {
      backgroundColor: t.tooltip,
      borderColor: t.line,
      textStyle: { color: t.strong, fontSize: 12 },
      confine: true,
    },
    ...props.option,
    // Axes get theme colours unless the chart sets its own.
    xAxis: styleAxes(props.option.xAxis, t),
    yAxis: styleAxes(props.option.yAxis, t),
  } as EChartsOption
})

function styleAxes(axis: any, t: { text: string; line: string }) {
  if (!axis) return axis
  const style = (a: any) => ({
    axisLine: { lineStyle: { color: t.line } },
    axisTick: { show: false },
    splitLine: { lineStyle: { color: t.line } },
    axisLabel: { color: t.text, fontSize: 11, ...(a.axisLabel ?? {}) },
    ...a,
  })
  return Array.isArray(axis) ? axis.map(style) : style(axis)
}

function onBrushEnd(e: any) {
  const range = e.areas?.[0]?.coordRange as [number, number] | undefined
  chart.value?.dispatchAction({ type: 'brush', areas: [] })
  if (range && range[1] - range[0] > 60_000) emit('brush', range)
}

/** Dragging over a time chart selects a range (brush), without a toolbox button. */
function enableBrush() {
  if (!props.option.brush) return
  chart.value?.dispatchAction({
    type: 'takeGlobalCursor',
    key: 'brush',
    brushOption: { brushType: 'lineX', brushMode: 'single' },
  })
}
</script>

<template>
  <div role="img" :aria-label="label" :style="{ height: height ?? '260px' }">
    <ClientOnly>
      <VChart
        ref="chart"
        :option="merged"
        autoresize
        :update-options="{ notMerge: true }"
        @click="emit('click', $event)"
        @brush-end="onBrushEnd"
        @finished="enableBrush"
      />
    </ClientOnly>
  </div>
</template>
