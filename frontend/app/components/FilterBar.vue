<script setup lang="ts">
import type { Cond, FieldDef, Op, TopRow } from '~/utils/types'

// Without `conds` the bar edits the page scope; with `v-model:conds` (alert rules) its own list,
// limited to the fields in `only`. `logs`: the fields, attributes (`attr.<key>`) and values of Sentry logs.
const props = defineProps<{ hideNoiseToggle?: boolean; conds?: Cond[]; only?: string[]; logs?: boolean }>()
const emit = defineEmits<{ 'update:conds': [Cond[]] }>()
const { state, body } = useScope()
const conds = computed<Cond[]>({
  get: () => props.conds ?? state.value.conds,
  set: (v) => (props.conds ? emit('update:conds', v) : (state.value.conds = v)),
})
const fields = props.logs ? useLogFieldList() : useFieldList()
onMounted(() => (props.logs ? loadLogFields() : loadFields()).catch(() => {}))
// Free keys: report-uri tags (lowercase) or log attributes (as the SDK names them).
const prefix = props.logs ? 'attr.' : 'tag.'
const cleanKey = (k: string) => (props.logs ? k.replace(/\s/g, '') : k.replace(/[^a-z0-9_.-]/g, ''))

// --- editor state: one popover adds or edits a condition in three steps.
const open = ref(false)
const editing = ref<number | null>(null)
const field = ref<FieldDef | null>(null)
const tagKey = ref('')
const op = ref<Op>('in')
const picked = ref<string[]>([])
const text = ref('')
const boolValue = ref(false)
const search = ref('')
const facets = ref<TopRow[]>([])
const facetsLoading = ref(false)

const fieldName = computed(() => (field.value ? field.value.name : tagKey.value ? `${prefix}${tagKey.value}` : ''))
const isPick = computed(() => field.value?.pick ?? !!tagKey.value)
const opsFor = computed<{ value: Op; label: string }[]>(() => {
  if (field.value?.kind === 'bool') return [{ value: 'eq', label: OP_LABEL.eq }]
  const pick = isPick.value
  return [
    ...(pick ? [{ value: 'in' as Op, label: OP_LABEL.in }, { value: 'not_in' as Op, label: OP_LABEL.not_in }] : [{ value: 'eq' as Op, label: OP_LABEL.eq }]),
    { value: 'contains', label: OP_LABEL.contains },
    { value: 'starts_with', label: OP_LABEL.starts_with },
    ...(field.value?.kind === 'text' || !field.value ? [{ value: 'exists' as Op, label: OP_LABEL.exists }] : []),
  ]
})
const usesPickList = computed(() => isPick.value && (op.value === 'in' || op.value === 'not_in'))

const fieldItems = computed(() => {
  const items = fields.value
    .filter((f) => (f.name !== 'is_noise' || props.hideNoiseToggle) && (props.only ? props.only.includes(f.name) : !f.issue_only))
    .map((f) => ({ label: fieldLabel(f.name), value: f.name }))
  const q = props.logs ? search.value.trim() : search.value.trim().toLowerCase()
  const tag = q.toLowerCase().startsWith(prefix) ? cleanKey(q.slice(prefix.length)) : ''
  if (props.only) return [{ id: 'fields', items }]
  const free = props.logs
    ? { label: t('filter.attributes'), item: tag ? t('filter.attribute', { key: tag }) : t('filter.attributeHint') }
    : { label: t('filter.tags'), item: tag ? t('filter.tag', { tag }) : t('filter.tagHint') }
  return [
    { id: 'fields', items },
    // The search term is the tag key itself; Fuse would hide the item it builds ("tag.team" vs "Tag “team”").
    { id: 'tags', label: free.label, ignoreFilter: true, items: [{ label: free.item, value: tag ? `${prefix}${tag}` : '', disabled: !tag }] },
  ]
})

function reset() {
  editing.value = null
  field.value = null
  tagKey.value = ''
  op.value = 'in'
  picked.value = []
  text.value = ''
  search.value = ''
  facets.value = []
}

