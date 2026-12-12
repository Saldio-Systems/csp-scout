import { use } from 'echarts/core'
import { BarChart, HeatmapChart, LineChart, PieChart } from 'echarts/charts'
import {
  BrushComponent, GridComponent, LegendComponent, MarkPointComponent, TooltipComponent,
  VisualMapComponent,
} from 'echarts/components'
import { CanvasRenderer } from 'echarts/renderers'

// Only what the dashboards use: keeps the bundle small.
export default defineNuxtPlugin(() => {
  use([
    LineChart, BarChart, PieChart, HeatmapChart, GridComponent, TooltipComponent, LegendComponent,
    MarkPointComponent, VisualMapComponent, BrushComponent, CanvasRenderer,
  ])
})
