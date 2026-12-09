<script lang="ts">
  import { onMount, untrack } from 'svelte'
  import uPlot from 'uplot'
  import 'uplot/dist/uPlot.min.css'
  import { api } from '../lib/api'
  import { energyTotals } from '../lib/energy'
  import { outagePeriods } from '../lib/flow'
  import { axisPower, batteryPower, kwh, power } from '../lib/format'
  import { isLive, rangeBounds, rangeLabel, toLocalInput, validateCustom, type Range, type RangeKey } from '../lib/range'
  import { nextStep } from '../lib/reload'
  import { appendReading, fromSamples, stepFor, type Series } from '../lib/series'
  import type { Event, Reading } from '../lib/types'

  interface Props {
    range: Range
    /** events for the range, used for the outage bands */
    events: Event[]
    reading: Reading | null
  }
  let { range = $bindable(), events, reading }: Props = $props()

  const TABS: { key: RangeKey; label: string }[] = [
    { key: 'today', label: 'Today' },
    { key: '24h', label: '24h' },
    { key: '7d', label: '7d' },
    { key: '30d', label: '30d' },
    { key: 'custom', label: 'Custom' },
  ]
  // Live 1 s points pile up on Today/24h; past this, refetch the downsampled history.
  const LIVE_CAP = 6000

  // `chart`/`idx`: which chart the line is on and its uPlot series index there.
  const LINES = [
    { key: 'pv', label: 'Solar', colour: 'var(--pv)', chart: 'main', idx: 1 },
    { key: 'load', label: 'Home', colour: 'var(--load)', chart: 'main', idx: 2 },
    { key: 'grid', label: 'Grid', colour: 'var(--grid)', chart: 'main', idx: 3 },
    { key: 'batt', label: 'Battery', colour: 'var(--batt)', chart: 'batt', idx: 1 },
    { key: 'soc', label: 'Battery %', colour: 'var(--batt)', chart: 'batt', idx: 2 },
  ] as const

  let host: HTMLDivElement
  let bhost: HTMLDivElement
  /** main chart: solar, home, grid */
  let u: uPlot | null = null
  /** battery chart: battery power and charge, below the main one */
  let ub: uPlot | null = null
  // Plain (non-reactive) chart data; `version` tells the legend it changed.
  let series = $state.raw<Series | null>(null)
  let loadedFrom = 0
  let periods = $state.raw<[number, number][]>([])
  let dirty = false
  let version = $state(0)

  let loading = $state(true)
  let failed = $state(false)
  let zoom = $state<{ min: number; max: number } | null>(null)
  let hoverIdx = $state<number | null>(null)
  let hidden = $state<Record<string, boolean>>({})

  let customOpen = $state(untrack(() => range.key === 'custom'))
  let customFrom = $state('')
  let customTo = $state('')
  const customCheck = $derived(validateCustom(customFrom, customTo))
  const activeTab = $derived(customOpen ? 'custom' : range.key)
  const spansDays = $derived.by(() => {
    const b = rangeBounds(range, Date.now())
    return b.toMs - b.fromMs > 86_400_000 || range.key === '24h'
  })

  function pick(key: RangeKey) {
    if (key === 'custom') {
      const b = rangeBounds(range, Date.now())
      customFrom = toLocalInput(b.fromMs)
      customTo = toLocalInput(b.toMs)
      customOpen = true
      return
    }
    customOpen = false
    range = { key }
  }

  function applyCustom(e: SubmitEvent) {
    e.preventDefault()
    if (customCheck.ok) range = { key: 'custom', fromMs: customCheck.fromMs, toMs: customCheck.toMs }
  }

  // ---- chart --------------------------------------------------------------

  function fullX(): { min: number; max: number } {
    const b = rangeBounds(range, Date.now())
    const last = series?.t.at(-1) ?? 0
    return { min: b.fromMs / 1000, max: Math.max(b.toMs / 1000, isLive(range.key) ? last : 0) }
  }

  function computePeriods() {
    const b = rangeBounds(range, Date.now())
    periods = outagePeriods(events, b.fromMs, isLive(range.key) ? Date.now() : b.toMs)
  }

  function render() {
    if (!u || !ub || !series) return
    u.setData([series.t, series.pv, series.load, series.grid], false)
    ub.setData([series.t, series.batt, series.soc], false)
    setX(zoom ?? fullX())
    dirty = false
    version++
  }

  // Failed background refetches (rollover / live cap), for the retry backoff.
  let failures = 0
  let lastFailureAt: number | null = null

  let token = 0
  /** `background`: a refetch of the same range driven by live data, not by the user. */
  async function load(background = false) {
    const my = ++token
    const r = range
    const b = rangeBounds(r, Date.now())
    loading = true
    try {
      const samples = await api.history(Math.floor(b.fromMs / 1000), Math.ceil(b.toMs / 1000))
      if (my !== token) return
      series = fromSamples(samples, stepFor((b.toMs - b.fromMs) / 1000))
      loadedFrom = b.fromMs
      failed = false
      failures = 0
      lastFailureAt = null
      computePeriods()
      render()
    } catch (err) {
      if (my !== token) return
      console.warn('could not load history', err)
      // A background refetch keeps showing the data it has and retries later.
      if (background) {
        failures++
        lastFailureAt = Date.now()
      } else failed = true
    } finally {
      if (my === token) loading = false
    }
  }

  // Refetch when the range changes (and drop any zoom from the old range).
  $effect(() => {
    void range
    untrack(() => {
      zoom = null
      failures = 0
      lastFailureAt = null
      load()
    })
  })

  // Outage bands follow the events list.
  $effect(() => {
    void events
    untrack(() => {
      computePeriods()
      u?.redraw(false, false)
      ub?.redraw(false, false)
    })
  })

  // Live ticks extend Today/24h; the redraw is batched to once a second below.
  $effect(() => {
    const r = reading
    untrack(() => {
      if (!r || !series || loading || !isLive(range.key)) return
      if (appendReading(series, r, rangeBounds(range, Date.now()).fromMs / 1000)) dirty = true
    })
  })

  function flush() {
    if (!series) return
    const now = Date.now()
    // Today moves to a new day at midnight; a long-open page also needs the
    // 1 s points folded back into server-side downsampled history.
    const step = nextStep({
      loading,
      dirty,
      failures,
      lastFailureAt,
      now,
      rollover: range.key === 'today' && rangeBounds(range, now).fromMs !== loadedFrom,
      overCap: series.t.length > LIVE_CAP,
    })
    if (step === 'reload') void load(true)
    else if (step === 'render') {
      computePeriods()
      render()
    }
  }

  function setX(x: { min: number; max: number }) {
    u?.setScale('x', x)
    ub?.setScale('x', x)
  }

  function resetZoom() {
    zoom = null
    setX(fullX())
  }

  function toggle(i: number) {
    const l = LINES[i]
    hidden[l.key] = !hidden[l.key]
    ;(l.chart === 'main' ? u : ub)?.setSeries(l.idx, { show: !hidden[l.key] })
  }

  function cssVar(name: string): string {
    return getComputedStyle(document.documentElement).getPropertyValue(name).trim()
  }

  const pad = (n: number) => String(n).padStart(2, '0')
  function xTicks(_u: uPlot, splits: number[], _ax: number, _space: number, incr: number): string[] {
    return splits.map((s) => {
      const d = new Date(s * 1000)
      const midnight = d.getHours() === 0 && d.getMinutes() === 0
      if (incr >= 86_400 || midnight) return d.toLocaleDateString(undefined, { day: 'numeric', month: 'short' })
      return `${pad(d.getHours())}:${pad(d.getMinutes())}`
    })
  }

  function heightFor(width: number): number {
    return width < 560 ? 230 : 300
  }
  function battHeightFor(width: number): number {
    return width < 560 ? 100 : 130
  }

  onMount(() => {
    const c = {
      pv: cssVar('--pv'),
      load: cssVar('--load'),
      grid: cssVar('--grid'),
      batt: cssVar('--batt'),
      muted: cssVar('--muted'),
      faint: cssVar('--faint'),
      line: cssVar('--line'),
      panel: cssVar('--panel'),
      bad: cssVar('--bad'),
    }
    const px = uPlot.pxRatio
    const font = `11px ${cssVar('--sans')}`
    const axis = {
      stroke: c.muted,
      font,
      grid: { stroke: c.line, width: 1 },
      ticks: { show: false },
    }

    // Outage bands; `label` adds the "Grid down" text (main chart only).
    const bandsPlugin = (label: boolean): uPlot.Plugin => ({
      hooks: {
        drawClear: (u) => {
          if (!periods.length) return
          const { ctx } = u
          const { left, top, width, height } = u.bbox
          ctx.save()
          ctx.beginPath()
          ctx.rect(left, top, width, height)
          ctx.clip()
          ctx.font = `600 ${11 * px}px ${cssVar('--sans')}`
          ctx.textBaseline = 'top'
          for (const [a, b] of periods) {
            const x0 = u.valToPos(a / 1000, 'x', true)
            const x1 = u.valToPos(b / 1000, 'x', true)
            if (x1 < left || x0 > left + width) continue
            const w = Math.max(x1 - x0, 1.5 * px)
            ctx.fillStyle = 'rgb(239 68 68 / 0.13)'
            ctx.fillRect(x0, top, w, height)
            ctx.fillStyle = 'rgb(239 68 68 / 0.75)'
            ctx.fillRect(x0, top, w, 2 * px)
            if (label && w > 74 * px) {
              ctx.fillStyle = '#fca5a5'
              ctx.fillText('Grid down', Math.max(x0, left) + 6 * px, top + 7 * px)
            }
          }
          ctx.restore()
        },
      },
    })

    const solarFill = (u: uPlot) => {
      const g = u.ctx.createLinearGradient(0, u.bbox.top, 0, u.bbox.top + u.bbox.height)
      g.addColorStop(0, c.pv + '55')
      g.addColorStop(1, c.pv + '00')
      return g
    }

    // Both charts share the hover line (cursor sync), zoom and double-click reset.
    const sync = uPlot.sync('timeline')
    const cursor = (): uPlot.Cursor => ({
      y: false,
      sync: { key: sync.key },
      points: { size: 7, width: 2, fill: c.panel },
      drag: { x: true, y: false, setScale: false },
      bind: {
        dblclick: () => () => {
          resetZoom()
          return null
        },
      },
    })
    const hooks: uPlot.Hooks.Arrays = {
      setCursor: [(u) => (hoverIdx = u.cursor.idx ?? null)],
      setSelect: [
        (u) => {
          const { left, width } = u.select
          if (width > 4) {
            zoom = { min: u.posToVal(left, 'x'), max: u.posToVal(left + width, 'x') }
            setX(zoom)
          }
          u.setSelect({ left: 0, top: 0, width: 0, height: 0 }, false)
        },
      ],
    }
    // Same left axis width on both, and the main chart keeps a right gutter the
    // width of the battery chart's % axis, so the two plot areas line up.
    const LEFT_AXIS = 60
    const RIGHT_AXIS = 44

    const width = host.clientWidth
    u = new uPlot(
      {
        width,
        height: heightFor(width),
        legend: { show: false },
        padding: [10, 4 + RIGHT_AXIS, 0, 0],
        cursor: cursor(),
        scales: {
          x: { time: true },
          W: {
            range: (_u, min, max) => uPlot.rangeNum(Math.min(0, min ?? 0), Math.max(500, max ?? 0), 0.1, true),
          },
        },
        axes: [
          // time labels go under the battery chart; keep the grid lines here
          { ...axis, values: (_u, splits) => splits.map(() => ''), space: 64, size: 4 },
          { ...axis, scale: 'W', values: (_u, s) => axisPower(s), size: LEFT_AXIS },
        ],
        series: [
          {},
          { label: 'Solar', scale: 'W', stroke: c.pv, width: 1.75, fill: solarFill, points: { show: false } },
          { label: 'Home', scale: 'W', stroke: c.load, width: 1.5, points: { show: false } },
          { label: 'Grid', scale: 'W', stroke: c.grid, width: 1.5, points: { show: false } },
        ],
        hooks,
        plugins: [bandsPlugin(true)],
      },
      [[], [], [], []],
      host,
    )
    ub = new uPlot(
      {
        width,
        height: battHeightFor(width),
        legend: { show: false },
        padding: [6, 4, 0, 0],
        cursor: cursor(),
        scales: {
          x: { time: true },
          B: {
            range: (_u, min, max) => uPlot.rangeNum(Math.min(-500, min ?? 0), Math.max(500, max ?? 0), 0.1, true),
          },
          '%': { range: [0, 100] },
        },
        axes: [
          { ...axis, values: xTicks, space: 64, size: 30 },
          { ...axis, scale: 'B', values: (_u, s) => axisPower(s), size: LEFT_AXIS, space: 28 },
          {
            ...axis,
            scale: '%',
            side: 1,
            grid: { show: false },
            values: (_u, s) => s.map((v) => `${v}%`),
            size: RIGHT_AXIS,
            splits: () => [0, 50, 100],
          },
        ],
        series: [
          {},
          // positive = discharging, drawn above zero
          { label: 'Battery', scale: 'B', stroke: c.batt, width: 1.5, fill: c.batt + '33', fillTo: 0, points: { show: false } },
          { label: 'Battery %', scale: '%', stroke: c.batt, width: 1.5, dash: [5, 4], points: { show: false } },
        ],
        hooks,
        plugins: [bandsPlugin(false)],
      },
      [[], [], []],
      bhost,
    )
    render()

    const ro = new ResizeObserver(() => {
      const w = host.clientWidth
      if (!u || !ub || w <= 0 || w === u.width) return
      u.setSize({ width: w, height: heightFor(w) })
      ub.setSize({ width: w, height: battHeightFor(w) })
    })
    ro.observe(host)
    const timer = setInterval(flush, 1000)
    return () => {
      clearInterval(timer)
      ro.disconnect()
      u?.destroy()
      ub?.destroy()
      u = null
      ub = null
    }
  })

  // ---- legend -------------------------------------------------------------

  const legend = $derived.by(() => {
    void version
    const s = series
    if (!s || !s.t.length) return null
    let i = hoverIdx
    if (i === null) {
      i = s.t.length - 1
      while (i > 0 && s.pv[i] === null) i--
    }
    const v = (col: (number | null)[]) => col[i!] ?? null
    const t = s.t[i]
    const time =
      hoverIdx === null && isLive(range.key)
        ? 'Now'
        : new Date(t * 1000).toLocaleString(undefined, {
            ...(spansDays ? { weekday: 'short', day: 'numeric', month: 'short' } : {}),
            hour: '2-digit',
            minute: '2-digit',
            hourCycle: 'h23',
            ...(spansDays ? {} : { second: '2-digit' }),
          })
    const pv = v(s.pv)
    const load = v(s.load)
    const grid = v(s.grid)
    const soc = v(s.soc)
    const batt = v(s.batt)
    return {
      time,
      values: [
        pv === null ? '—' : power(pv),
        load === null ? '—' : power(load),
        grid === null ? '—' : power(grid),
        batt === null ? '—' : batteryPower(batt),
        soc === null ? '—' : `${Math.round(soc)}%`,
      ],
    }
  })

  const empty = $derived.by(() => {
    void version
    return !loading && !failed && (series?.t.length ?? 0) === 0
  })
  const outageCount = $derived(periods.length)

  // ---- totals -------------------------------------------------------------

  // Energy over the visible window (the zoom, else the whole range), from the
  // inverter's own daily counters, so Today matches the tiles up top.
  const totals = $derived.by(() => {
    void version
    const s = series
    if (!s) return null
    const w = zoom ?? fullX()
    return energyTotals(s.t, s.kwh, w.min, w.max)
  })
  const TOTALS = [
    { key: 'pv', label: 'Solar', colour: 'var(--pv)' },
    { key: 'load', label: 'Home', colour: 'var(--load)' },
    { key: 'import', label: 'Grid import', colour: 'var(--grid)' },
    { key: 'export', label: 'Grid export', colour: 'var(--grid)' },
    { key: 'charge', label: 'Battery charged', colour: 'var(--batt)' },
    { key: 'discharge', label: 'Battery discharged', colour: 'var(--batt)' },
  ] as const
