<script lang="ts">
  import { factorNotice } from '../../lib/meter'
  import { diffText, ratioDomain, usageRows } from '../../lib/meterChart'
  import type { MeterFactor, MeterInterval } from '../../lib/types'

  interface Props {
    intervals: MeterInterval[]
    factor: MeterFactor
  }
  let { intervals, factor }: Props = $props()

  /** Rows shown before "Show all". */
  const FEW = 6

  let width = $state(360)
  let all = $state(false)

  const rows = $derived(usageRows(intervals))
  const newest = $derived([...rows].reverse())
  const shown = $derived(all ? newest : newest.slice(0, FEW))
  const notice = $derived(factorNotice(factor))
  const maxKwh = $derived(Math.max(1, ...rows.map((r) => Math.max(r.interval.inverter_kwh, r.interval.meter_kwh))))

  const day = (ms: number) => new Date(ms).toLocaleDateString(undefined, { day: 'numeric', month: 'short' })

  // ---- ratio line --------------------------------------------------------
  const RH = 120
  const PAD = { top: 10, right: 10, bottom: 18, left: 40 }
  const dom = $derived(ratioDomain(rows.map((r) => r.ratio)))
  const plotW = $derived(Math.max(0, width - PAD.left - PAD.right))
  const plotH = RH - PAD.top - PAD.bottom
  const rx = (i: number) => PAD.left + (rows.length <= 1 ? plotW / 2 : (plotW * i) / (rows.length - 1))
  const ry = (v: number) => PAD.top + plotH - ((Math.min(dom.max, Math.max(dom.min, v)) - dom.min) / (dom.max - dom.min)) * plotH
  /** Polyline runs, broken where an interval has no ratio. */
  const runs = $derived.by(() => {
    const out: string[] = []
    let cur: string[] = []
    rows.forEach((r, i) => {
      if (r.ratio === null) {
        if (cur.length > 1) out.push(cur.join(' '))
        cur = []
      } else cur.push(`${rx(i)},${ry(r.ratio)}`)
    })
    if (cur.length > 1) out.push(cur.join(' '))
    return out
  })
  const ratioCount = $derived(rows.filter((r) => r.ratio !== null).length)
</script>

