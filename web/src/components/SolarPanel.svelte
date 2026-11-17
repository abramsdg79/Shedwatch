<script lang="ts">
  import BarChart, { type Bar } from './BarChart.svelte'
  import { api } from '../lib/api'
  import { stringFlags } from '../lib/solar'
  import type { EnergyDay, Sample } from '../lib/types'

  interface Props {
    days: EnergyDay[]
  }
  let { days }: Props = $props()

  const PV1 = 'var(--pv)'
  const PV2 = '#fb923c'

  const short = (s: number) =>
    new Date(s * 1000).toLocaleDateString(undefined, days.length > 10 ? { day: 'numeric' } : { weekday: 'short', day: 'numeric' })
  const named = (s: number) => new Date(s * 1000).toLocaleDateString(undefined, { weekday: 'short', day: 'numeric' })
  const long = (s: number) => new Date(s * 1000).toLocaleDateString(undefined, { weekday: 'long', day: 'numeric', month: 'long' })
  const fmt = (v: number) => (v >= 100 ? v.toFixed(0) : v.toFixed(1))

  // ---- per-day strings and flags --------------------------------------------

  const stringBars = $derived(
    days.map(
      (d): Bar => ({
        label: short(d.start),
        title: long(d.start),
        faint: d.coverage < 0.9,
        note: d.coverage < 0.9 ? `Only ${Math.round(d.coverage * 100)}% of the day recorded` : undefined,
        segments: [
          { name: 'PV1', value: d.pv1_kwh ?? 0, colour: PV1 },
          { name: 'PV2', value: d.pv2_kwh ?? 0, colour: PV2 },
        ],
      }),
    ),
  )
  const usableDays = $derived(days.filter((d) => (d.pv1_kwh ?? 0) >= 0.5).length)
  const flags = $derived(stringFlags(days))
  const pv1Total = $derived(days.reduce((a, d) => a + (d.pv1_kwh ?? 0), 0))
  const pv2Total = $derived(days.reduce((a, d) => a + (d.pv2_kwh ?? 0), 0))

  // ---- throttled estimate -----------------------------------------------------

  const throttledBars = $derived(
    days.map(
      (d): Bar => ({
        label: short(d.start),
        title: long(d.start),
        faint: d.throttled_kwh == null,
        note: d.throttled_kwh == null ? 'Too little data that day for an estimate' : 'Estimate: clouds count too',
        segments: d.throttled_kwh == null ? [] : [{ name: 'Throttled (est.)', value: d.throttled_kwh, colour: PV1 }],
      }),
    ),
  )
  const estimated = $derived(days.filter((d) => d.throttled_kwh != null))
  const throttledTotal = $derived(estimated.reduce((a, d) => a + (d.throttled_kwh ?? 0), 0))

  // ---- intraday overlay -------------------------------------------------------

  let chosen = $state<number | null>(null)
  const day = $derived(days.find((d) => d.start === chosen) ?? days.at(-1) ?? null)
  let samples = $state.raw<Sample[] | null>(null)
  let failed = $state(false)
  let token = 0

  // primitives, so the 5 min energy refresh does not reload the day
  const from = $derived(day?.start ?? null)
  const to = $derived(day?.end ?? null)

  $effect(() => {
    if (from === null || to === null) return
    const my = ++token
    samples = null
    failed = false
    api
      .history(from, to - 1, 600)
      .then((s) => {
        if (my === token) samples = s
      })
      .catch((err) => {
        if (my !== token) return
        console.warn('could not load the day for the solar overlay', err)
        failed = true
      })
  })

  let width = $state(600)
  const H = 180
  const PAD = { top: 22, right: 8, bottom: 22, left: 40 }
  /** A gap longer than this breaks the line. */
  const GAP_S = 600

  const peakW = $derived(Math.max(0, ...(samples ?? []).flatMap((s) => [s.pv1_w, s.pv2_w])))
  const yMax = $derived(Math.max(1000, Math.ceil(peakW / 1000) * 1000))
  const yTicks = $derived(Array.from({ length: yMax / 1000 + 1 }, (_, i) => i * 1000).filter((_, i, a) => a.length <= 6 || i % 2 === 0))
  const px = (ts: number) => (day ? PAD.left + ((ts - day.start) / (day.end - day.start)) * Math.max(0, width - PAD.left - PAD.right) : 0)
  const py = (w: number) => PAD.top + (H - PAD.top - PAD.bottom) * (1 - Math.max(0, w) / yMax)

  function lines(key: 'pv1_w' | 'pv2_w'): string[] {
    const out: string[] = []
    let cur: string[] = []
    let prev: number | null = null
    for (const s of samples ?? []) {
      if (prev !== null && s.ts - prev > GAP_S && cur.length) {
        out.push(cur.join(' '))
        cur = []
      }
      cur.push(`${px(s.ts).toFixed(1)},${py(s[key]).toFixed(1)}`)
      prev = s.ts
    }
    if (cur.length) out.push(cur.join(' '))
    return out
  }
  const line1 = $derived(lines('pv1_w'))
  const line2 = $derived(lines('pv2_w'))

  const hhmm = (ts: number) => new Date(ts * 1000).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })
  function peak(key: 'pv1_w' | 'pv2_w'): string {
    const best = (samples ?? []).reduce<Sample | null>((b, s) => (!b || s[key] > b[key] ? s : b), null)
    return best && best[key] > 0 ? `${(best[key] / 1000).toFixed(2)} kW at ${hhmm(best.ts)}` : 'none'
  }
  const peaks = $derived({ pv1: peak('pv1_w'), pv2: peak('pv2_w') })
  const hours = [0, 6, 12, 18, 24]
