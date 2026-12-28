<script setup lang="ts">
// Imported: `resolveComponent` in the template finds nothing and renders a dead <nuxtlink>.
import { NuxtLink } from '#components'

const props = defineProps<{
  label: string; value?: number; previous?: number; hint?: string; icon: string
  /** More is bad (violations) or neutral (e.g. pages). */
  badWhenUp?: boolean; sub?: string; loading?: boolean; spark?: number[]; to?: unknown
}>()

const d = computed(() => (props.value == null || props.previous == null ? null : delta(props.value, props.previous)))
const tone = computed(() => {
  if (!d.value || d.value.dir === 0 || !props.badWhenUp) return 'text-muted'
  return d.value.dir > 0 ? 'text-error' : 'text-success'
})
const sparkPath = computed(() => {
  const s = props.spark
  if (!s || s.length < 2) return ''
  const max = Math.max(1, ...s)
  return s.map((v, i) => `${i ? 'L' : 'M'}${((i / (s.length - 1)) * 100).toFixed(1)},${(28 - (v / max) * 26).toFixed(1)}`).join(' ')
})
</script>

<template>
  <component :is="to ? NuxtLink : 'div'" :to="to" class="group relative flex flex-col gap-1 overflow-hidden rounded-lg border border-default bg-default p-4 transition-colors" :class="to && 'hover:border-accented'">
    <div class="flex items-center gap-2 text-sm text-muted">
      <UIcon :name="icon" class="size-4" />
      <span class="truncate">{{ label }}</span>
      <UTooltip v-if="hint" :text="hint"><UIcon name="i-lucide-info" class="size-3.5 text-dimmed" /></UTooltip>
    </div>
    <USkeleton v-if="loading && value == null" class="mt-1 h-8 w-24" />
    <div v-else class="flex items-baseline gap-2">
      <span class="tabular text-2xl font-semibold text-highlighted">{{ short(value) }}</span>
      <span v-if="d" class="tabular text-xs font-medium" :class="tone" :title="t('kpi.previous', { n: num(previous) })">{{ d.text }}</span>
    </div>
    <p v-if="sub" class="truncate text-xs text-muted">{{ sub }}</p>
    <svg v-if="sparkPath" viewBox="0 0 100 30" preserveAspectRatio="none" class="pointer-events-none absolute right-0 bottom-0 h-10 w-1/2 opacity-60" aria-hidden="true">
      <path :d="sparkPath" fill="none" stroke="var(--ui-primary)" stroke-width="1.5" vector-effect="non-scaling-stroke" />
    </svg>
  </component>
</template>
