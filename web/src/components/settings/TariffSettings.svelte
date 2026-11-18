<script lang="ts">
  import { untrack } from 'svelte'
  import { tidyTariffs } from '../../lib/settingsForm'
  import type { SettingsSource, Tariff } from '../../lib/types'
  import SectionHead from './SectionHead.svelte'

  interface Props {
    value: Tariff[]
    source: SettingsSource
    onSave: (v: Tariff[]) => Promise<void>
    onReset: () => Promise<void>
  }
  let { value, source, onSave, onReset }: Props = $props()

  let ts = $state<Tariff[]>(untrack(() => structuredClone($state.snapshot(value)) as Tariff[]))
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

  const today = () => {
    const d = new Date()
    return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
  }
  const blank = (): Tariff => ({ from: today(), vat: 0.15, fixed_monthly: 0, fixed_daily: 0, blocks: [[0, 0]] })
</script>

<section class="panel" aria-label="Tariff">
  <SectionHead title="Prepaid tariff" {source} {busy} onReset={() => run(onReset)} />
  <p class="hint">For the cost card and the night planner. Add a tariff each time the rates change; each applies from its date.</p>
  <form
    onsubmit={(e) => {
      e.preventDefault()
      run(() => onSave(tidyTariffs(ts)))
    }}
  >
    {#each ts as t, i (i)}
      <fieldset class="part">
        <label>From <input type="date" bind:value={t.from} required /></label>
        <label>VAT (0.15 = 15%) <input type="number" min="0" max="0.99" step="0.01" bind:value={t.vat} /></label>
        <label>Fixed R/month <input type="number" min="0" step="any" bind:value={t.fixed_monthly} /></label>
        <label>Fixed R/day <input type="number" min="0" step="any" bind:value={t.fixed_daily} /></label>
        <div class="blocks">
          <span class="sub">Monthly blocks: kWh in the block, then R/kWh excl. VAT (the last block's size is ignored)</span>
          {#each t.blocks as blk, j (j)}
            <div class="block">
              <input type="number" min="0" step="any" bind:value={blk[0]} aria-label="Block {j + 1} kWh" />
              <input type="number" min="0" step="any" bind:value={blk[1]} aria-label="Block {j + 1} price" />
              <button type="button" class="remove" onclick={() => t.blocks.splice(j, 1)} aria-label="Remove block {j + 1}">×</button>
            </div>
          {/each}
          <button type="button" class="add" onclick={() => t.blocks.push([0, 0])}>+ Add block</button>
        </div>
        <button type="button" class="remove" onclick={() => ts.splice(i, 1)}>Remove tariff</button>
      </fieldset>
    {/each}
    <button type="button" class="add" onclick={() => ts.push(blank())}>+ Add tariff</button>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="actions"><button type="submit" class="primary" disabled={busy}>Save tariff</button></div>
  </form>
</section>
