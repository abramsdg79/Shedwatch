<script lang="ts">
  import { onMount } from 'svelte'
  import { api } from '../lib/api'
  import { MAX_EVENTS, clockDrift, clockRead, driftText, eventCount, extremesPartialSince, faultCodes, faultHex, sparkSegments, stateName } from '../lib/health'
  import { live } from '../lib/live.svelte'
  import { clock } from '../lib/runtime'
  import type { Health, MinMax, Sample, SettingsSnapshot } from '../lib/types'

  interface Props {
    snapshot: SettingsSnapshot | null
  }
  let { snapshot }: Props = $props()

  const DAY_S = 86_400
  /** health and sparklines refresh this often while shown */
  const REFRESH_MS = 5 * 60_000
  /** sag/swell times listed per kind (the counts cover them all) */
  const LIST_MAX = 5

  type Period = 'today' | '7d'
  let period = $state<Period>('today')
  let health = $state.raw<Health | null>(null)
  let failed = $state(false)
  let spark = $state.raw<Sample[] | null>(null)
  let sparkFrom = $state(0)
  let sparkTo = $state(0)

  function periodFrom(p: Period, nowS: number): number {
    if (p === '7d') return nowS - 7 * DAY_S
    const d = new Date()
    d.setHours(0, 0, 0, 0) // local midnight: the browser owns the time zone
    return Math.floor(d.getTime() / 1000)
  }

  let seq = 0
  async function loadHealth(p: Period) {
    const id = ++seq
    const now = Math.floor(Date.now() / 1000)
    try {
      const h = await api.health(periodFrom(p, now), now)
      if (id !== seq) return
      health = h
      failed = false
    } catch (err) {
      if (id !== seq) return
      console.warn('could not load inverter health', err)
      failed = true
    }
  }

  async function loadSpark() {
    const now = Math.floor(Date.now() / 1000)
    try {
      spark = await api.history(now - DAY_S, now, 288)
      sparkFrom = now - DAY_S
      sparkTo = now
    } catch (err) {
      console.warn('could not load the 24 h history', err)
      spark ??= []
    }
  }

  $effect(() => {
    loadHealth(period)
  })

  onMount(() => {
    loadSpark()
    const id = setInterval(() => {
      loadHealth(period)
      loadSpark()
    }, REFRESH_MS)
    return () => clearInterval(id)
  })

  const r = $derived(live.reading)
  const drift = $derived(snapshot?.clock ? clockDrift(snapshot.clock, snapshot.ts_ms) : NaN)
  // The inverter's full date and time, shown only when it is off.
  const read = $derived(snapshot?.clock && Math.abs(drift) > 60 ? clockRead(snapshot.clock, snapshot.ts_ms) : null)

  const fix = (v: number | null | undefined, d: number, unit: string) =>
    v == null || !Number.isFinite(v) ? '—' : `${v.toFixed(d)}${unit}`
  const range = (m: MinMax | null, d: number, unit: string) =>
    m ? `${m.min.toFixed(d)} – ${m.max.toFixed(d)}${unit}` : '—'

  const rows = $derived(
    health
      ? [
          { label: 'Battery voltage', v: range(health.battery_v, 1, '\u00a0V') },
          { label: 'Battery temperature', v: range(health.battery_temp_c, 0, '\u00a0°C') },
          { label: 'DC temperature', v: range(health.dc_temp_c, 0, '\u00a0°C') },
          { label: 'Heatsink temperature', v: range(health.radiator_temp_c, 0, '\u00a0°C') },
          { label: 'Grid voltage', v: range(health.grid_v, 0, '\u00a0V') },
          { label: 'Grid frequency', v: range(health.grid_hz, 2, '\u00a0Hz') },
        ]
      : [],
  )
  const empty = $derived(health !== null && health.battery_v === null)
  const partialSince = $derived(health ? extremesPartialSince(health) : null)
  const sinceText = (ts: number) => {
    const d = new Date(ts * 1000)
    return `${d.toLocaleDateString(undefined, { weekday: 'short' })} ${d.getDate()} ${clock(ts * 1000)}`
  }

  const when = (ts: number) => {
    const ms = ts * 1000
    if (period === 'today') return clock(ms)
    const d = new Date(ms)
    return `${d.toLocaleDateString(undefined, { weekday: 'short' })} ${d.getDate()} ${clock(ms)}`
  }

  // 24 h sparklines; grid voltage only while connected (0 V off grid would flatten the line)
  const W = 300
  const H = 36
  /** a step wider than this between samples is a gap in the data, not a line */
  const GAP_S = 15 * 60
  const lines = $derived(
    spark
      ? [
          { label: 'Battery', unit: '°C', d: 0, pts: spark.map((s): [number, number | null] => [s.ts, s.battery_temp_c]) },
          { label: 'Heatsink', unit: '°C', d: 0, pts: spark.map((s): [number, number | null] => [s.ts, s.radiator_temp_c]) },
          {
            label: 'Grid',
            unit: 'V',
            d: 0,
            pts: spark.map((s): [number, number | null] => [s.ts, s.grid_connected ? s.grid_v : null]),
          },
        ].map((l) => {
          const vals = l.pts.map((p) => p[1]).filter((v): v is number => v !== null)
          return {
            ...l,
            segs: sparkSegments(l.pts, sparkFrom, sparkTo, W, H - 6, GAP_S),
            min: vals.length ? Math.min(...vals) : null,
            max: vals.length ? Math.max(...vals) : null,
          }
        })
      : [],
  )