<div class="usage">
  <h3>Expected vs real use</h3>
  <div class="key" aria-hidden="true">
    <span><i class="sw inv"></i>Inverter import</span>
    <span><i class="sw met"></i>Meter use</span>
    <span><i class="sw hatch"></i>Data gap</span>
  </div>

  <ul class="rows" aria-label="Use between readings: inverter import against the meter's use">
    {#each shown as r (r.interval.to_entry)}
      {@const iv = r.interval}
      <li class:gap={iv.gap}>
        <div class="head">
          <span>{day(iv.from_ms)} – {day(iv.to_ms)}</span>
          <span class="mono diff">
            {diffText(r)}
            {#if iv.label === 'discrepancy'}<span class="flag" title="Discrepancy">⚠</span>{/if}
          </span>
        </div>
        {#if iv.label === 'unrecorded_topup'}<div class="tag-line">unrecorded top-up</div>{/if}
        <div class="bar-row">
          <span class="track"><span class="bar inv" class:hatched={iv.gap} style:width="{(iv.inverter_kwh / maxKwh) * 100}%"></span></span>
          <span class="mono val">{iv.inverter_kwh.toFixed(1)}</span>
        </div>
        <div class="bar-row">
          <span class="track"><span class="bar met" class:hatched={iv.gap} style:width="{(Math.max(0, iv.meter_kwh) / maxKwh) * 100}%"></span></span>
          <span class="mono val">{iv.meter_kwh.toFixed(1)}</span>
        </div>
        <span class="sr-only">
          Inverter {iv.inverter_kwh.toFixed(1)} kWh, meter {iv.meter_kwh.toFixed(1)} kWh{iv.gap ? ', with a data gap' : ''}{iv.label ===
          'discrepancy'
            ? ', a discrepancy'
            : iv.label === 'unrecorded_topup'
              ? ', an unrecorded top-up'
              : ''}.
        </span>
      </li>
    {/each}
  </ul>
  {#if rows.length > FEW}
    <button type="button" class="more" onclick={() => (all = !all)}>{all ? 'Show fewer' : `Show all ${rows.length}`}</button>
  {/if}

  {#if ratioCount}
    <div class="ratio" bind:clientWidth={width}>
      <svg
        {width}
        height={RH}
        role="img"
        aria-label="Meter ÷ inverter per interval, oldest to newest{factor.value === null ? '' : `; overall ${factor.value.toFixed(2)}×`}. The band marks 0.95 to 1.05."
      >
        <rect class="band" x={PAD.left} width={plotW} y={ry(1.05)} height={Math.max(0, ry(0.95) - ry(1.05))} />
        <line class="one" x1={PAD.left} x2={PAD.left + plotW} y1={ry(1)} y2={ry(1)} />
        <text class="axis" x={PAD.left - 6} y={ry(1)} text-anchor="end" dominant-baseline="middle">1.0×</text>
        <!-- the end labels only where they clear the 1.0× label -->
        {#if ry(1) - ry(dom.max) > 14}
          <text class="axis" x={PAD.left - 6} y={ry(dom.max)} text-anchor="end" dominant-baseline="hanging">{dom.max.toFixed(2)}</text>
        {/if}
        {#if ry(dom.min) - ry(1) > 14}
          <text class="axis" x={PAD.left - 6} y={ry(dom.min)} text-anchor="end">{dom.min.toFixed(2)}</text>
        {/if}
        {#each runs as pts, i (i)}
          <polyline class="line" points={pts} />
        {/each}
        {#each rows as r, i (r.interval.to_entry)}
          {#if r.ratio !== null}
            <circle class="pt" class:gap={r.interval.gap} cx={rx(i)} cy={ry(r.ratio)} r="3" />
          {/if}
        {/each}
        {#if rows.length}
          <text class="axis" x={PAD.left} y={RH - 4}>{day(rows[0].interval.to_ms)}</text>
          {#if rows.length > 1}
            <text class="axis" x={PAD.left + plotW} y={RH - 4} text-anchor="end">{day(rows[rows.length - 1].interval.to_ms)}</text>
          {/if}
        {/if}
      </svg>
    </div>
    <p class="fine">
      Meter ÷ inverter{#if factor.value !== null}: <b class="mono">{factor.value.toFixed(2)}×</b> over the last {factor.ratios.length}
        {factor.ratios.length === 1 ? 'check' : 'checks'}{/if}. The band is ±5%.
    </p>
  {/if}
  {#if notice}<p class="notice" role="status">{notice}</p>{/if}
</div>

<style>
  .usage {
    margin-top: 14px;
    padding-top: 12px;
    border-top: 1px solid var(--line);
    min-width: 0;
  }
  h3 {
    margin: 0 0 6px;
    font-size: 0.875rem;
    font-weight: 600;
  }
  .key {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 14px;
    font-size: 0.75rem;
    color: var(--muted);
    margin-bottom: 8px;
  }
  .key span {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .sw {
    width: 14px;
    height: 8px;
    border-radius: 2px;
  }
  .inv {
    background: var(--grid);
  }
  .met {
    background: var(--load);
  }
  .sw.hatch,
  .hatched {
    background-image: repeating-linear-gradient(135deg, rgb(255 255 255 / 0.35) 0 2px, transparent 2px 6px);
  }
  .sw.hatch {
    background-color: var(--line-strong);
  }
  .rows {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    gap: 10px;
  }
  .rows li {
    display: grid;
    gap: 3px;
  }
  .head {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    font-size: 0.75rem;
    color: var(--muted);
  }
  .diff {
    color: var(--text);
  }
  .flag {
    color: #fca5a5;
    margin-left: 4px;
  }
  .tag-line {
    font-size: 0.6875rem;
    color: var(--grid);
  }
  .bar-row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .track {
    flex: 1;
    min-width: 0;
  }
  .bar {
    display: block;
    height: 8px;
    min-width: 2px;
    border-radius: 2px;
  }
  .val {
    width: 5ch;
    text-align: right;
    font-size: 0.6875rem;
    color: var(--muted);
  }
  .more {
    margin-top: 8px;
    font: inherit;
    font-size: 0.75rem;
    color: var(--muted);
    background: none;
    border: 1px dashed var(--line-strong);
    border-radius: 8px;
    padding: 4px 10px;
    cursor: pointer;
  }
  .ratio {
    margin-top: 12px;
    width: 100%;
  }
  svg {
    display: block;
    overflow: visible;
  }
  .band {
    fill: rgb(34 197 94 / 0.1);
  }
  .one {
    stroke: var(--muted);
    stroke-dasharray: 4 3;
  }
  .line {
    fill: none;
    stroke: var(--text);
    stroke-width: 1.5;
  }
  .pt {
    fill: var(--panel);
    stroke: var(--text);
    stroke-width: 1.5;
  }
  .pt.gap {
    stroke-dasharray: 2 2;
  }
  .axis {
    font-size: 10px;
    fill: var(--muted);
  }
  .fine {
    margin: 6px 0 0;
    font-size: 0.75rem;
    color: var(--faint);
  }
  .fine b {
    color: var(--text);
    font-weight: 600;
  }
  .notice {
    margin: 10px 0 0;
    padding: 8px 10px;
    border-radius: 8px;
    font-size: 0.8125rem;
    color: var(--text);
    background: rgb(245 179 1 / 0.1);
    border: 1px solid rgb(245 179 1 / 0.35);
  }
</style>
