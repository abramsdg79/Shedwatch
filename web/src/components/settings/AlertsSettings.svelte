<script lang="ts">
  import { untrack } from 'svelte'
  import { parseThresholds, tidyAlerts } from '../../lib/settingsForm'
  import type { AlertsSettings, SettingsSource } from '../../lib/types'
  import SectionHead from './SectionHead.svelte'

  interface Props {
    value: AlertsSettings
    source: SettingsSource
    onSave: (v: AlertsSettings) => Promise<void>
    onReset: () => Promise<void>
  }
  let { value, source, onSave, onReset }: Props = $props()

  let a = $state<AlertsSettings>(untrack(() => structuredClone($state.snapshot(value)) as AlertsSettings))
  let thresholds = $state(untrack(() => value.soc_thresholds.join(', ')))
  let busy = $state(false)
  let error = $state<string | null>(null)

  async function run(f: () => Promise<void>) {
    busy = true
    error = null
    try {
      await f()
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    } finally {
      busy = false
    }
  }

  function save() {
    const t = parseThresholds(thresholds)
    if (!t) {
      error = 'SoC alert levels: whole numbers from 1 to 99, separated by commas.'
      return
    }
    run(() => onSave(tidyAlerts({ ...a, soc_thresholds: t })))
  }
</script>

<section class="panel" aria-label="Alerts">
  <SectionHead title="Alerts" {source} {busy} onReset={() => run(onReset)} />
  <form
    onsubmit={(e) => {
      e.preventDefault()
      save()
    }}
  >
    <div class="grid">
      <label>Grid change must last (s) <input type="number" min="1" step="1" bind:value={a.grid_debounce_s} /></label>
      <label>SoC alert levels (%) <input bind:value={thresholds} placeholder="50, 20" /></label>
      <label>SoC hysteresis (%) <input type="number" min="1" step="1" bind:value={a.soc_hysteresis} /></label>
      <label>No reading for (s) <input type="number" min="1" step="1" bind:value={a.comms_lost_after_s} /></label>
    </div>
    <div class="checks">
      <label class="check"><input type="checkbox" bind:checked={a.soc_notify_recovery} /> Tell me when the SoC recovers</label>
      <label class="check"><input type="checkbox" bind:checked={a.faults} /> Inverter fault alerts</label>
      <label class="check"
        ><input type="checkbox" bind:checked={a.outage_runtime} /> During an outage, warn when runtime drops below
        <input class="inline" type="number" min="1" max="600" step="1" bind:value={a.outage_runtime_min} aria-label="Minutes" /> min</label
      >
      <label class="check"
        ><input type="checkbox" bind:checked={a.evening_check} /> Evening "backup short tonight" check at
        <input class="inline" type="time" bind:value={a.evening_check_at} aria-label="Evening check time" /></label
      >
      <label class="check"
        ><input type="checkbox" bind:checked={a.daily_summary} /> Daily summary at
        <input class="inline" type="time" bind:value={a.daily_summary_at} aria-label="Daily summary time" /></label
      >
    </div>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="actions"><button type="submit" class="primary" disabled={busy}>Save alerts</button></div>
  </form>
</section>
