<script setup lang="ts">
import type { AlertRule, AlertTrigger, Cond, Integration, Severity } from '~/utils/types'

const { state } = useScope()
const can = useCan()
const toast = useToast()
const fields = useFieldList()
const views = useViewList()
const draft = useAlertDraft()
const rules = ref<AlertRule[]>([])
const integrations = ref<Integration[]>([])
const error = ref<string>()
const busy = ref(false)
const project = computed(() => state.value.project)

async function load() {
  if (!project.value) return
  try {
    const query = { project: project.value }
    ;[rules.value, integrations.value] = await Promise.all([
      api<AlertRule[]>('/api/alerts', { query }),
      api<Integration[]>('/api/integrations', { query }),
    ])
    error.value = undefined
  } catch (e) {
    error.value = errorMessage(e)
  }
}
watch(project, load, { immediate: true })

const blank = () => ({
  id: 0, name: '', trigger: 'issue.new' as AlertTrigger, conds: [] as Cond[], threshold: 100, window_minutes: 15,
  severity: 'warning' as Severity, notify_resolved: true, targets: [] as number[], enabled: true,
})
const form = reactive(blank())
const formOpen = ref(false)
const confirmDelete = ref<AlertRule | null>(null)
const logOf = ref<AlertRule | null>(null)
const logOpen = computed({ get: () => !!logOf.value, set: (o) => { if (!o) logOf.value = null } })

const allowed = computed(() => ruleFields(form.trigger, fields.value))
const keepAllowed = (conds: Cond[]) => (allowed.value ? conds.filter((c) => allowed.value!.includes(c.field)) : conds)
// A trigger with fewer fields drops the conditions it cannot use, visibly in the filter bar.
watch(() => form.trigger, () => { form.conds = keepAllowed(form.conds) })

function openNew(conds: Cond[] = [], trigger: AlertTrigger = 'issue.new') {
  Object.assign(form, blank(), { trigger, conds, targets: integrations.value.length === 1 ? [integrations.value[0]!.id] : [] })
  formOpen.value = true
}
function openEdit(r: AlertRule) {
  Object.assign(form, {
    id: r.id, name: r.name, trigger: r.trigger, conds: [...(r.filter.and ?? [])], threshold: r.threshold ?? 100,
    window_minutes: r.window_minutes ?? 15, severity: r.severity, notify_resolved: r.notify_resolved,
    targets: [...r.targets], enabled: r.enabled,
  })
  formOpen.value = true
}

onMounted(async () => {
  loadFields().catch(() => {})
  loadViews().catch(() => {})
  // From the explorer: the current filter as a threshold rule.
  if (draft.value && can('analyst')) {
    await load()
    openNew(draft.value, 'threshold')
  }
  draft.value = null
})

const projectViews = computed(() =>
  views.value
    .filter((v) => !v.project_id || v.project_id === project.value)
    .map((v) => ({ label: v.name, value: v.id })),
)
function copyView(id: number) {
  const d = views.value.find((v) => v.id === id)?.definition
  if (!d) return
  const noise: Cond[] = d.noise ? [] : [{ field: 'is_noise', op: 'eq', value: false }]
  form.conds = keepAllowed([...(d.filter ?? []), ...noise])
}

async function act(fn: () => Promise<unknown>, ok?: string) {
  busy.value = true
  try {
    await fn()
    if (ok) toast.add({ title: ok, color: 'success', icon: 'i-lucide-check' })
    await load()
    return true
  } catch (e) {
    toast.add({ title: t('common.failed'), description: errorMessage(e), color: 'error' })
    return false
  } finally {
    busy.value = false
  }
}

const save = () => act(async () => {
  const body = {
    project_id: project.value, name: form.name, enabled: form.enabled, trigger: form.trigger, filter: { and: form.conds },
    threshold: form.threshold, window_minutes: form.window_minutes, severity: form.severity,
    notify_resolved: form.notify_resolved, targets: form.targets,
  }
  if (form.id) await api(`/api/alerts/${form.id}`, { method: 'PATCH', body })
  else await api('/api/alerts', { body })
  formOpen.value = false
}, form.id ? t('alerts.saved') : t('alerts.created'))

