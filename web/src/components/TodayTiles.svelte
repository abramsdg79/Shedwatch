<script lang="ts">
  import type { Metric, View } from '../lib/analysis'
  import { kwh } from '../lib/format'
  import type { Reading } from '../lib/types'

  interface Props {
    reading: Reading | null
    now: number
    /** what the Energy panel shows, null when it is closed */
    selected: View | null
    onselect: (m: Metric) => void
  }
  let { reading, now, selected, onselect }: Props = $props()

  const tiles = $derived([
    { key: 'pv', label: 'Solar', colour: 'var(--pv)', v: reading?.day_pv_kwh },
    { key: 'load', label: 'Home', colour: 'var(--load)', v: reading?.day_load_kwh },
    { key: 'import', label: 'Grid import', colour: 'var(--grid)', v: reading?.day_grid_import_kwh },
    { key: 'export', label: 'Grid export', colour: 'var(--grid)', v: reading?.day_grid_export_kwh },
    { key: 'charge', label: 'Battery charged', colour: 'var(--batt)', v: reading?.day_battery_charge_kwh },
    { key: 'discharge', label: 'Battery discharged', colour: 'var(--batt)', v: reading?.day_battery_discharge_kwh },
  ] as const)

  const today = $derived(new Date(now).toLocaleDateString(undefined, { weekday: 'long', day: 'numeric', month: 'long' }))

  function parts(v: number | undefined): [string, string] {
    if (v === undefined) return ['–', 'kWh']
    const [num, unit] = kwh(v).split(' ')
    return [num, unit]
  }
</script>

<section class="today" aria-labelledby="today-h">
  <h2 id="today-h">Today <span>{today}</span></h2>
  <div class="tiles">
    {#each tiles as t (t.label)}
      {@const [num, unit] = parts(t.v)}
      <button
        type="button"
        class="tile panel"
        style:--c={t.colour}
        aria-pressed={selected === t.key}
        title={selected === t.key ? 'Close the daily history' : `Show daily ${t.label.toLowerCase()} history`}
        onclick={() => onselect(t.key)}
      >
        <span class="label">{t.label} <span class="more" aria-hidden="true">{selected === t.key ? '▴' : '▾'}</span></span>
        <span class="value mono"><span class="num">{num}</span> <span class="unit">{unit}</span></span>
      </button>
    {/each}
  </div>
</section>

<style>
  .today {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  h2 {
    margin: 0 0 12px;
    font-size: 0.9375rem;
    font-weight: 600;
    display: flex;
    align-items: baseline;
    gap: 10px;
  }
  h2 span {
    font-weight: 400;
    font-size: 0.8125rem;
    color: var(--muted);
  }
  .tiles {
    flex: 1;
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    grid-auto-rows: 1fr;
    gap: 10px;
  }
  .tile {
    position: relative;
    font: inherit;
    text-align: left;
    color: inherit;
    cursor: pointer;
    transition: border-color 0.15s, background-color 0.15s;
    border-radius: 12px;
    padding: 14px 16px 16px;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    gap: 12px;
    overflow: hidden;
  }
  .tile::before {
    content: '';
    position: absolute;
    inset: 0 auto 0 0;
    width: 3px;
    background: var(--c);
    opacity: 0.85;
  }
  .tile:hover {
    border-color: var(--line-strong);
  }
  .tile[aria-pressed='true'] {
    border-color: var(--c);
    background: var(--panel-2);
  }
  .tile:focus-visible {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }
  .label {
    display: flex;
    justify-content: space-between;
    font-size: 0.8125rem;
    color: var(--muted);
  }
  .more {
    color: var(--faint);
    font-size: 0.6875rem;
    opacity: 0;
    transition: opacity 0.15s;
  }
  .tile:hover .more,
  .tile[aria-pressed='true'] .more {
    opacity: 1;
  }
  .value {
    color: var(--c);
    white-space: nowrap;
  }
  .num {
    font-size: clamp(1.375rem, 1.1rem + 1vw, 1.75rem);
    font-weight: 700;
    letter-spacing: -0.02em;
  }
  .unit {
    font-size: 0.8125rem;
    font-weight: 500;
    color: var(--muted);
  }
</style>
