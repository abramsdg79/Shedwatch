<script lang="ts">
  import { flows, type Flow } from '../lib/flow'
  import { forecastLines, type Forecast } from '../lib/forecast'
  import { power } from '../lib/format'
  import { DOT_PERIOD, TRICKLE_SPEED, advance, flowWidth, frameDue } from '../lib/motion'
  import { flowSummary } from '../lib/summary'
  import type { Reading } from '../lib/types'
  import NodeIcon from './NodeIcon.svelte'

  let {
    reading,
    stale,
    forecast = null,
  }: { reading: Reading | null; stale: boolean; forecast?: Forecast | null } = $props()
  const lines = $derived(forecast ? forecastLines(forecast) : null)

  type Key = 'pv' | 'grid' | 'battery' | 'load'

  // Geometry in viewBox units. Lines run node → inverter, along a bus either
  // side of the inverter, so 'in' flows travel forward along the path.
  const W = 440
  const H = 350
  const R = 24
  const INV = { x: 220, y: 140, w: 68, h: 52 }
  const NODES: Record<Key, { x: number; y: number; colour: string; path: string }> = {
    pv: { x: 56, y: 44, colour: 'var(--pv)', path: 'M80 44 H178 Q206 44 206 72 V114' },
    grid: { x: 384, y: 44, colour: 'var(--grid)', path: 'M360 44 H262 Q234 44 234 72 V114' },
    battery: { x: 56, y: 228, colour: 'var(--batt)', path: 'M80 228 H178 Q206 228 206 200 V166' },
    load: { x: 384, y: 228, colour: 'var(--load)', path: 'M360 228 H262 Q234 228 234 200 V166' },
  }
  const KEYS = Object.keys(NODES) as Key[]
  const IDLE: Flow = { dir: 'idle', w: 0 }

  const f = $derived(reading ? flows(reading) : null)
  const flowOf = (k: Key): Flow => (f && !stale ? f[k] : IDLE)
  const gridDown = $derived(reading !== null && !reading.grid_connected)
  // A connected grid never looks dead: below the idle threshold a trickle still
  // flows, so its line stays lit and its dots drift slowly in that direction.
  const gridLive = $derived(reading !== null && reading.grid_connected && !stale)
  const trickle = (k: Key) => k === 'grid' && gridLive && flowOf(k).dir === 'idle'
  const dim = (k: Key) => flowOf(k).dir === 'idle' && !trickle(k)
  const motionOf = (k: Key): Flow =>
    trickle(k) ? { dir: (reading?.grid_power_w ?? 0) < 0 ? 'out' : 'in', w: 0 } : flowOf(k)

  let offsets = $state<Record<Key, number>>({ pv: 0, grid: 0, battery: 0, load: 0 })

  let reduced = $state(false)
  $effect(() => {
    const mq = window.matchMedia('(prefers-reduced-motion: reduce)')
    reduced = mq.matches
    const on = () => (reduced = mq.matches)
    mq.addEventListener('change', on)
    return () => mq.removeEventListener('change', on)
  })

  // One rAF loop advances every line by its own speed, so a change in watts
  // changes the pace smoothly instead of restarting a CSS animation. It draws
  // at most FPS frames a second, not at the display's refresh rate.
  $effect(() => {
    if (reduced) return
    let prev = performance.now()
    let raf = requestAnimationFrame(function step(t) {
      if (frameDue(t, prev)) {
        const dt = Math.min(t - prev, 100)
        prev = t
        for (const k of KEYS)
          offsets[k] = advance(offsets[k], motionOf(k), dt, trickle(k) ? TRICKLE_SPEED : undefined)
      }
      raf = requestAnimationFrame(step)
    })
    return () => cancelAnimationFrame(raf)
  })

  const soc = $derived(reading ? Math.max(0, Math.min(100, reading.battery_soc)) : 0)

  const verb = (fl: Flow | undefined, inWord: string, outWord: string) =>
    !fl || fl.dir === 'idle' ? 'Idle' : fl.dir === 'in' ? inWord : outWord

  function split(w: number | undefined): [string, string] {
    if (w === undefined) return ['—', '']
    const [num, unit] = power(w).split(' ')
    return [num, unit]
  }
  const [pvN, pvU] = $derived(split(f?.pv.w))
  const [gN, gU] = $derived(split(f?.grid.w))
  const [bN, bU] = $derived(split(f?.battery.w))
  const [lN, lU] = $derived(split(f?.load.w))
