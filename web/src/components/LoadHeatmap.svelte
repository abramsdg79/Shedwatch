<script lang="ts">
  import { colour, STEPS, typicalRow } from '../lib/heatmap'
  import type { EnergyDay } from '../lib/types'

  interface Props {
    days: EnergyDay[]
  }
  let { days }: Props = $props()

  let width = $state(600)
  let svgEl = $state<SVGSVGElement>()
  let hover = $state<{ r: number; h: number } | null>(null)

  const LEFT = 52
  const TOP = 16
  const GAP = 6
  const rows = $derived.by(() => {
    const out = [...days].reverse().map((d) => ({
      label: new Date(d.start * 1000).toLocaleDateString(undefined, days.length > 10 ? { day: 'numeric' } : { weekday: 'short', day: 'numeric' }),
      name: new Date(d.start * 1000).toLocaleDateString(undefined, { weekday: 'short', day: 'numeric' }),
      values: d.load_hourly ?? Array(24).fill(null),
    }))
    out.push({ label: 'Typical', name: 'Typical', values: typicalRow(days) })
    return out
  })
  const maxW = $derived(Math.max(0, ...rows.flatMap((r) => r.values.filter((v): v is number => v != null))))
  const rowH = $derived(Math.max(8, Math.min(22, Math.floor(360 / Math.max(1, rows.length)))))
  const cellW = $derived(Math.max(1, (width - LEFT - 4) / 24))
  const rowY = (r: number) => TOP + r * rowH + (r === rows.length - 1 ? GAP : 0)
  const height = $derived(rowY(rows.length - 1) + rowH + 4)
  const labelEvery = $derived(rowH < 12 ? 3 : 1)

  const hh = (h: number) => String(h % 24).padStart(2, '0') + ':00'
  const kw = (w: number) => (w / 1000).toFixed(1)
  const tip = $derived.by(() => {
    if (!hover) return null
    const row = rows[hover.r]
    const v = row.values[hover.h]
    return `${row.name} · ${hh(hover.h)}–${hh(hover.h + 1)} · ${v == null ? 'no data' : kw(v) + ' kW'}`
  })
  const tipLeft = $derived(hover ? Math.min(Math.max(LEFT + (hover.h + 0.5) * cellW, 100), width - 100) : 0)
  const tipTop = $derived(hover ? rowY(hover.r) : 0)

  function at(e: PointerEvent) {
    const rc = (e.currentTarget as SVGElement).getBoundingClientRect()
    const h = Math.floor((e.clientX - rc.left - LEFT) / cellW)
    let r = -1
    for (let i = 0; i < rows.length; i++) {
      const y = e.clientY - rc.top
      if (y >= rowY(i) && y < rowY(i) + rowH) r = i
    }
    hover = h >= 0 && h < 24 && r >= 0 ? { r, h } : null
  }
</script>

<svelte:window onpointerdown={(e) => { if (!svgEl?.contains(e.target as Node)) hover = null }} />

<section class="panel">
  <h2>When the home uses power</h2>
  <div class="chart" bind:clientWidth={width}>
    <svg bind:this={svgEl} {width} {height} role="img" aria-label="Heatmap of average home load by hour of day, one row per day plus a typical row; the same values are in the table below" onpointermove={(e) => e.pointerType === 'mouse' && at(e)} onpointerdown={at} onpointerleave={(e) => e.pointerType === 'mouse' && (hover = null)}>
      <defs>
        <pattern id="hatch" width="4" height="4" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
          <line x1="0" y1="0" x2="0" y2="4" stroke="var(--faint)" stroke-width="1" />
        </pattern>
      </defs>
      {#each [0, 6, 12, 18] as h (h)}
        <text class="axis" x={LEFT + h * cellW + 1} y={10}>{String(h).padStart(2, '0')}</text>
      {/each}
      {#each rows as row, r (r)}
        {#if r % (r === rows.length - 1 ? 1 : labelEvery) === 0 || r === rows.length - 1}
          <text class="axis" x={LEFT - 6} y={rowY(r) + rowH / 2} text-anchor="end" dominant-baseline="middle">{row.label}</text>
        {/if}
        {#each row.values as v, h (h)}
          <rect x={LEFT + h * cellW} y={rowY(r)} width={Math.max(0, cellW - 1)} height={rowH - 1} rx="1.5" fill={v == null ? 'url(#hatch)' : colour(v, maxW)} class:dim={hover !== null && (hover.r !== r || hover.h !== h)}>
          </rect>
        {/each}
      {/each}
    </svg>
    {#if tip}
      <div class="tip" style:left="{tipLeft}px" style:top="{tipTop}px">{tip}</div>
    {/if}
  </div>
  <div class="sr-only"><table>
    <caption>Average home load in kW by hour of day</caption>
    <thead><tr><th>Day</th>{#each Array(24) as _, h (h)}<th>{hh(h)}</th>{/each}</tr></thead>
    <tbody>
      {#each rows as row, r (r)}
        <tr><th scope="row">{row.name}</th>{#each row.values as v, h (h)}<td>{v == null ? 'no data' : kw(v)}</td>{/each}</tr>
      {/each}
    </tbody>
  </table></div>
  <div class="legend">
    <span>0</span>
    {#each STEPS as _, i (i)}
      <span class="sw" style:background={colour(((i + 0.5) / STEPS.length) * maxW, maxW)}></span>
    {/each}
    <span>{kw(maxW)} kW</span>
    <span class="sw hatch"></span><span>no data</span>
  </div>
  <p class="hint">Average kW for each hour. Typical is the median across the days shown.</p>
</section>

<style>
  section {
    min-width: 0;
  }
  h2 {
    margin: 0 0 8px;
    font-size: 1rem;
  }
  .chart {
    position: relative;
    width: 100%;
    min-width: 0;
  }
  svg {
    display: block;
    touch-action: pan-y;
  }
  .axis {
    fill: var(--muted);
    font-size: 11px;
    font-family: var(--sans);
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    padding: 0;
    margin: -1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    clip-path: inset(50%);
    white-space: nowrap;
    border: 0;
  }
  rect.dim {
    opacity: 0.55;
  }
  .tip {
    position: absolute;
    transform: translate(-50%, -100%);
    padding: 5px 9px;
    border-radius: 8px;
    background: var(--panel-2);
    border: 1px solid var(--line-strong);
    box-shadow: 0 8px 24px rgb(0 0 0 / 0.35);
    font-size: 0.75rem;
    white-space: nowrap;
    pointer-events: none;
    z-index: 2;
  }
  .legend {
    display: flex;
    align-items: center;
    gap: 4px;
    margin-top: 8px;
    font-size: 0.75rem;
    color: var(--muted);
    flex-wrap: wrap;
  }
  .sw {
    width: 18px;
    height: 10px;
    border-radius: 2px;
  }
  .sw.hatch {
    margin-left: 10px;
    background: repeating-linear-gradient(45deg, var(--faint) 0 1px, transparent 1px 4px);
  }
  .hint {
    margin: 6px 0 0;
    font-size: 0.75rem;
    color: var(--faint);
  }
</style>
