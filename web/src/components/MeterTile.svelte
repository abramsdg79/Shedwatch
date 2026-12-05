<script lang="ts">
  import { tick } from 'svelte'
  import { daysText, tileTone } from '../lib/meter'
  import { meterStore } from '../lib/meter.svelte'
  import { go } from '../lib/route.svelte'

  $effect(() => meterStore.load())

  const view = $derived(meterStore.view)
  const tone = $derived(view ? tileTone(view) : 'none')

  async function open() {
    go({ tab: 'energy' })
    // the panel mounts with the tab: wait for it, then bring it into view
    for (let i = 0; i < 20; i++) {
      await tick()
      const el = document.getElementById('meter')
      if (el) return el.scrollIntoView({ behavior: 'smooth', block: 'start' })
      await new Promise((r) => setTimeout(r, 50))
    }
  }
</script>

{#if view && view.estimate && tone !== 'none'}
  <button type="button" class="meter panel {tone}" title="Open the prepaid meter in Energy" onclick={open}>
    <span class="label">Prepaid meter</span>
    <span class="value mono">~{view.estimate.mid.toFixed(0)} <span class="unit">kWh</span></span>
    <span class="days">{view.forecast ? daysText(view.forecast) : 'no forecast yet'}</span>
  </button>
{/if}

<style>
  .meter {
    position: relative;
    font: inherit;
    text-align: left;
    color: inherit;
    cursor: pointer;
    border-radius: 12px;
    padding: 12px 16px;
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 12px;
    overflow: hidden;
    width: 100%;
    transition: border-color 0.15s;
  }
  .meter::before {
    content: '';
    position: absolute;
    inset: 0 auto 0 0;
    width: 3px;
    background: var(--c);
    opacity: 0.85;
  }
  .meter:hover {
    border-color: var(--line-strong);
  }
  .meter:focus-visible {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }
  .ok {
    --c: var(--batt);
  }
  .warn {
    --c: var(--pv);
  }
  .bad {
    --c: var(--bad);
  }
  .label {
    font-size: 0.8125rem;
    color: var(--muted);
  }
  .value {
    color: var(--c);
    font-size: 1.125rem;
    font-weight: 700;
  }
  .unit {
    font-size: 0.8125rem;
    font-weight: 500;
    color: var(--muted);
  }
  .days {
    font-size: 0.8125rem;
    color: var(--c);
  }
</style>