</script>

<figure class="flow panel" class:stale aria-label="Power flow">
  <p class="sr-only">{flowSummary(reading)}</p>
  <svg viewBox="0 0 {W} {H}" aria-hidden="true">
    <defs>
      <radialGradient id="inv-glow">
        <stop offset="0" stop-color="#9fb3ff" stop-opacity="0.16" />
        <stop offset="1" stop-color="#9fb3ff" stop-opacity="0" />
      </radialGradient>
    </defs>

    <circle cx={INV.x} cy={INV.y} r="86" fill="url(#inv-glow)" />

    {#each KEYS as k (k)}
      {@const fl = flowOf(k)}
      {@const n = NODES[k]}
      <path d={n.path} class="track" stroke={n.colour} stroke-width={flowWidth(fl)} class:idle={dim(k)} />
      {#if motionOf(k).dir !== 'idle'}
        <path
          d={n.path}
          class="dots"
          stroke={n.colour}
          stroke-width={flowWidth(fl) + 1}
          stroke-dasharray="0 {DOT_PERIOD}"
          stroke-dashoffset={offsets[k]}
        />
      {/if}
    {/each}

    <rect
      x={INV.x - INV.w / 2}
      y={INV.y - INV.h / 2}
      width={INV.w}
      height={INV.h}
      rx="12"
      class="inverter"
    />
    <path d="M{INV.x - 16} {INV.y} q8 -11 16 0 t16 0" class="sine" />

    {#each KEYS as k (k)}
      {@const n = NODES[k]}
      {@const idle = dim(k)}
      {@const down = k === 'grid' && gridDown}
      <g style:color={down ? 'var(--bad)' : n.colour} class="node" class:idle class:down>
        <circle cx={n.x} cy={n.y} r={R} class="disc" />
        {#if k === 'battery'}
          <circle cx={n.x} cy={n.y} r={R} class="soc-track" />
          <circle
            cx={n.x}
            cy={n.y}
            r={R}
            class="soc"
            pathLength="100"
            stroke-dasharray="{soc} 100"
            transform="rotate(-90 {n.x} {n.y})"
          />
        {:else}
          <circle cx={n.x} cy={n.y} r={R} class="ring" />
        {/if}
        <NodeIcon kind={k} x={n.x} y={n.y} />
      </g>
    {/each}
  </svg>

  <div aria-hidden="true" class="label tl" style:--c="var(--pv)">
    <span class="name">Solar</span>
    <span class="value mono">{pvN}<small>{pvU}</small></span>
    <span class="detail">
      <span>PV1 <b class="mono">{reading ? power(reading.pv1_power_w) : '—'}</b></span>
      <span>PV2 <b class="mono">{reading ? power(reading.pv2_power_w) : '—'}</b></span>
    </span>
  </div>

  <div aria-hidden="true" class="label tr" style:--c={gridDown ? 'var(--bad)' : 'var(--grid)'}>
    <span class="name">Grid</span>
    {#if gridDown}
      <span class="value">Down</span>
      <span class="detail"><span>No supply</span></span>
    {:else}
      <span class="value mono">{gN}<small>{gU}</small></span>
      <span class="detail">
        <span>{verb(f?.grid, 'Importing', 'Exporting')}</span>
        {#if reading}
          <b class="mono">{reading.grid_voltage.toFixed(0)} V</b>
          <b class="mono">{reading.grid_frequency.toFixed(2)} Hz</b>
        {/if}
      </span>
    {/if}
  </div>

  <div aria-hidden="true" class="label bl" style:--c="var(--batt)">
    <span class="name">Battery</span>
    <span class="value mono">{bN}<small>{bU}</small></span>
    <span class="detail">
      <span>{verb(f?.battery, 'Discharging', 'Charging')}</span>
      {#if reading}
        <b class="mono soc-text">{Math.round(reading.battery_soc)}%</b>
        <b class="mono">{reading.battery_voltage.toFixed(1)} V</b>
      {/if}
    </span>
  </div>

  <div aria-hidden="true" class="label br" style:--c="var(--load)">
    <span class="name">Home</span>
    <span class="value mono">{lN}<small>{lU}</small></span>
  </div>

  {#if lines}
    <div class="weather">
      <span class="wx">{lines.weather}</span>
      {#if lines.solar}<span class="sol">{lines.solar}</span>{/if}
    </div>
  {/if}
</figure>

<style>
  .flow {
    position: relative;
    margin: 0;
    border-radius: 16px;
    --pad: 16px;
    padding: var(--pad);
    container-type: inline-size;
    display: flex;
    flex-direction: column;
    transition: opacity 0.4s, filter 0.4s;
  }
  .flow.stale {
    opacity: 0.5;
    filter: saturate(0.4);
  }
  svg {
    display: block;
    width: 100%;
    height: auto;
    overflow: visible;
  }
  .track {
    fill: none;
    stroke-opacity: 0.22;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .track.idle {
    stroke-opacity: 0.12;
    stroke-dasharray: 2 6;
  }
  .dots {
    fill: none;
    stroke-linecap: round;
  }
  .inverter {
    fill: var(--panel-2);
    stroke: var(--line-strong);
    stroke-width: 1.5;
  }
  .sine {
    fill: none;
    stroke: var(--muted);
    stroke-width: 2;
    stroke-linecap: round;
  }
  .disc {
    fill: var(--panel-2);
  }
  .ring {
    fill: none;
    stroke: currentColor;
    stroke-width: 2;
  }
  .soc-track {
    fill: none;
    stroke: currentColor;
    stroke-opacity: 0.2;
    stroke-width: 3;
  }
  .soc {
    fill: none;
    stroke: currentColor;
    stroke-width: 3;
    stroke-linecap: round;
  }
  .node.idle .ring {
    stroke-opacity: 0.4;
  }
  .node.idle :global(.icon) {
    opacity: 0.6;
  }
  .node.down .ring {
    stroke-dasharray: 4 4;
  }

  /* Labels sit under each node; positions mirror the SVG geometry. */
  .label {
    position: absolute;
    display: flex;
    flex-direction: column;
    gap: 2px;
    /* stop short of the inverter bus (x 32 → 180) */
    max-width: calc(100cqi * 148 / 440);
  }
  /* 100cqi is the SVG's rendered width, so 1 viewBox unit = 100cqi / 440. */
  .tl, .bl { left: calc(var(--pad) + 100cqi * 32 / 440); }
  .tr, .br { right: calc(var(--pad) + 100cqi * 32 / 440); align-items: flex-end; text-align: right; }
  .tl, .tr { top: calc(var(--pad) + 100cqi * 80 / 440); }
  .bl, .br { top: calc(var(--pad) + 100cqi * 264 / 440); }
  @media (min-width: 900px) {
    .flow { --pad: 24px; }
  }

  /* Narrow panel: the two parts stack, no divider. */
  .weather {
    margin-top: auto;
    padding-top: 20px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: clamp(0.6875rem, 2.5cqi, 0.8125rem);
    color: var(--muted);
    line-height: 1.5;
  }
  /* Wide enough for both on one line: weather left, solar right, divider. */
  @container (min-width: 520px) {
    .weather {
      flex-direction: row;
      justify-content: space-between;
      padding-top: 12px;
    }
    .sol {
      text-align: right;
      border-left: 1px solid var(--line-strong);
      padding-left: 0.9em;
      margin-left: 0.9em;
    }
  }

  .name {
    font-size: clamp(0.75rem, 2.6cqi, 0.875rem);
    color: var(--muted);
  }
  .value {
    color: var(--c);
    font-size: clamp(1.125rem, 5.6cqi, 2rem);
    font-weight: 700;
    line-height: 1.1;
    letter-spacing: -0.02em;
    white-space: nowrap;
  }
  .value small {
    font-size: 0.5em;
    font-weight: 500;
    color: var(--muted);
    margin-left: 0.3em;
    letter-spacing: 0;
  }
  .detail {
    display: flex;
    flex-wrap: wrap;
    gap: 0 0.75em;
    font-size: clamp(0.6875rem, 2.5cqi, 0.8125rem);
    color: var(--muted);
    line-height: 1.5;
  }
  .tr .detail { justify-content: flex-end; }
  .detail b {
    font-weight: 500;
    color: var(--text);
  }
  .soc-text {
    color: var(--batt) !important;
  }
</style>