function chooseField(name: string) {
  if (!name) return
  if (name.startsWith(prefix)) {
    field.value = null
    tagKey.value = name.slice(prefix.length)
  } else {
    field.value = fields.value.find((f) => f.name === name) ?? null
  }
  op.value = opsFor.value[0]!.value
  search.value = ''
  loadFacets()
}

let facetSeq = 0
async function loadFacets() {
  if (!usesPickList.value || !fieldName.value) return
  const mine = ++facetSeq
  facetsLoading.value = true
  try {
    const r = await api<TopRow[]>(`${props.logs ? '/api/logs/facets/' : '/api/facets/'}${encodeURIComponent(fieldName.value)}`, {
      body: { ...body.value, ...(props.conds && { filter: { and: conds.value } }), q: search.value || undefined, limit: 50 },
    })
    // Alert rules on issues may name types that have no reports (error, feedback).
    const missing = props.only && fieldName.value === 'report_type' ? REPORT_TYPES.filter((v) => !r.some((f) => f.value === v)) : []
    if (mine === facetSeq) facets.value = [...r, ...missing.map((value) => ({ value, count: 0 }))]
  } catch {
    if (mine === facetSeq) facets.value = []
  } finally {
    if (mine === facetSeq) facetsLoading.value = false
  }
}
let debounce: ReturnType<typeof setTimeout>
watch(search, () => {
  if (!fieldName.value) return
  clearTimeout(debounce)
  debounce = setTimeout(loadFacets, 200)
})
watch(op, loadFacets)

function edit(i: number) {
  const c = conds.value[i]!
  reset()
  editing.value = i
  chooseField(c.field)
  op.value = c.op
  if (Array.isArray(c.value)) picked.value = c.value.map(String)
  else if (typeof c.value === 'boolean') boolValue.value = c.value
  else text.value = c.value == null ? '' : String(c.value)
  open.value = true
  loadFacets()
}

const canApply = computed(() => {
  if (!fieldName.value) return false
  if (op.value === 'exists' || field.value?.kind === 'bool') return true
  if (usesPickList.value) return picked.value.length > 0
  return text.value.trim().length > 0
})

function apply() {
  let value: unknown
  if (field.value?.kind === 'bool') value = boolValue.value
  else if (op.value === 'exists') value = undefined
  else if (usesPickList.value) value = picked.value
  else value = field.value?.kind === 'int' ? Number(text.value) : text.value.trim()
  const c: Cond = { field: fieldName.value, op: op.value, value }
  const next = [...conds.value]
  if (editing.value != null) next.splice(editing.value, 1, c)
  else next.push(c)
  conds.value = next
  open.value = false
}

function remove(i: number) {
  conds.value = conds.value.filter((_, j) => j !== i)
}

function chipText(c: Cond) {
  const vals = Array.isArray(c.value) ? c.value : c.value === undefined ? [] : [c.value]
  const shown = vals.slice(0, 2).map((v) => valueLabel(c.field, v)).join(', ')
  const more = vals.length > 2 ? ` +${vals.length - 2}` : ''
  return { field: fieldLabel(c.field), op: OP_LABEL[c.op], value: shown + more }
}

function toggle(v: string) {
  picked.value = picked.value.includes(v) ? picked.value.filter((x) => x !== v) : [...picked.value, v]
}
const maxCount = computed(() => Math.max(1, ...facets.value.map((f) => f.count)))
</script>

