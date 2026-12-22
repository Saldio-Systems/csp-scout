<script setup lang="ts">
definePageMeta({ admin: true })
interface Settings { retention_raw_days: number; retention_hourly_days: number; retention_logs_days: number; retention_spans_days: number; noise_hosts: string[] }
interface Env { keep_query_strings: boolean; rate_limit_ip: number; rate_limit_key: number }
const toast = useToast()
const settings = ref<Settings>()
const env = ref<Env>()
const error = ref<string>()
const saving = ref(false)
onMounted(async () => {
  try {
    const r = await api<{ settings: Settings; environment: Env }>('/api/settings')
    settings.value = r.settings
    env.value = r.environment
  } catch (e) {
    error.value = errorMessage(e)
  }
})
async function save() {
  saving.value = true
  try {
    settings.value = await api<Settings>('/api/settings', { method: 'PUT', body: settings.value })
    toast.add({ title: t('general.saved'), color: 'success', icon: 'i-lucide-check' })
  } catch (e) {
    toast.add({ title: t('common.saveFailed'), description: errorMessage(e), color: 'error' })
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <UAlert v-if="error" color="error" variant="subtle" :title="error" />
  <form v-else-if="settings" class="space-y-6" @submit.prevent="save">
    <UCard>
      <template #header><h2 class="font-semibold">{{ t('general.retention') }}</h2></template>
      <div class="grid gap-4 sm:grid-cols-2">
        <UFormField :label="t('general.rawData')" :help="t('general.rawDataHelp')">
          <UInputNumber v-model="settings.retention_raw_days" :min="1" :max="3650" class="w-full" />
        </UFormField>
        <UFormField :label="t('general.hourly')" :help="t('general.hourlyHelp')">
          <UInputNumber v-model="settings.retention_hourly_days" :min="7" :max="3650" class="w-full" />
        </UFormField>
        <UFormField :label="t('general.logs')" :help="t('general.logsHelp')">
          <UInputNumber v-model="settings.retention_logs_days" :min="1" :max="365" class="w-full" />
        </UFormField>
        <UFormField :label="t('general.spans')" :help="t('general.spansHelp')">
          <UInputNumber v-model="settings.retention_spans_days" :min="1" :max="365" class="w-full" />
        </UFormField>
      </div>
      <p class="mt-3 text-xs text-muted">{{ t('general.minuteNote') }}</p>
    </UCard>

    <UCard>
      <template #header><h2 class="font-semibold">{{ t('field.is_noise') }}</h2></template>
      <UFormField :label="t('general.noiseHosts')" :help="t('general.noiseHostsHelp')">
        <UInputTags v-model="settings.noise_hosts" placeholder="*.adserver.example" class="w-full" />
      </UFormField>
      <p class="mt-3 text-xs text-muted">{{ t('general.extensionsNote') }}</p>
    </UCard>

    <UCard v-if="env">
      <template #header><h2 class="font-semibold">{{ t('general.environment') }}</h2></template>
      <dl class="grid grid-cols-[14rem_1fr] gap-y-2 text-sm">
        <dt class="text-muted">{{ t('general.keepQuery') }}</dt><dd>{{ env.keep_query_strings ? t('common.yes') : t('general.noRemoved') }}</dd>
        <dt class="text-muted">{{ t('general.limitIp') }}</dt><dd class="tabular">{{ t('general.perMinute', { n: num(env.rate_limit_ip) }) }}</dd>
        <dt class="text-muted">{{ t('general.limitKey') }}</dt><dd class="tabular">{{ t('general.perMinute', { n: num(env.rate_limit_key) }) }}</dd>
      </dl>
      <p class="mt-3 text-xs text-muted">{{ t('general.envNote') }}</p>
    </UCard>

    <div class="flex justify-end"><UButton type="submit" :label="t('common.save')" :loading="saving" /></div>
  </form>
  <div v-else class="space-y-3"><USkeleton v-for="i in 3" :key="i" class="h-32" /></div>
</template>
