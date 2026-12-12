<script setup lang="ts">
definePageMeta({ admin: true })
interface Settings { retention_raw_days: number; retention_hourly_days: number; noise_hosts: string[] }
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
    toast.add({ title: 'Einstellungen gespeichert', color: 'success', icon: 'i-lucide-check' })
  } catch (e) {
    toast.add({ title: 'Speichern fehlgeschlagen', description: errorMessage(e), color: 'error' })
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <UAlert v-if="error" color="error" variant="subtle" :title="error" />
  <form v-else-if="settings" class="space-y-6" @submit.prevent="save">
    <UCard>
      <template #header><h2 class="font-semibold">Aufbewahrung</h2></template>
      <div class="grid gap-4 sm:grid-cols-2">
        <UFormField label="Rohdaten (Reports)" help="Einzelne Reports mit allen Details. 1–3650 Tage.">
          <UInputNumber v-model="settings.retention_raw_days" :min="1" :max="3650" class="w-full" />
        </UFormField>
        <UFormField label="Stunden-Rollups" help="Für Diagramme über lange Zeiträume. 7–3650 Tage.">
          <UInputNumber v-model="settings.retention_hourly_days" :min="7" :max="3650" class="w-full" />
        </UFormField>
      </div>
      <p class="mt-3 text-xs text-muted">Minuten-Rollups werden nach 8 Tagen gelöscht. Die Bereinigung läuft stündlich in kleinen Schritten.</p>
    </UCard>

    <UCard>
      <template #header><h2 class="font-semibold">Rauschen</h2></template>
      <UFormField label="Noise-Hosts" help="Blockierte Hosts, die als Rauschen gelten (z. B. von Erweiterungen oder Adware eingeschleust). Gilt für neue Reports. Wildcard: *.example.com">
        <UInputTags v-model="settings.noise_hosts" placeholder="*.adserver.example" class="w-full" />
      </UFormField>
      <p class="mt-3 text-xs text-muted">Browser-Erweiterungen (chrome-extension:, moz-extension:, safari-web-extension:) gelten immer als Rauschen.</p>
    </UCard>

    <UCard v-if="env">
      <template #header><h2 class="font-semibold">Aus der Umgebung</h2></template>
      <dl class="grid grid-cols-[14rem_1fr] gap-y-2 text-sm">
        <dt class="text-muted">Query-Strings behalten</dt><dd>{{ env.keep_query_strings ? 'ja' : 'nein (entfernt)' }}</dd>
        <dt class="text-muted">Limit pro IP</dt><dd class="tabular">{{ num(env.rate_limit_ip) }} Requests/Min</dd>
        <dt class="text-muted">Limit pro Key</dt><dd class="tabular">{{ num(env.rate_limit_key) }} Requests/Min</dd>
      </dl>
      <p class="mt-3 text-xs text-muted">Geändert über KEEP_QUERY_STRINGS, RATE_LIMIT_IP und RATE_LIMIT_KEY in der .env.</p>
    </UCard>

    <div class="flex justify-end"><UButton type="submit" label="Speichern" :loading="saving" /></div>
  </form>
  <div v-else class="space-y-3"><USkeleton v-for="i in 3" :key="i" class="h-32" /></div>
</template>
