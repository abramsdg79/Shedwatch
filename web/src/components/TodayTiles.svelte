<script lang="ts">
  import { kwh } from '../lib/format'
  import type { Reading } from '../lib/types'

  let { reading, now }: { reading: Reading | null; now: number } = $props()

  const tiles = $derived([
    { label: 'Solar', colour: 'var(--pv)', v: reading?.day_pv_kwh },
    { label: 'Home', colour: 'var(--load)', v: reading?.day_load_kwh },
    { label: 'Grid import', colour: 'var(--grid)', v: reading?.day_grid_import_kwh },
    { label: 'Grid export', colour: 'var(--grid)', v: reading?.day_grid_export_kwh },
    { label: 'Battery charged', colour: 'var(--batt)', v: reading?.day_battery_charge_kwh },
    { label: 'Battery discharged', colour: 'var(--batt)', v: reading?.day_battery_discharge_kwh },
  ])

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
      <div class="tile panel" style:--c={t.colour}>
        <div class="label">{t.label}</div>
        <div class="value mono"><span class="num">{num}</span> <span class="unit">{unit}</span></div>
      </div>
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
  .label {
    font-size: 0.8125rem;
    color: var(--muted);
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