const setEnabled = (r: AlertRule, enabled: boolean) => act(() => api(`/api/alerts/${r.id}`, { method: 'PATCH', body: { enabled } }))

async function remove() {
  const r = confirmDelete.value!
  if (await act(() => api(`/api/alerts/${r.id}`, { method: 'DELETE' }), t('alerts.deleted'))) confirmDelete.value = null
}

const triggerItems = TRIGGERS.map((tr) => ({ label: triggerLabel(tr), value: tr }))
const SEVERITY_COLOR = { info: 'neutral', warning: 'warning', critical: 'error' } as const
const severityItems = (['info', 'warning', 'critical'] as Severity[]).map((s) => ({ label: t(`alerts.severities.${s}`), value: s }))
const targetItems = computed(() => integrations.value.map((i) => ({ label: i.name, value: i.id, icon: { ntfy: 'i-lucide-bell', webhook: 'i-lucide-webhook', email: 'i-lucide-mail' }[i.kind] })))
const targetNames = (ids: number[]) => ids.map((id) => integrations.value.find((i) => i.id === id)?.name ?? `#${id}`).join(', ')
const condText = (c: Cond) => {
  const vals = Array.isArray(c.value) ? c.value : c.value === undefined ? [] : [c.value]
  return `${fieldLabel(c.field)} ${OP_LABEL[c.op]} ${vals.map((v) => valueLabel(c.field, v)).join(', ')}`.trim()
}
const canSave = computed(() => !!form.name.trim() && form.targets.length > 0)
</script>

