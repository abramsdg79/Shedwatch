<script lang="ts">
  import { batteryStore } from '../lib/battery.svelte'
  import { power } from '../lib/format'
  import { live } from '../lib/live.svelte'
  import { nightsStore } from '../lib/nights.svelte'
  import { clock, drawEfficiency, duration, hmm, meanSince, rollingMean, runtime, WINDOW_MS } from '../lib/runtime'
  import type { Reading } from '../lib/types'

  interface Props {
    reading: Reading | null
    now: number
    /** server ms the current outage began, when the grid is down */
    downSince: number | null
    /** on the Battery tab, where the night planner is below */
    plannerBelow?: boolean
  }
  let { reading, now, downSince, plannerBelow = false }: Props = $props()

  // the same 7-day typical night on every tab (the views start nightsStore)
  const typicalW = $derived(nightsStore.typicalW)

  const SOURCE = { input: 'entered in the night planner', config: 'from config.toml', estimate: 'estimated from discharge data' }
  const FLOOR_SOURCE = { input: 'entered in the night planner', inverter: 'read from the inverter', config: 'from config.toml' }

  const outage = $derived(reading !== null && !reading.grid_connected)
  const b = $derived(batteryStore.resolved)
  const efficiency = $derived(batteryStore.efficiency)
  // During an outage, the battery's actual discharge since the grid went down
  // (idle or charging samples from before would dilute it); otherwise what it
  // would supply if the grid failed now.
  const drawW = $derived(
    outage ? meanSince(live.dischargeBuf, now, WINDOW_MS, live.gridDownAt) : rollingMean(live.drawBuf, now, WINDOW_MS),
  )

  const at = (w: number | null, eff: number) =>
    reading ? runtime({ soc: reading.battery_soc, floor: b.floor, capacityKwh: b.capacityKwh, efficiency: eff, drawW: w, now }) : null
  // The outage draw is the battery's own discharge (battery_w), which already
  // includes the conversion losses, so no efficiency is applied to it (that
  // would count the losses twice). The load-based draws (now, and the typical
  // night) are what the home uses, so they keep it.
  const current = $derived(at(drawW, drawEfficiency(outage ? 'battery' : 'load', efficiency)))
  const typical = $derived(typicalW === null ? null : at(typicalW, drawEfficiency('load', efficiency)))
</script>