</script>

<section class="timeline panel" aria-labelledby="timeline-h">
  <header>
    <h2 id="timeline-h">Timeline <span>{rangeLabel(range, Date.now())}</span></h2>
    <div class="tabs" role="group" aria-label="Time range">
      {#each TABS as t (t.key)}
        <button type="button" aria-pressed={activeTab === t.key} onclick={() => pick(t.key)}>{t.label}</button>
      {/each}
    </div>
  </header>

  {#if customOpen}
    <form class="custom" onsubmit={applyCustom}>
      <label>From <input type="datetime-local" bind:value={customFrom} max={customTo} /></label>
      <label>To <input type="datetime-local" bind:value={customTo} min={customFrom} /></label>
      <button type="submit" disabled={!customCheck.ok}>Show</button>
      {#if !customCheck.ok}<span class="err" role="alert">{customCheck.error}</span>{/if}
    </form>
  {/if}

  <div class="legend">
    {#each LINES as l, i (l.key)}
      <button
        type="button"
        class="key"
        class:off={hidden[l.key]}
        style:--c={l.colour}
        aria-pressed={!hidden[l.key]}
        title="Show or hide {l.label}"
        onclick={() => toggle(i)}
      >
        <span class="swatch" class:dashed={l.key === 'soc'}></span>
        <span class="name">{l.label}</span>
        <span class="mono val">{legend?.values[i] ?? '—'}</span>
      </button>
    {/each}
    <span class="when mono">{legend?.time ?? ''}</span>
  </div>

  <div class="plot-wrap" class:busy={loading && series} aria-busy={loading}>
    <div
      class="plot"
      bind:this={host}
      role="img"
      aria-label="Chart of solar, home and grid power, {rangeLabel(range, Date.now())}. {outageCount} grid outage{outageCount === 1 ? '' : 's'} shaded."
    ></div>
    <div
      class="plot batt"
      bind:this={bhost}
      role="img"
      aria-label="Chart of battery power (above zero discharging, below zero charging) and battery charge, {rangeLabel(range, Date.now())}."
    ></div>
    {#if loading && !series}
      <div class="overlay">Loading…</div>
    {:else if failed}
      <div class="overlay bad">Could not load history. <button type="button" class="link" onclick={() => load()}>Retry</button></div>
    {:else if empty}
      <div class="overlay">No data in this range</div>
    {/if}
  </div>

  <footer>
    <span class="hint">
      {#if outageCount}<span class="band-key" aria-hidden="true"></span>Grid down{/if}
      <span class="drag">Drag across the chart to zoom</span>
    </span>
    {#if zoom}
      <button type="button" class="reset" onclick={resetZoom}>Reset zoom</button>
    {/if}
  </footer>

  <div class="totals" aria-label="Energy totals for {zoom ? 'the zoomed selection' : rangeLabel(range, Date.now())}">
    {#each TOTALS as t (t.key)}
      {@const [num, unit] = totals ? kwh(totals[t.key]).split(' ') : ['—', 'kWh']}
      <div class="total" style:--c={t.colour}>
        <div class="t-label">{t.label}{#if zoom}<span class="sel"> · selection</span>{/if}</div>
        <div class="t-value mono"><span class="t-num">{num}</span> <span class="t-unit">{unit}</span></div>
      </div>
    {/each}
  </div>
</section>

<style>
  .timeline {
    border-radius: 16px;
    padding: 16px 16px 12px;
    min-width: 0;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 10px 16px;
  }
  h2 {
    margin: 0;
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
    transition: color 0.15s, background-color 0.15s;
  }
  @media (max-width: 559px) {
    .tabs { width: 100%; }
    .tabs button { flex: 1; padding: 6px 0; }
  }
  .tabs button:hover {
    color: var(--text);
  }
  .tabs button[aria-pressed='true'] {
    color: var(--text);
    background: var(--panel-2);
    box-shadow: inset 0 0 0 1px var(--line-strong);
  }

  .custom {
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: 10px 12px;
    margin-top: 14px;
    padding: 12px;
    border-radius: 12px;
    background: var(--panel-2);
    border: 1px solid var(--line);
  }
  .custom label {
    display: grid;
    gap: 4px;
    font-size: 0.75rem;
    color: var(--muted);
  }
  .custom input {
    font: inherit;
    font-size: 0.8125rem;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--line-strong);
    border-radius: 8px;
    padding: 6px 8px;
  }
  .custom button {
    font: inherit;
    font-size: 0.8125rem;
    font-weight: 600;
    color: var(--bg);
    background: var(--pv);
    border: 0;
    border-radius: 8px;
    padding: 7px 14px;
    cursor: pointer;
  }
  .custom button:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  .err {
    font-size: 0.8125rem;
    color: #fca5a5;
    align-self: center;
  }

  .legend {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 6px;
    margin: 14px 0 6px;
  }
  .key {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    font: inherit;
    font-size: 0.8125rem;
    color: var(--muted);
    background: none;
    border: 1px solid transparent;
    border-radius: 8px;
    padding: 4px 8px;
    cursor: pointer;
    transition: opacity 0.15s, border-color 0.15s;
  }
  .key:hover {
    border-color: var(--line);
  }
  .key.off {
    opacity: 0.4;
  }
  .swatch {
    width: 14px;
    height: 0;
    border-top: 2px solid var(--c);
  }
  .swatch.dashed {
    border-top-style: dashed;
  }
  .val {
    color: var(--text);
    font-size: 0.8125rem;
    min-width: 4.5ch;
  }
  .when {
    margin-left: auto;
    padding: 0 4px;
    font-size: 0.75rem;
    color: var(--muted);
  }

  .plot-wrap {
    position: relative;
    transition: opacity 0.2s;
  }
  .plot-wrap.busy {
    opacity: 0.55;
  }
  /* The smaller chart heights; the charts size themselves from the panel's
     width (heightFor), which a viewport media query can't match. */
  .plot {
    width: 100%;
    min-height: 230px;
  }
  .plot.batt {
    min-height: 100px;
    margin-top: 6px;
  }
  .overlay {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    font-size: 0.875rem;
    color: var(--muted);
    pointer-events: none;
  }
  .overlay.bad {
    color: #fca5a5;
    pointer-events: auto;
  }
  .link {
    font: inherit;
    color: var(--text);
    background: none;
    border: 0;
    text-decoration: underline;
    cursor: pointer;
  }

  footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    min-height: 30px;
    margin-top: 4px;
    font-size: 0.75rem;
    color: var(--faint);
  }
  .hint {
    display: inline-flex;
    align-items: center;
    gap: 7px;
  }
  .band-key {
    width: 14px;
    height: 10px;
    border-radius: 2px;
    background: rgb(239 68 68 / 0.18);
    border-top: 2px solid rgb(239 68 68 / 0.75);
  }
  .drag {
    margin-left: 10px;
  }
  @media (hover: none) {
    .drag { display: none; }
  }
  .reset {
    font: inherit;
    font-size: 0.75rem;
    font-weight: 550;
    color: var(--text);
    background: var(--panel-2);
    border: 1px solid var(--line-strong);
    border-radius: 8px;
    padding: 5px 10px;
    cursor: pointer;
  }

  .totals {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
    margin-top: 10px;
    padding-top: 12px;
    border-top: 1px solid var(--line);
  }
  @media (min-width: 560px) {
    .totals { grid-template-columns: repeat(3, minmax(0, 1fr)); }
  }
  @media (min-width: 900px) {
    .totals { grid-template-columns: repeat(6, minmax(0, 1fr)); }
  }
  .total {
    position: relative;
    border-radius: 10px;
    padding: 9px 12px 10px;
    background: var(--panel-2);
    border: 1px solid var(--line);
    overflow: hidden;
    display: grid;
    gap: 6px;
  }
  .total::before {
    content: '';
    position: absolute;
    inset: 0 auto 0 0;
    width: 3px;
    background: var(--c);
    opacity: 0.85;
  }
  .t-label {
    font-size: 0.75rem;
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .sel {
    color: var(--faint);
  }
  .t-value {
    color: var(--c);
    white-space: nowrap;
  }
  .t-num {
    font-size: 1.125rem;
    font-weight: 700;
    letter-spacing: -0.02em;
  }
  .t-unit {
    font-size: 0.75rem;
    font-weight: 500;
    color: var(--muted);
  }

  button:focus-visible,
  input:focus-visible {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }

  /* uPlot theme */
  .plot :global(.u-select) {
    background: rgb(96 165 250 / 0.12);
    border-left: 1px solid rgb(96 165 250 / 0.5);
    border-right: 1px solid rgb(96 165 250 / 0.5);
  }
  .plot :global(.u-cursor-x) {
    border-right: 1px solid var(--line-strong);
  }
  .plot :global(.uplot) {
    font-family: var(--sans);
    width: 100%;
  }
</style>
