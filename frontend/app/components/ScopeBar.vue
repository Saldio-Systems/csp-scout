<script setup lang="ts">
import type { DropdownMenuItem } from '@nuxt/ui'

const { state, window, live, tick } = useScope()
const status = useLiveStatus()

const label = computed(() => {
  if (state.value.range !== 'custom') return RANGES.find((r) => r.value === state.value.range)?.short ?? RANGES[3].short
  return `${dateTime(window.value.from)} – ${dateTime(window.value.to)}`
})
const items = computed<DropdownMenuItem[]>(() =>
  RANGES.map((r) => ({
    label: r.label,
    type: 'checkbox' as const,
    checked: state.value.range === r.value,
    onSelect: () => {
      state.value = { ...state.value, range: r.value, from: undefined, to: undefined }
    },
  })),
)
const canLive = computed(() => state.value.range !== 'custom')
</script>

<template>
  <div class="flex items-center gap-1.5">
    <UTooltip :text="!canLive ? t('scope.liveRelativeOnly') : live ? `Live: ${status.connected ? t('scope.perMinute', { n: num(status.perMinute) }) : t('scope.connecting')}` : t('scope.livePaused')">
      <UButton
        :color="live && canLive ? 'success' : 'neutral'" variant="soft" size="sm" :disabled="!canLive"
        :aria-pressed="live" :aria-label="t('scope.liveUpdate')" @click="live = !live"
      >
        <span class="relative flex size-2">
          <span v-if="live && canLive && status.connected" class="absolute inline-flex size-full animate-ping rounded-full bg-current opacity-60" />
          <span class="relative inline-flex size-2 rounded-full" :class="live && canLive && status.connected ? 'bg-current' : 'bg-muted'" />
        </span>
        <span class="hidden sm:inline">Live</span>
      </UButton>
    </UTooltip>
    <UDropdownMenu :items="items" :content="{ align: 'end' }">
      <UButton icon="i-lucide-calendar-clock" :label="label" color="neutral" variant="outline" size="sm" trailing-icon="i-lucide-chevron-down" />
    </UDropdownMenu>
    <UTooltip :text="t('common.refresh')">
      <UButton icon="i-lucide-refresh-cw" color="neutral" variant="ghost" size="sm" :aria-label="t('common.refresh')" @click="tick++" />
    </UTooltip>
  </div>
</template>
