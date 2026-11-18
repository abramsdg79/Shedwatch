<script lang="ts">
  import { batteryStore } from '../lib/battery.svelte'
  import { capacityState } from '../lib/battery'
  import { power } from '../lib/format'
  import { clock, duration, runtime } from '../lib/runtime'
  import type { Reading } from '../lib/types'

  interface Props {
    reading: Reading | null
    now: number
  }
  let { reading, now }: Props = $props()

  const LOADS = [500, 1000, 1500, 2000, 3000]
  const b = $derived(batteryStore.resolved)
  const cap = $derived(capacityState(batteryStore.system !== null, b.capacityKwh))
  const efficiency = $derived(batteryStore.efficiency)
  const rows = $derived(
    reading
      ? LOADS.map((w) => ({
          w,
          r: runtime({ soc: reading.battery_soc, floor: b.floor, capacityKwh: b.capacityKwh, efficiency, drawW: w, now }),
        }))
      : [],
  )
</script>

<section class="table panel" aria-labelledby="rt-h">
  <h2 id="rt-h">Runtime by load <span>estimates from {reading ? `${reading.battery_soc}%` : 'now'} down to the {b.floor}% shutdown</span></h2>
  {#if !reading}
    <p class="muted">Waiting for a reading…</p>
  {:else if cap === 'loading'}
    <p class="muted">Loading…</p>
  {:else if cap === 'missing'}
    <p class="muted">Add your batteries in the Settings tab (or set battery_kwh in config.toml) to see runtime, or enter a size in the night planner below.</p>
  {:else}
    <table>
      <thead><tr><th scope="col">Steady load</th><th scope="col">Lasts about</th><th scope="col">Until about</th></tr></thead>
      <tbody>
        {#each rows as { w, r } (w)}
          <tr>
            <td class="mono">{power(w)}</td>
            <td>{r.state === 'ok' ? `≈ ${duration(r.minutes!)}` : 'at the floor'}</td>
            <td class="mono">{r.state === 'ok' ? clock(r.until!) : '—'}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
</section>

<style>
  .table {
    border-radius: 16px;
    padding: 14px 16px;
    min-width: 0;
  }
  h2 {
    margin: 0 0 10px;
    font-size: 0.9375rem;
    font-weight: 600;
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 2px 10px;
  }
  h2 span {
    font-weight: 400;
    font-size: 0.8125rem;
    color: var(--muted);
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 0.8125rem;
  }
  th {
    text-align: left;
    font-weight: 500;
    color: var(--muted);
    padding: 4px 8px 6px 0;
    border-bottom: 1px solid var(--line);
  }
  td {
    padding: 6px 8px 6px 0;
    border-bottom: 1px solid var(--line);
  }
  tr:last-child td {
    border-bottom: 0;
  }
  .muted {
    margin: 0;
    font-size: 0.875rem;
    color: var(--muted);
  }
</style>
