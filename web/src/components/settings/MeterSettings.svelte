<script lang="ts">
  import { defaultFloor, numText, validMeterSettings } from '../../lib/meter'
  import { meterStore } from '../../lib/meter.svelte'
  import { meterApi } from '../../lib/meterApi'

  $effect(() => meterStore.load())

  const view = $derived(meterStore.view)
  let enabled = $state(true)
  let floor = $state('')
  let warnDays = $state(7)
  let remindDays = $state(3)
  let loaded = false
  let busy = $state(false)
  let error = $state<string | null>(null)
  let saved = $state(false)

  // fill the form once, when the settings first arrive
  $effect(() => {
    const s = view?.settings
    if (!s || loaded) return
    loaded = true
    enabled = s.enabled
    floor = numText(s.floor_kwh)
    warnDays = s.warn_days
    remindDays = s.remind_days
  })

  const def = $derived(view ? defaultFloor(view) : null)
  const placeholder = $derived(def === null ? 'default' : `default: ${def} kWh`)

  async function save() {
    error = null
    saved = false
    const v = validMeterSettings({ enabled, floor, warn_days: warnDays, remind_days: remindDays })
    if (!v.ok) {
      error = v.error
      return
    }
    busy = true
    try {
      await meterApi.putSettings(v.settings)
      await meterStore.reload()
      saved = true
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    } finally {
      busy = false
    }
  }
</script>

<section class="panel" aria-labelledby="meter-set-h">
  <div class="head"><h2 id="meter-set-h">Prepaid meter</h2></div>
  {#if !view}
    <p class="hint">{meterStore.failed ? 'Could not load the meter settings.' : 'Loading…'}</p>
  {:else}
    <form
      onsubmit={(e) => {
        e.preventDefault()
        void save()
      }}
    >
      <div class="checks">
        <label class="check"><input type="checkbox" bind:checked={enabled} /> Track the prepaid meter</label>
      </div>
      <div class="grid">
        <label>Floor (kWh) <input type="text" inputmode="decimal" autocomplete="off" bind:value={floor} {placeholder} /></label>
        <label>Warning days <input type="number" min="0.1" max="30" step="any" bind:value={warnDays} /></label>
        <label>Reminder days <input type="number" min="0.1" max="30" step="any" bind:value={remindDays} /></label>
      </div>
      <p class="hint">Leave the floor empty to use the default. Warn when the forecast is within the warning days; remind within the reminder days.</p>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      {#if saved}<p class="ok" role="status">Saved.</p>{/if}
      <div class="actions"><button type="submit" class="primary" disabled={busy}>Save prepaid meter</button></div>
    </form>
  {/if}
</section>

<style>
  .head {
    margin-bottom: 12px;
  }
  h2 {
    margin: 0;
    font-size: 0.9375rem;
    font-weight: 600;
  }
</style>