<template>
  <div class="space-y-6">
    <div class="flex items-center justify-between gap-4">
      <div>
        <h2 class="text-lg font-semibold">{{ t('settings.alerts') }}</h2>
        <p class="text-sm text-muted">{{ t('alerts.intro') }}</p>
      </div>
      <UButton v-if="can('analyst')" :label="t('alerts.new')" icon="i-lucide-plus" :disabled="!integrations.length" @click="openNew()" />
    </div>

    <UAlert v-if="error" color="error" variant="subtle" :title="error" />
    <UAlert v-else-if="!can('analyst')" color="neutral" variant="subtle" icon="i-lucide-eye" :title="t('alerts.readOnly')" />
    <UAlert v-if="!error && !integrations.length" color="warning" variant="subtle" icon="i-lucide-plug" :title="t('alerts.noIntegrations')">
      <template v-if="can('admin')" #actions>
        <UButton :label="t('settings.integrations')" color="neutral" variant="outline" size="xs" :to="useScopedLink()('/settings/integrations')" />
      </template>
    </UAlert>

    <p v-if="!error && !rules.length" class="rounded-lg border border-dashed border-default py-10 text-center text-sm text-muted">
      {{ t('alerts.empty') }}
    </p>

    <UCard v-for="r in rules" :key="r.id" :class="!r.enabled && 'opacity-70'" :ui="{ body: 'space-y-2' }">
      <div class="flex flex-wrap items-center gap-2">
        <p class="font-semibold">{{ r.name }}</p>
        <UBadge :label="triggerLabel(r.trigger)" color="primary" variant="subtle" size="sm" />
        <UBadge :label="t(`alerts.severities.${r.severity}`)" :color="SEVERITY_COLOR[r.severity]" variant="subtle" size="sm" />
        <UBadge v-if="r.state === 'firing'" :label="t('alerts.state.firing')" color="error" variant="solid" size="sm" icon="i-lucide-siren" />
        <span class="ml-auto text-xs text-dimmed">{{ r.last_delivery_at ? t('alerts.lastDelivery', { ago: ago(r.last_delivery_at) }) : t('alerts.noDelivery') }}</span>
        <USwitch v-if="can('analyst')" :model-value="r.enabled" :aria-label="t('alerts.enabled')" @update:model-value="(v: boolean) => setEnabled(r, v)" />
        <UDropdownMenu
          :items="[
            ...(can('analyst') ? [{ label: t('common.edit'), icon: 'i-lucide-pencil', onSelect: () => openEdit(r) }] : []),
            { label: t('alerts.history'), icon: 'i-lucide-history', onSelect: () => (logOf = r) },
            ...(can('analyst') ? [{ label: t('alerts.delete'), icon: 'i-lucide-trash-2', color: 'error' as const, onSelect: () => (confirmDelete = r) }] : []),
          ]"
        >
          <UButton icon="i-lucide-ellipsis-vertical" color="neutral" variant="ghost" size="xs" :aria-label="r.name" />
        </UDropdownMenu>
      </div>
      <p class="text-sm text-muted">
        <template v-if="r.trigger === 'threshold'">&gt; {{ num(r.threshold) }} / {{ r.window_minutes }} min · </template>
        <span v-if="r.filter.and?.length">{{ r.filter.and.map(condText).join(' · ') }}</span>
        <span v-else>{{ t('alerts.filterHelp') }}</span>
      </p>
      <p class="text-xs" :class="r.targets.length ? 'text-muted' : 'text-warning'">
        <UIcon name="i-lucide-send" class="size-3 align-[-1px]" />
        {{ r.targets.length ? targetNames(r.targets) : t('alerts.noTargets') }}
      </p>
    </UCard>

    <UModal v-model:open="formOpen" :title="form.id ? t('alerts.edit') : t('alerts.new')" :ui="{ content: 'sm:max-w-2xl' }">
      <template #body>
        <form id="alert-rule" class="space-y-4" @submit.prevent="save">
          <UFormField :label="t('common.name')" required><UInput v-model="form.name" class="w-full" autofocus maxlength="120" /></UFormField>
          <div class="grid gap-4 sm:grid-cols-2">
            <UFormField :label="t('alerts.trigger')" :help="triggerHelp(form.trigger)">
              <USelect v-model="form.trigger" :items="triggerItems" class="w-full" />
            </UFormField>
            <UFormField :label="t('alerts.severity')">
              <USelect v-model="form.severity" :items="severityItems" class="w-full" />
            </UFormField>
          </div>
          <div v-if="form.trigger === 'threshold'" class="grid gap-4 sm:grid-cols-2">
            <UFormField :label="t('alerts.threshold')"><UInputNumber v-model="form.threshold" :min="1" :max="1000000000" class="w-full" /></UFormField>
            <UFormField :label="t('alerts.window')"><UInputNumber v-model="form.window_minutes" :min="5" :max="1440" :step="5" class="w-full" /></UFormField>
          </div>
          <UFormField :label="t('alerts.filter')" :help="t('alerts.filterHelp')">
            <div class="space-y-2 rounded-md border border-default p-2">
              <FilterBar v-model:conds="form.conds" :only="allowed" hide-noise-toggle />
              <USelect
                v-if="projectViews.length" :items="projectViews" :placeholder="t('alerts.fromView')" size="sm" icon="i-lucide-bookmark"
                class="w-full sm:w-72" @update:model-value="(id: any) => copyView(id)"
              />
            </div>
          </UFormField>
          <UFormField :label="t('alerts.targets')" :help="t('alerts.targetsHelp')" required>
            <USelectMenu v-model="form.targets" :items="targetItems" value-key="value" multiple class="w-full" />
          </UFormField>
          <div class="flex flex-wrap gap-6">
            <USwitch v-model="form.enabled" :label="t('alerts.enabled')" />
            <USwitch v-if="!isEventTrigger(form.trigger)" v-model="form.notify_resolved" :label="t('alerts.notifyResolved')" />
          </div>
        </form>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="formOpen = false" />
          <UButton :label="form.id ? t('common.save') : t('common.create')" type="submit" form="alert-rule" :loading="busy" :disabled="!canSave" />
        </div>
      </template>
    </UModal>

    <UModal
      :open="!!confirmDelete" :title="t('alerts.deleteTitle')" :description="t('alerts.deleteText')"
      @update:open="(o: boolean) => !o && (confirmDelete = null)"
    >
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton :label="t('common.cancel')" color="neutral" variant="ghost" @click="confirmDelete = null" />
          <UButton :label="t('alerts.delete')" color="error" :loading="busy" @click="remove" />
        </div>
      </template>
    </UModal>

    <DeliveryLog v-model:open="logOpen" :url="logOf && `/api/alerts/${logOf.id}/deliveries`" :name="logOf?.name ?? ''" />
  </div>
</template>
