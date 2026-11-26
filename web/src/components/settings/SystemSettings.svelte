<script lang="ts">
  import { untrack } from 'svelte'
  import { blankBattery, blankInverter, blankSolar, setLocation, tidySystem } from '../../lib/settingsForm'
  import type { SettingsSource, SystemSettings } from '../../lib/types'
  import SectionHead from './SectionHead.svelte'

  interface Props {
    value: SystemSettings
    source: SettingsSource
    onSave: (v: SystemSettings) => Promise<void>
    onReset: () => Promise<void>
  }
  let { value, source, onSave, onReset }: Props = $props()

  // An editable copy of what was loaded.
  let s = $state<SystemSettings>(untrack(() => structuredClone($state.snapshot(value)) as SystemSettings))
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
</script>

<section class="panel" aria-label="System">
  <SectionHead title="System" {source} {busy} onReset={() => run(onReset)} />
  <form
    onsubmit={(e) => {
      e.preventDefault()
      run(() => onSave(tidySystem(s)))
    }}
  >
    <div class="grid">
      <label class="wide">Name <input bind:value={s.name} maxlength="40" placeholder="Shedwatch" /></label>
      <label class="wide">Location <input bind:value={() => s.location, (v) => setLocation(s, v)} maxlength="100" placeholder="Suburb, Province" /></label>
      <p class="hint wide">For the morning forecast; looked up when you save.</p>
      <label>Latitude <input type="number" step="any" bind:value={s.latitude} /></label>
      <label>Longitude <input type="number" step="any" bind:value={s.longitude} /></label>
      {#if s.location_label}<p class="hint wide">Found: {s.location_label}</p>{/if}
    </div>

    <h3>Inverters</h3>
    {#each s.inverter as v, i (i)}
      <fieldset class="part">
        <label>Make <input bind:value={v.make} placeholder="Sunsynk" /></label>
        <label>Model <input bind:value={v.model} placeholder="5K-SG01LP1" /></label>
        <label>Rating (kW) <input type="number" step="any" min="0" bind:value={v.rated_kw} /></label>
        <label>How many <input type="number" min="1" step="1" bind:value={v.count} /></label>
        <label>Installed <input type="date" bind:value={v.installed} /></label>
        <label>Warranty until <input type="date" bind:value={v.warranty_until} /></label>
        <button type="button" class="remove" onclick={() => s.inverter.splice(i, 1)} aria-label="Remove inverter {i + 1}">Remove</button>
      </fieldset>
    {/each}
    <button type="button" class="add" onclick={() => s.inverter.push(blankInverter())}>+ Add inverter</button>

    <h3>Batteries</h3>
    {#each s.battery as b, i (i)}
      <fieldset class="part">
        <label>Make <input bind:value={b.make} placeholder="Hubble" /></label>
        <label>Model <input bind:value={b.model} placeholder="AM-2" /></label>
        <label>kWh each <input type="number" step="any" min="0" bind:value={b.kwh} /></label>
        <label>How many <input type="number" min="1" step="1" bind:value={b.count} /></label>
        <label>Installed <input type="date" bind:value={b.installed} /></label>
        <label>Warranty until <input type="date" bind:value={b.warranty_until} /></label>
        <button type="button" class="remove" onclick={() => s.battery.splice(i, 1)} aria-label="Remove battery {i + 1}">Remove</button>
      </fieldset>
    {/each}
    <button type="button" class="add" onclick={() => s.battery.push(blankBattery())}>+ Add battery</button>

    <h3>Solar strings</h3>
    {#each s.solar as p, i (i)}
      <fieldset class="part">
        <label>Name <input bind:value={p.name} placeholder="PV{i + 1}" /></label>
        <label>Panels <input type="number" min="1" step="1" bind:value={p.panels} /></label>
        <label>Panel (W) <input type="number" min="0" step="any" bind:value={p.panel_w} /></label>
        <label>Facing <input bind:value={p.facing} placeholder="North" /></label>
        <label>Installed <input type="date" bind:value={p.installed} /></label>
        <label>Warranty until <input type="date" bind:value={p.warranty_until} /></label>
        <button type="button" class="remove" onclick={() => s.solar.splice(i, 1)} aria-label="Remove solar string {i + 1}">Remove</button>
      </fieldset>
    {/each}
    <button type="button" class="add" onclick={() => s.solar.push(blankSolar())}>+ Add solar string</button>

    <h3>Totals and battery settings</h3>
    <p class="hint">Leave a total blank to work it out from the parts above.</p>
    <div class="grid">
      <label>Inverter rating (W) <input type="number" min="0" step="any" bind:value={s.inverter_w} placeholder="auto" /></label>
      <label>Usable battery (kWh) <input type="number" min="0" step="any" bind:value={s.battery_kwh} placeholder="auto" /></label>
      <label>Solar size (kWp) <input type="number" min="0" step="any" bind:value={s.pv_kwp} placeholder="auto" /></label>
      <label>Shutdown SoC (%) <input type="number" min="0" max="90" step="1" bind:value={s.shutdown_soc} placeholder="20" /></label>
      <label>Efficiency <input type="number" min="0.5" max="1" step="0.01" bind:value={s.efficiency} placeholder="0.92" /></label>
    </div>

    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="actions"><button type="submit" class="primary" disabled={busy}>Save system</button></div>
  </form>
</section>