</script>

<section class="health panel" aria-labelledby="health-h">
  <h2 id="health-h">Health</h2>

  {#if snapshot?.clock && Number.isFinite(drift)}
    <p class="clockline" class:off={Math.abs(drift) > 60}>
      Inverter clock <b>{driftText(drift)}</b>{#if read}&nbsp;({read}){/if}; the time slots run on the inverter's clock.
    </p>
  {/if}

  <h3>Now</h3>
  {#if !r}
    <p class="muted">Waiting for a reading…</p>
  {:else}
    <dl class="now">
      <div>
        <dt>Battery</dt>
        <dd>{fix(r.battery_voltage, 1, '\u00a0V')} · {fix(r.battery_current_a, 1, '\u00a0A')} · {fix(r.battery_temp_c, 0, '\u00a0°C')}</dd>
      </div>
      <div>
        <dt>DC / heatsink</dt>
        <dd>{fix(r.dc_temp_c, 0, '\u00a0°C')} · {fix(r.radiator_temp_c, 0, '\u00a0°C')}</dd>
      </div>
      <div>
        <dt>Grid</dt>
        <dd>
          {#if r.grid_connected}
            {fix(r.grid_voltage, 1, '\u00a0V')} · {fix(r.grid_frequency, 2, '\u00a0Hz')}
          {:else}
            Disconnected
          {/if}
        </dd>
      </div>
      <div>
        <dt>Inverter state</dt>
        <dd>{stateName(r.inverter_state)}</dd>
      </div>
      <div class="wide">
        <dt>Faults</dt>
        <dd class:bad={r.fault_bits > 0}>
          {#if r.fault_bits > 0}
            {faultCodes(r.fault_bits).join(', ')} <span class="mono muted">{faultHex(r.fault_bits)}</span>
          {:else}
            none
          {/if}
        </dd>
      </div>
    </dl>
  {/if}

  <div class="head">
    <h3>Period</h3>
    <div class="tabs" role="group" aria-label="Health period">
      <button type="button" aria-pressed={period === 'today'} onclick={() => (period = 'today')}>Today</button>
      <button type="button" aria-pressed={period === '7d'} onclick={() => (period = '7d')}>7d</button>
    </div>
  </div>

  {#if failed}
    <p class="muted">Could not load the health figures.</p>
  {:else if !health}
    <p class="muted">Loading…</p>
  {:else if empty}
    <p class="muted">Not enough data yet: no samples in this period.</p>
  {:else}
    <table class="mm" aria-label="Lowest and highest values, {period === 'today' ? 'today' : 'last 7 days'}">
      <thead><tr><th scope="col">Value</th><th scope="col">Min – max</th></tr></thead>
      <tbody>
        {#each rows as row (row.label)}
          <tr><th scope="row">{row.label}</th><td class="mono">{row.v}</td></tr>
        {/each}
      </tbody>
    </table>

    <div class="quality">
      {#each [{ name: 'Sags', rule: 'below 207 V', list: health.sags }, { name: 'Swells', rule: 'above 253 V', list: health.swells }] as q (q.name)}
        <div class="q">
          <p>
            <b>{q.name}</b> <span class="muted">{q.rule}</span>:
            <b class:bad={q.list.length > 0}>{eventCount(q.list.length, health.extremes_samples)}</b>
          </p>
          {#if q.list.length}
            <ul>
              {#each q.list.slice(-LIST_MAX).reverse() as [ts, v] (ts)}
                <li><span class="mono">{when(ts)}</span> {v.toFixed(0)} V</li>
              {/each}
              {#if q.list.length > LIST_MAX}
                <li class="muted">
                  and {q.list.length > MAX_EVENTS ? `${MAX_EVENTS - LIST_MAX}+` : q.list.length - LIST_MAX} earlier
                </li>
              {/if}
            </ul>
          {/if}
        </div>
      {/each}
      {#if health.extremes_samples === 0}
        <p class="note muted">No grid extremes recorded in this period yet (older data has none).</p>
      {:else if partialSince !== null}
        <p class="note muted">Grid extremes recorded since {sinceText(partialSince)}.</p>
      {/if}
      <p class="faults">
        <b>Faults seen</b>:
        {#if health.fault_bits > 0}
          <span class="bad">{faultCodes(health.fault_bits).join(', ')}</span>
          <span class="mono muted">{faultHex(health.fault_bits)}</span>
        {:else}
          none
        {/if}
      </p>
    </div>
  {/if}

  <h3>Last 24 hours</h3>
  {#if !spark}
    <p class="muted">Loading…</p>
  {:else if !spark.length}
    <p class="muted">Not enough data yet: no samples in the last 24 hours.</p>
  {:else}
    <ul class="sparks">
      {#each lines as l (l.label)}
        <li>
          <span class="sl">{l.label}</span>
          <svg
            viewBox="0 0 {W} {H}"
            preserveAspectRatio="none"
            role="img"
            aria-label="{l.label} {l.unit === 'V' ? 'voltage' : 'temperature'} over the last 24 hours: {l.min === null
              ? 'no data'
              : `from ${fix(l.min, l.d, '\u00a0' + l.unit)} to ${fix(l.max, l.d, '\u00a0' + l.unit)}`}"
          >
            {#each l.segs as seg, i (i)}
              <polyline points={seg} transform="translate(0 3)" />
            {/each}
          </svg>
          <span class="mono sv">{l.min === null ? '—' : `${fix(l.min, l.d, '')}–${fix(l.max, l.d, `\u00a0${l.unit}`)}`}</span>
        </li>
      {/each}
    </ul>
  {/if}

  <p class="foot">
    Temperatures and battery voltage are 30 s averages. Grid min/max are true extremes of the 1 s readings while
    connected (averages for data recorded before that was stored). Sags and swells: 230 V ± 10% (NRS 048). Fault codes
    are the raw bit numbers (F01–F64); no published fault list is decoded.
  </p>
</section>

<style>
  .health {
    border-radius: 16px;
    padding: 14px 16px;
    min-width: 0;
  }
  h2 {
    margin: 0 0 10px;
    font-size: 0.9375rem;
    font-weight: 600;
  }
  h3 {
    margin: 14px 0 6px;
    font-size: 0.8125rem;
    font-weight: 600;
    color: var(--muted);
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }
  .muted {
    margin: 0;
    font-size: 0.875rem;
    color: var(--muted);
  }
  .mono {
    font-family: var(--mono);
    font-size: 0.8125rem;
  }
  .bad {
    color: var(--bad);
  }
  .clockline {
    margin: 0;
    padding: 8px 10px;
    border-radius: 10px;
    background: var(--panel-2);
    font-size: 0.875rem;
    line-height: 1.4;
  }
  .clockline.off {
    box-shadow: inset 3px 0 0 var(--pv);
  }
  .clockline b {
    font-weight: 600;
  }
  .now {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
    gap: 8px;
    margin: 0;
  }
  .now div {
    padding: 6px 10px;
    border-radius: 10px;
    background: var(--panel-2);
    min-width: 0;
  }
  .now .wide {
    grid-column: 1 / -1;
  }
  dt {
    font-size: 0.75rem;
    color: var(--muted);
  }
  dd {
    margin: 2px 0 0;
    font-size: 0.875rem;
    font-weight: 550;
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
  }
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    margin-top: 14px;
  }
  .head h3 {
    margin: 0;
  }
  .tabs {
    display: inline-flex;
    padding: 3px;
    gap: 2px;
    border-radius: 10px;
    background: var(--bg);
    border: 1px solid var(--line);
  }
  .tabs button {
    font: inherit;
    font-size: 0.8125rem;
    font-weight: 550;
    color: var(--muted);
    background: none;
    border: 0;
    border-radius: 7px;
    padding: 5px 11px;
    cursor: pointer;
  }
  .tabs button:hover {
    color: var(--text);
  }
  .tabs button[aria-pressed='true'] {
    color: var(--text);
    background: var(--panel-2);
    box-shadow: inset 0 0 0 1px var(--line-strong);
  }
  .head + * {
    margin-top: 8px;
  }
  .mm {
    width: 100%;
    border-collapse: collapse;
    font-size: 0.875rem;
  }
  .mm thead th {
    font-size: 0.75rem;
    font-weight: 500;
    color: var(--muted);
    text-align: left;
    padding: 0 0 4px;
  }
  .mm thead th:last-child,
  .mm td {
    text-align: right;
  }
  .mm tbody th {
    font-weight: 400;
    text-align: left;
    padding: 5px 8px 5px 0;
    border-top: 1px solid var(--line);
  }
  .mm td {
    padding: 5px 0;
    border-top: 1px solid var(--line);
    white-space: nowrap;
  }
  .quality {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(150px, 1fr));
    gap: 8px 16px;
    margin-top: 12px;
    font-size: 0.875rem;
  }
  .q p,
  .faults {
    margin: 0;
  }
  .q .muted {
    font-size: 0.8125rem;
  }
  .q ul {
    list-style: none;
    margin: 4px 0 0;
    padding: 0;
    font-size: 0.8125rem;
    line-height: 1.5;
  }
  .q li .mono {
    color: var(--muted);
    margin-right: 4px;
  }
  .faults,
  .note {
    grid-column: 1 / -1;
  }
  .note {
    font-size: 0.8125rem;
  }
  .sparks {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    gap: 6px;
  }
  .sparks li {
    display: grid;
    grid-template-columns: 4.5rem minmax(0, 1fr) auto;
    align-items: center;
    gap: 10px;
    font-size: 0.8125rem;
  }
  .sl {
    color: var(--muted);
  }
  .sparks svg {
    width: 100%;
    height: 36px;
    display: block;
    background: var(--panel-2);
    border-radius: 6px;
  }
  .sparks polyline {
    fill: none;
    stroke: var(--text);
    stroke-width: 1.5;
    vector-effect: non-scaling-stroke;
    stroke-linejoin: round;
  }
  .sv {
    color: var(--muted);
    white-space: nowrap;
  }
  .foot {
    margin: 12px 0 0;
    font-size: 0.75rem;
    line-height: 1.45;
    color: var(--muted);
  }
</style>