<template>
  <div class="flex w-full flex-wrap items-center gap-1.5">
    <UIcon name="i-lucide-filter" class="size-4 text-muted" />
    <UBadge
      v-for="(c, i) in conds" :key="i" color="primary" variant="subtle" size="lg"
      class="max-w-full cursor-pointer gap-1 pr-1"
    >
      <button type="button" class="flex min-w-0 items-center gap-1 text-left" :aria-label="t('filter.edit', { field: chipText(c).field })" @click="edit(i)">
        <span class="font-medium">{{ chipText(c).field }}</span>
        <span class="text-muted">{{ chipText(c).op }}</span>
        <span class="truncate">{{ chipText(c).value }}</span>
      </button>
      <UButton icon="i-lucide-x" size="xs" color="primary" variant="link" :aria-label="t('filter.remove', { field: chipText(c).field })" @click="remove(i)" />
    </UBadge>

    <UPopover v-model:open="open" :content="{ align: 'start' }" @update:open="(o: boolean) => o && editing === null && reset()">
      <UButton icon="i-lucide-plus" :label="t('filter.add')" color="neutral" variant="ghost" size="sm" />
      <template #content>
        <div class="w-[22rem] max-w-[90vw]">
          <!-- Step 1: field -->
          <UCommandPalette
            v-if="!fieldName" v-model:search-term="search" :groups="fieldItems" :placeholder="t('filter.chooseField')"
            class="h-80" @update:model-value="(item: any) => chooseField(item?.value)"
          />
          <!-- Step 2+3: operator and value -->
          <div v-else class="space-y-3 p-3">
            <div class="flex items-center justify-between gap-2">
              <UButton icon="i-lucide-arrow-left" :label="fieldLabel(fieldName)" color="neutral" variant="ghost" size="sm" @click="reset()" />
              <USelect v-if="opsFor.length > 1" v-model="op" :items="opsFor" size="sm" class="w-36" />
            </div>

            <USwitch v-if="field?.kind === 'bool'" v-model="boolValue" :label="boolValue ? t('common.yes') : t('common.no')" />

            <template v-else-if="usesPickList">
              <UInput v-model="search" icon="i-lucide-search" :placeholder="t('filter.searchValues')" size="sm" spellcheck="false" class="w-full" autofocus />
              <div class="max-h-72 overflow-y-auto" role="listbox" aria-multiselectable="true" :aria-busy="facetsLoading">
                <p v-if="!facetsLoading && !facets.length" class="py-6 text-center text-sm text-muted">{{ t('filter.noValues') }}</p>
                <button
                  v-for="f in facets" :key="f.value" type="button" role="option" :aria-selected="picked.includes(f.value)"
                  class="relative flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-sm hover:bg-elevated"
                  @click="toggle(f.value)"
                >
                  <span class="absolute inset-y-0.5 left-0 rounded bg-primary/10" :style="{ width: `${(f.count / maxCount) * 100}%` }" />
                  <UCheckbox :model-value="picked.includes(f.value)" tabindex="-1" class="relative pointer-events-none" />
                  <span class="relative min-w-0 flex-1 truncate" :class="{ 'mono': ['blocked_host','document_host','document_path','source_file','blocked_uri'].includes(fieldName) }">{{ valueLabel(fieldName, f.value) }}</span>
                  <span class="relative tabular text-xs text-muted">{{ short(f.count) }}</span>
                </button>
              </div>
              <p v-if="picked.length" class="text-xs text-muted">{{ t('filter.selected', { n: picked.length }) }}</p>
            </template>

            <UInput
              v-else-if="op !== 'exists'" v-model="text" :placeholder="op === 'contains' ? t('filter.partialText') : t('filter.value')" size="sm"
              class="w-full" autofocus @keydown.enter="canApply && apply()"
            />

            <div class="flex justify-end gap-2">
              <UButton :label="t('common.cancel')" color="neutral" variant="ghost" size="sm" @click="open = false" />
              <UButton :label="editing === null ? t('common.add') : t('common.apply')" size="sm" :disabled="!canApply" @click="apply" />
            </div>
          </div>
        </div>
      </template>
    </UPopover>

    <UButton v-if="conds.length" :label="t('filter.removeAll')" color="neutral" variant="link" size="sm" @click="conds = []" />

    <div v-if="!hideNoiseToggle" class="ml-auto flex items-center">
      <USwitch v-model="state.noise" :label="t('filter.showNoise')" size="sm" :ui="{ label: 'text-muted' }" />
      <UTooltip :text="t('filter.noiseHint')">
        <UIcon name="i-lucide-info" class="ml-1 size-3.5 text-dimmed" />
      </UTooltip>
    </div>
  </div>
</template>
