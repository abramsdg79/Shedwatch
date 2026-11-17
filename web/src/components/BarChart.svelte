<script lang="ts" module>
  export interface Segment {
    name: string
    value: number
    colour: string
  }
  export interface Bar {
    label: string
    /** longer label for the tooltip */
    title: string
    segments: Segment[]
    /** a tick drawn across the bar, e.g. total solar */
    marker?: Segment
    /** drawn faded, e.g. a part day */
    faint?: boolean
    note?: string
  }
</script>

<script lang="ts">
  interface Props {
    bars: Bar[]
    unit: string
    /** horizontal reference line */
    ref?: { value: number; label: string } | null
    ariaLabel: string
    height?: number
    format?: (v: number) => string
  }
  let { bars, unit, ref = null, ariaLabel, height = 210, format = (v) => (Number.isInteger(v) ? String(v) : v.toFixed(1)) }: Props = $props()

  let width = $state(600)
  let hover = $state<number | null>(null)
  let svgEl = $state<SVGSVGElement>()

  const PAD = { top: 24, right: 8, bottom: 26, left: 44 }
  const plotW = $derived(Math.max(0, width - PAD.left - PAD.right))
  const plotH = $derived(height - PAD.top - PAD.bottom)

  function niceStep(max: number): number {
    const raw = max / 4
    const mag = 10 ** Math.floor(Math.log10(raw || 1))
    const n = raw / mag
    return (n <= 1 ? 1 : n <= 2 ? 2 : n <= 2.5 ? 2.5 : n <= 5 ? 5 : 10) * mag
  }
  const top = $derived.by(() => {
    let m = 0
    for (const b of bars) {
      m = Math.max(m, b.segments.reduce((a, s) => a + Math.max(0, s.value), 0), b.marker?.value ?? 0)
    }
    if (ref) m = Math.max(m, ref.value)
    const step = niceStep(m || 1)
    return { max: Math.ceil((m || 1) / step) * step, step }
  })
  const ticks = $derived(Array.from({ length: Math.round(top.max / top.step) + 1 }, (_, i) => i * top.step))
  const y = (v: number) => PAD.top + plotH - (v / top.max) * plotH
  const slot = $derived(bars.length ? plotW / bars.length : 0)
  const barW = $derived(Math.max(2, Math.min(42, slot * 0.68)))
  const x = (i: number) => PAD.left + slot * i + (slot - barW) / 2
  // Thin out labels so they never collide.
  const every = $derived(Math.max(1, Math.ceil(44 / Math.max(slot, 1))))

  const tip = $derived(hover === null ? null : bars[hover])
  const tipLeft = $derived(hover === null ? 0 : Math.min(Math.max(x(hover) + barW / 2, 90), width - 90))

  function onMove(e: PointerEvent) {
    const r = (e.currentTarget as SVGElement).getBoundingClientRect()
    const i = Math.floor((e.clientX - r.left - PAD.left) / slot)
    hover = i >= 0 && i < bars.length ? i : null
  }
</script>

<svelte:window onpointerdown={(e) => { if (!svgEl?.contains(e.target as Node)) hover = null }} />