<section class="runtime panel" class:outage aria-labelledby="runtime-h">
  {#if outage}
    <h2 id="runtime-h" class="headline">
      <span>Grid down{#if downSince !== null}{' '}<span class="mono">{hmm(now - downSince)}</span>{/if}</span>
      {#if current?.state === 'ok'}
        <span><span class="sep">·</span> ≈ {duration(current.minutes!)} left</span>
        <span><span class="sep">·</span> until about {clock(current.until!)}</span>
      {:else if current?.state === 'solar' && drawW !== null}
        <span><span class="sep">·</span> solar is covering the home</span>
      {:else if current?.state === 'at-floor'}
        <span><span class="sep">·</span> battery at the {b.floor}% shutdown</span>
      {/if}
    </h2>
  {:else}
    <h2 id="runtime-h">Backup runtime</h2>
  {/if}

  {#if !reading || !current}
    <p class="muted">Waiting for a reading…</p>
  {:else if current.state === 'no-capacity' && batteryStore.system === null}
    <!-- no analysis fed yet: battery_kwh from config.toml is not known yet -->
    <p class="soc"><span class="mono">{reading.battery_soc}%</span></p>
    <p class="muted">Loading…</p>
  {:else if current.state === 'no-capacity'}
    <p class="soc"><span class="mono">{reading.battery_soc}%</span></p>
    <p class="muted">Add your batteries in the Settings tab (or set battery_kwh in config.toml) to see runtime, or enter a size in the night planner {plannerBelow ? 'below' : 'on the Battery tab'}.</p>
  {:else}
    <p class="soc">
      <span class="mono">{reading.battery_soc}%</span>
      <span class="sep">·</span>
      {#if current.state === 'at-floor'}at or below the {b.floor}% shutdown{:else}≈ {current.availableKwh.toFixed(1)} kWh above the {b.floor}% shutdown{/if}
    </p>
    {#if current.state !== 'at-floor'}
      <dl>
        <div>
          <dt>{outage ? 'At the battery draw' : 'At the current draw'}{#if current.state === 'ok'}{' '}<span class="mono">({power(drawW!)})</span>{/if}</dt>
          <dd>
            {#if current.state === 'ok'}≈ {duration(current.minutes!)} <span class="faint">→ about {clock(current.until!)}</span>{:else if drawW === null}<span class="faint">no recent readings</span>{:else}Solar is covering the home{/if}
          </dd>
        </div>
        <div>
          <dt>At a typical night ({#if typicalW !== null}<span class="mono">{power(typicalW)}</span>{', '}{/if}last 7 days)</dt>
          <dd>
            {#if typical?.state === 'ok'}≈ {duration(typical.minutes!)}{:else if typicalW === null}<span class="faint">no complete night yet</span>{:else}—{/if}
          </dd>
        </div>
      </dl>
    {/if}
    <div class="barrow">
      <div
        class="bar"
        role="img"
        aria-label="Battery {reading.battery_soc}%, shutdown at {b.floor}%"
        style:--soc="{Math.min(100, Math.max(0, reading.battery_soc))}%"
        style:--floor="{Math.min(100, Math.max(0, b.floor))}%"
      >
        <span class="fill"></span><span class="floor"></span>
      </div>
      <span class="floor-label">floor {b.floor}%</span>
    </div>
    <p class="note">
      Estimates. Floor {b.floor}% {FLOOR_SOURCE[b.floorSource]}; {b.capacityKwh!.toFixed(1)} kWh {SOURCE[b.capacitySource!]};
      {Math.round(efficiency * 100)}% efficiency{outage ? ' (not applied to the measured battery discharge, which includes its losses)' : ''}; draw averaged over 5 min{outage ? ' (since the grid went down)' : ''}{typicalW !== null ? `; typical night = median night load over the last 7 days` : ''}.
    </p>
  {/if}
</section>

<style>
  .runtime {
    border-radius: 16px;
    padding: 14px 16px 14px;
    min-width: 0;
    display: grid;
    gap: 8px;
  }
  .runtime.outage {
    border-color: #f59e0b;
    background: color-mix(in srgb, #f59e0b 9%, var(--panel));
  }
  h2 {
    margin: 0;
    font-size: 0.9375rem;
    font-weight: 600;
    display: flex;
    align-items: baseline;
    gap: 10px;
  }
  .outage h2 {
    color: #f59e0b;
  }
  .outage h2 .sep {
    color: inherit;
    opacity: 0.6;
  }
  p {
    margin: 0;
  }
  h2.headline {
    flex-wrap: wrap;
    gap: 0 6px;
    font-size: 1.125rem;
    font-weight: 700;
    letter-spacing: -0.01em;
  }
  .barrow {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .barrow .bar {
    flex: 1;
  }
  .floor-label {
    font-size: 0.75rem;
    color: var(--muted);
    white-space: nowrap;
  }
  .soc {
    font-size: 0.875rem;
    color: var(--muted);
  }
  .soc .mono {
    color: var(--batt);
    font-weight: 700;
    font-size: 1.125rem;
  }
  .sep {
    color: var(--faint);
    margin: 0 2px;
  }
  dl {
    margin: 0;
    display: grid;
    gap: 6px;
  }
  dl div {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 2px 12px;
    font-size: 0.8125rem;
  }
  dt {
    color: var(--muted);
  }
  dd {
    margin: 0;
    font-weight: 600;
  }
  .faint {
    color: var(--faint);
    font-weight: 400;
  }
  .muted {
    font-size: 0.875rem;
    color: var(--muted);
  }
  .bar {
    position: relative;
    height: 8px;
    border-radius: 4px;
    background: var(--panel-2);
    border: 1px solid var(--line);
    margin-top: 2px;
  }
  .fill {
    position: absolute;
    inset: 0 auto 0 0;
    width: var(--soc);
    border-radius: 4px;
    background: var(--batt);
    opacity: 0.8;
  }
  .floor {
    position: absolute;
    top: -4px;
    bottom: -4px;
    left: var(--floor);
    width: 2px;
    background: var(--bad);
  }
  .note {
    font-size: 0.6875rem;
    line-height: 1.4;
    color: var(--faint);
  }
</style>
