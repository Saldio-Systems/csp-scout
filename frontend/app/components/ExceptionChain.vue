<script setup lang="ts">
import type { Frame, StoredEvent } from '~/utils/types'

const props = defineProps<{ event: StoredEvent }>()
const all = ref(false)
const open = ref(new Set<string>())

/** Newest exception first, frames callee first: the way a stack trace is read. */
const exceptions = computed(() => [...(props.event.exception?.values ?? [])].reverse().map((e, n) => {
  // The key stays with the frame when the vendor frames are shown or hidden.
  const frames = [...(e.stacktrace?.frames ?? [])].reverse().map((f, k) => ({ ...f, key: `${n}:${k}` }))
  const app = frames.filter((f) => f.in_app)
  // Only vendor frames: show them, hiding everything would leave nothing to read.
  return { ...e, total: frames.length, frames: all.value || !app.length ? frames : app }
}))
const vendor = computed(() => (props.event.exception?.values ?? [])
  .some((e) => (e.stacktrace?.frames ?? []).some((f) => !f.in_app) && (e.stacktrace?.frames ?? []).some((f) => f.in_app)))

const hasContext = (f: Frame) => !!f.context_line
// The first frame with source of the newest exception is open from the start.
watch(() => props.event, () => {
  const first = exceptions.value[0]?.frames.find(hasContext)
  open.value = new Set(first ? [first.key] : [])
}, { immediate: true })
function toggle(key: string) {
  const s = new Set(open.value)
  if (!s.delete(key)) s.add(key)
  open.value = s
}
const lines = (f: Frame) => {
  const pre = f.pre_context ?? []
  const start = (f.lineno ?? pre.length + 1) - pre.length
  return [...pre, f.context_line ?? '', ...(f.post_context ?? [])].map((text, n) => ({ no: start + n, text, current: n === pre.length }))
}
</script>

<template>
  <div class="space-y-4">
    <div v-if="vendor" class="flex justify-end">
      <USwitch v-model="all" size="sm" :label="t('issue.allFrames')" />
    </div>
    <p v-if="event.message && !exceptions.length" class="mono text-sm whitespace-pre-wrap">{{ event.message }}</p>
    <div v-for="(e, n) in exceptions" :key="n" class="space-y-2">
      <p class="mono text-sm"><b class="text-highlighted">{{ e.type }}</b><span v-if="e.value">: {{ e.value }}</span></p>
      <ol v-if="e.frames.length" class="divide-y divide-default rounded-md border border-default text-xs">
        <li v-for="f in e.frames" :key="f.key" :class="!f.in_app && 'text-muted'">
          <component
            :is="hasContext(f) ? 'button' : 'div'" :type="hasContext(f) ? 'button' : undefined"
            class="flex w-full items-baseline gap-1 px-3 py-1.5 text-left" :class="hasContext(f) && 'hover:bg-elevated'"
            :aria-expanded="hasContext(f) ? open.has(f.key) : undefined" @click="hasContext(f) && toggle(f.key)"
          >
            <UIcon v-if="hasContext(f)" :name="open.has(f.key) ? 'i-lucide-chevron-down' : 'i-lucide-chevron-right'" class="size-3 shrink-0 self-center" />
            <span class="mono break-all">{{ f.filename || f.abs_path || f.module || '?' }}</span>
            <span v-if="f.lineno" class="tabular">:{{ f.lineno }}<span v-if="f.colno">:{{ f.colno }}</span></span>
            <span v-if="f.function" class="ml-1">{{ t('issue.in') }} <span class="mono">{{ f.function }}</span></span>
          </component>
          <pre v-if="hasContext(f) && open.has(f.key)" class="mono overflow-x-auto border-t border-default bg-elevated/40 py-1"><code><span
            v-for="l in lines(f)" :key="l.no" class="block px-3" :class="l.current ? 'bg-primary/10 text-highlighted' : 'text-muted'"
          ><span class="mr-3 inline-block w-8 text-right tabular text-dimmed select-none">{{ l.no }}</span>{{ l.text }}</span></code></pre>
        </li>
      </ol>
      <p v-else-if="!e.total" class="text-sm text-muted">{{ t('issue.noStack') }}</p>
    </div>
  </div>
</template>