<div class="chart" bind:clientWidth={width}>
  <svg
    bind:this={svgEl}
    {width}
    {height}
    role="img"
    aria-label={ariaLabel}
    onpointermove={(e) => e.pointerType === 'mouse' && onMove(e)}
    onpointerdown={onMove}
    onpointerleave={(e) => e.pointerType === 'mouse' && (hover = null)}
  >
    {#each ticks as t (t)}
      <line class="grid" x1={PAD.left} x2={width - PAD.right} y1={y(t)} y2={y(t)} />
      <text class="axis" x={PAD.left - 6} y={y(t)} text-anchor="end" dominant-baseline="middle">{format(t)}</text>
    {/each}
    <text class="axis unit" x={PAD.left - 6} y={2} text-anchor="end" dominant-baseline="hanging">{unit}</text>

    {#each bars as b, i (i)}
      {@const segs = b.segments.filter((s) => s.value > 0)}
      <g class="bar" class:faint={b.faint} class:dim={hover !== null && hover !== i}>
        {#each segs as s, k (k)}
          {@const below = segs.slice(0, k).reduce((a, z) => a + z.value, 0)}
          <rect
            x={x(i)}
            y={y(below + s.value)}
            width={barW}
            height={Math.max(0, y(below) - y(below + s.value))}
            fill={s.colour}
            rx={k === segs.length - 1 ? 2 : 0}
          />
        {/each}
        {#if b.marker}
          <line class="marker" x1={x(i) - 3} x2={x(i) + barW + 3} y1={y(b.marker.value)} y2={y(b.marker.value)} stroke={b.marker.colour} />
        {/if}
      </g>
      {#if i % every === 0}
        <text class="axis" x={x(i) + barW / 2} y={height - 8} text-anchor="middle">{b.label}</text>
      {/if}
    {/each}

    {#if ref}
      <line class="ref" x1={PAD.left} x2={width - PAD.right} y1={y(ref.value)} y2={y(ref.value)} />
      <text class="ref-label" x={width - PAD.right - 4} y={y(ref.value) - 5} text-anchor="end">{ref.label}</text>
    {/if}
  </svg>

  {#if tip}
    <div class="tip" style:left="{tipLeft}px">
      <div class="tip-title">{tip.title}</div>
      {#each tip.segments as s (s.name)}
        <div class="row"><span class="sw" style:background={s.colour}></span>{s.name}<span class="mono">{format(s.value)} {unit}</span></div>
      {/each}
      {#if tip.segments.length > 1}
        <div class="row total">Total<span class="mono">{format(tip.segments.reduce((a, s) => a + s.value, 0))} {unit}</span></div>
      {/if}
      {#if tip.marker}
        <div class="row"><span class="sw line" style:background={tip.marker.colour}></span>{tip.marker.name}<span class="mono">{format(tip.marker.value)} {unit}</span></div>
      {/if}
      {#if tip.note}<div class="note">{tip.note}</div>{/if}
    </div>
  {/if}
</div>

<style>
  .chart {
    position: relative;
    width: 100%;
    min-width: 0;
  }
  svg {
    display: block;
    touch-action: pan-y;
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
  .bar {
    transition: opacity 0.15s;
  }
  .bar.faint {
    opacity: 0.45;
  }
  .bar.dim {
    opacity: 0.35;
  }
  .bar.faint.dim {
    opacity: 0.2;
  }
  .marker {
    stroke-width: 2.5;
    stroke-linecap: round;
  }
  .ref {
    stroke: var(--bad);
    stroke-width: 1.5;
    stroke-dasharray: 5 4;
  }
  .ref-label {
    fill: #fca5a5;
    font-size: 11px;
    font-weight: 600;
    font-family: var(--sans);
  }
  .tip {
    position: absolute;
    top: 0;
    transform: translate(-50%, -100%);
    min-width: 170px;
    padding: 8px 10px;
    border-radius: 10px;
    background: var(--panel-2);
    border: 1px solid var(--line-strong);
    box-shadow: 0 8px 24px rgb(0 0 0 / 0.35);
    font-size: 0.75rem;
    pointer-events: none;
    z-index: 2;
  }
  .tip-title {
    font-weight: 600;
    margin-bottom: 4px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--muted);
  }
  .row .mono {
    margin-left: auto;
    padding-left: 12px;
    color: var(--text);
  }
  .row.total {
    margin-top: 2px;
    padding-top: 3px;
    border-top: 1px solid var(--line);
    color: var(--text);
  }
  .sw {
    width: 8px;
    height: 8px;
    border-radius: 2px;
  }
  .sw.line {
    height: 3px;
  }
  .note {
    margin-top: 4px;
    color: var(--faint);
  }
</style>