</script>

<section class="solar panel" aria-labelledby="solar-h">
  <h2 id="solar-h">Solar strings</h2>

  <BarChart bars={stringBars} unit="kWh" ariaLabel="Solar made per day, PV1 and PV2 stacked" height={180} format={fmt} />
  <div class="legend">
    <span><i style:background={PV1}></i>PV1 <b class="mono">{fmt(pv1Total)} kWh</b></span>
    <span><i style:background={PV2}></i>PV2 <b class="mono">{fmt(pv2Total)} kWh</b></span>
  </div>

  <div class="flags" role="status">
    {#if usableDays < 3}
      <p class="muted">Needs 3 days with solar on PV1 to compare the strings ({usableDays} so far).</p>
    {:else if flags.length === 0}
      <p class="muted">PV2 kept its usual share against PV1 every day (within 20%).</p>
    {:else}
      <ul>
        {#each flags as f (f.start)}
          <li><b>{named(f.start)}</b>: PV2 {Math.round(Math.abs(f.offPct))}% {f.offPct < 0 ? 'lower' : 'higher'} than usual</li>
        {/each}
      </ul>
    {/if}
    <p class="hint">The strings differ in size and facing, so a day is flagged only when PV2's share against PV1 moves more than 20% from its usual level over this range.</p>
  </div>

  <h3>One day, PV1 against PV2</h3>
  <label class="pick">
    Day
    <select value={day?.start} onchange={(e) => (chosen = Number(e.currentTarget.value))}>
      {#each [...days].reverse() as d (d.start)}
        <option value={d.start}>{long(d.start)}</option>
      {/each}
    </select>
  </label>
  <div class="chart" bind:clientWidth={width}>
    {#if failed}
      <p class="muted">Could not load that day.</p>
    {:else if samples === null}
      <p class="muted">Loading…</p>
    {:else if samples.length === 0}
      <p class="muted">No data recorded that day.</p>
    {:else}
      <svg {width} height={H} role="img" aria-label="PV1 and PV2 power through {day ? long(day.start) : 'the day'}. PV1 peak {peaks.pv1}, PV2 peak {peaks.pv2}.">
        {#each yTicks as t (t)}
          <line class="grid" x1={PAD.left} x2={width - PAD.right} y1={py(t)} y2={py(t)} />
          <text class="axis" x={PAD.left - 6} y={py(t)} text-anchor="end" dominant-baseline="middle">{t / 1000}</text>
        {/each}
        <text class="axis unit" x={PAD.left - 6} y={2} text-anchor="end" dominant-baseline="hanging">kW</text>
        {#each hours as h (h)}
          <text class="axis" x={day ? px(day.start + h * 3600) : 0} y={H - 6} text-anchor={h === 0 ? 'start' : h === 24 ? 'end' : 'middle'}>{String(h).padStart(2, '0')}</text>
        {/each}
        {#each line1 as pts, i (i)}
          <polyline points={pts} stroke={PV1} />
        {/each}
        {#each line2 as pts, i (i)}
          <polyline points={pts} stroke={PV2} />
        {/each}
      </svg>
      <div class="legend">
        <span><i class="ln" style:background={PV1}></i>PV1 peak <b class="mono">{peaks.pv1}</b></span>
        <span><i class="ln" style:background={PV2}></i>PV2 peak <b class="mono">{peaks.pv2}</b></span>
      </div>
    {/if}
  </div>

  <h3>Throttled while full (estimate: clouds count too)</h3>
  <p class="total">
    {#if estimated.length}
      About <b class="mono">{fmt(throttledTotal)} kWh</b> over {estimated.length} day{estimated.length === 1 ? '' : 's'} with enough data (an upper bound).
    {:else}
      Not enough data yet for an estimate.
    {/if}
  </p>
  <BarChart bars={throttledBars} unit="kWh" ariaLabel="Estimated solar throttled per day while the battery was full, an upper bound" height={150} format={fmt} />
  <p class="hint">For each 15 minutes of the day, the best solar seen over this range, less what was made while the battery was full and nothing went to the grid. A cloudy spell looks the same, so treat it as an upper bound.</p>
</section>

<style>
  .solar {
    min-width: 0;
    border-radius: 16px;
    padding: 16px 16px 18px;
  }
  h2 {
    margin: 0 0 10px;
    font-size: 0.9375rem;
    font-weight: 600;
  }
  h3 {
    margin: 18px 0 8px;
    font-size: 0.875rem;
    font-weight: 600;
  }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 16px;
    margin-top: 6px;
    font-size: 0.8125rem;
    color: var(--muted);
  }
  .legend b {
    color: var(--text);
    font-weight: 500;
  }
  .legend i {
    display: inline-block;
    width: 9px;
    height: 9px;
    border-radius: 2px;
    margin-right: 6px;
  }
  .legend i.ln {
    height: 3px;
    vertical-align: middle;
  }
  .flags ul {
    margin: 10px 0 0;
    padding-left: 18px;
    font-size: 0.875rem;
  }
  p {
    margin: 10px 0 0;
    font-size: 0.875rem;
  }
  .muted {
    color: var(--muted);
  }
  .hint {
    margin-top: 6px;
    font-size: 0.75rem;
    color: var(--faint);
  }
  .total {
    margin: 0 0 6px;
    color: var(--muted);
  }
  .total b {
    color: var(--text);
  }
  .pick {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    max-width: 100%;
    font-size: 0.8125rem;
    color: var(--muted);
  }
  select {
    min-width: 0;
    max-width: 100%;
    padding: 4px 8px;
    border-radius: 8px;
    border: 1px solid var(--line-strong);
    background: var(--panel-2);
    color: var(--text);
    font: inherit;
  }
  .chart {
    width: 100%;
    min-width: 0;
    margin-top: 8px;
  }
  svg {
    display: block;
  }
  .grid {
    stroke: var(--line);
    stroke-width: 1;
  }
  .axis {
    fill: var(--muted);
    font-size: 11px;
    font-family: var(--sans);
  }
  .unit {
    fill: var(--faint);
  }
  polyline {
    fill: none;
    stroke-width: 1.5;
    stroke-linejoin: round;
  }
</style>
