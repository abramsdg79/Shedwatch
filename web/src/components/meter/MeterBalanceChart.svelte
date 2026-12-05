<script lang="ts">
  import { onMount } from 'svelte'
  import uPlot from 'uplot'
  import 'uplot/dist/uPlot.min.css'
  import { balanceColumns, forecastFan, gapAt, gapText, labelledSteps, markers, resetSteps, signedKwh } from '../../lib/meterChart'
  import type { MeterView } from '../../lib/types'

  interface Props {
    view: MeterView
    /** The x window (ms). */
    window: { min: number; max: number }
  }
  let { view, window: win }: Props = $props()

  let host: HTMLDivElement
  let u: uPlot | null = null
  let hoverIdx = $state<number | null>(null)
  let hoverS = $state<number | null>(null)

  // Plain derived data the draw hooks read.
  const cols = $derived(balanceColumns(view.series, view.gaps))
  const fan = $derived(forecastFan(view))
  const marks = $derived(markers(view))
  const steps = $derived(resetSteps(view))
  const floor = $derived(view.forecast?.floor_kwh ?? null)

  const fmtTime = (ms: number) =>
    new Date(ms).toLocaleString(undefined, { weekday: 'short', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })

  const readout = $derived.by(() => {
    const g = hoverS === null ? null : gapAt(view.gaps, hoverS)
    if (g) return gapText(g)
    const i = hoverIdx
    if (i === null || !view.series[i]) return null
    const [t, mid, low] = view.series[i]
    const step = steps.find((s) => s.tMs === t && s.discrepancy !== null)
    const check = step ? ` · logged ${signedKwh(step.discrepancy!)} vs the estimate` : ''
    return `${fmtTime(t)}: ~${mid.toFixed(0)} kWh (low ${low.toFixed(0)})${check}`
  })

  function cssVar(name: string): string {
    return getComputedStyle(document.documentElement).getPropertyValue(name).trim()
  }
  const pad2 = (n: number) => String(n).padStart(2, '0')
  function xTicks(_u: uPlot, splits: number[], _ax: number, _space: number, incr: number): string[] {
    return splits.map((s) => {
      const d = new Date(s * 1000)
      if (incr >= 86_400 || (d.getHours() === 0 && d.getMinutes() === 0))
        return d.toLocaleDateString(undefined, { day: 'numeric', month: 'short' })
      return `${pad2(d.getHours())}:${pad2(d.getMinutes())}`
    })
  }
  const heightFor = (w: number) => (w < 560 ? 220 : 280)

  /** The y extent: the series, the floor, the fan and the dots. */
  function yExtent(): [number, number] {
    const vs: number[] = []
    for (const col of [cols.band, cols.low]) for (const v of col) if (v !== null) vs.push(v)
    if (floor !== null) vs.push(floor)
    for (const e of [fan.mid, fan.low]) if (e) vs.push(e.v0, e.v1)
    for (const m of marks) vs.push(m.kwh)
    if (!vs.length) return [0, 100]
    return [Math.min(...vs), Math.max(...vs)]
  }

  function render() {
    if (!u) return
    u.setData([cols.x, cols.mid, cols.dotted, cols.band, cols.low], false)
    u.setScale('x', { min: win.min / 1000, max: win.max / 1000 })
  }

  $effect(() => {
    void cols
    void win
    void fan
    void marks
    void steps
    render()
  })

  onMount(() => {
    const c = {
      grid: cssVar('--grid'),
      pv: cssVar('--pv'),
      bad: cssVar('--bad'),
      text: cssVar('--text'),
      muted: cssVar('--muted'),
      faint: cssVar('--faint'),
      line: cssVar('--line'),
      panel: cssVar('--panel'),
    }
    const px = uPlot.pxRatio
    const sans = cssVar('--sans')
    const axis = { stroke: c.muted, font: `11px ${sans}`, grid: { stroke: c.line, width: 1 }, ticks: { show: false } }

    const X = (u: uPlot, ms: number) => u.valToPos(ms / 1000, 'x', true)
    const Y = (u: uPlot, v: number) => u.valToPos(v, 'y', true)

    const overlay: uPlot.Plugin = {
      hooks: {
        // gaps: hatched behind everything
        drawClear: (u) => {
          const { ctx } = u
          const { left, top, width, height } = u.bbox
          ctx.save()
          ctx.beginPath()
          ctx.rect(left, top, width, height)
          ctx.clip()
          for (const g of view.gaps) {
            const x0 = X(u, g.from_s * 1000)
            const x1 = X(u, g.to_s * 1000)
            if (x1 < left || x0 > left + width) continue
            ctx.fillStyle = 'rgb(139 152 169 / 0.08)'
            ctx.fillRect(x0, top, Math.max(x1 - x0, px), height)
            ctx.strokeStyle = 'rgb(139 152 169 / 0.3)'
            ctx.lineWidth = px
            ctx.beginPath()
            for (let x = x0 - height; x < x1; x += 7 * px) {
              ctx.moveTo(Math.max(x, x0), top + height - (Math.max(x, x0) - x))
              ctx.lineTo(Math.min(x + height, x1), top + height - (Math.min(x + height, x1) - x))
            }
            ctx.stroke()
          }
          ctx.restore()
        },
        draw: (u) => {
          const { ctx } = u
          const { left, top, width, height } = u.bbox
          ctx.save()
          ctx.beginPath()
          ctx.rect(left, top, width, height)
          ctx.clip()
          ctx.font = `600 ${10 * px}px ${sans}`
          ctx.textAlign = 'left' // uPlot's axes leave it set to something else

          // floor
          if (floor !== null) {
            const y = Y(u, floor)
            ctx.strokeStyle = c.bad
            ctx.globalAlpha = 0.8
            ctx.lineWidth = 1.25 * px
            ctx.setLineDash([6 * px, 4 * px])
            ctx.beginPath()
            ctx.moveTo(left, y)
            ctx.lineTo(left + width, y)
            ctx.stroke()
            ctx.setLineDash([])
            ctx.globalAlpha = 1
            ctx.fillStyle = '#fca5a5'
            ctx.textBaseline = 'bottom'
            ctx.fillText(`Floor ${floor.toFixed(0)}`, left + 6 * px, y - 3 * px)
          }

          // forecast fan
          const { mid, low } = fan
          if (mid && low) {
            ctx.fillStyle = c.grid + '1f'
            ctx.beginPath()
            ctx.moveTo(X(u, mid.t0), Y(u, mid.v0))
            ctx.lineTo(X(u, mid.t1), Y(u, mid.v1))
            ctx.lineTo(X(u, low.t1), Y(u, low.v1))
            ctx.lineTo(X(u, low.t0), Y(u, low.v0))
            ctx.closePath()
            ctx.fill()
          }
          ctx.setLineDash([4 * px, 4 * px])
          ctx.lineWidth = 1.25 * px
          for (const [e, colour] of [
            [mid, c.grid],
            [low, c.muted],
          ] as const) {
            if (!e) continue
            ctx.strokeStyle = colour
            ctx.beginPath()
            ctx.moveTo(X(u, e.t0), Y(u, e.v0))
            ctx.lineTo(X(u, e.t1), Y(u, e.v1))
            ctx.stroke()
          }
          ctx.setLineDash([])

          // reset labels
          ctx.textBaseline = 'middle'
          ctx.fillStyle = c.text
          ctx.strokeStyle = c.panel
          ctx.lineWidth = 3 * px
          ctx.lineJoin = 'round'
          for (const s of labelledSteps(steps, u.width)) {
            if (s.discrepancy === null) continue
            const [x, y, t] = [X(u, s.tMs) + 7 * px, Y(u, (s.from + s.to) / 2), signedKwh(s.discrepancy)]
            ctx.strokeText(t, x, y) // a halo, so the label reads over the line
            ctx.fillText(t, x, y)
          }

          // readings and top-ups
          for (const m of marks) {
            const x = X(u, m.tMs)
            const y = Y(u, m.kwh)
            const r = 4 * px
            ctx.beginPath()
            if (m.shape === 'diamond') {
              const d = 5.5 * px
              ctx.moveTo(x, y - d)
              ctx.lineTo(x + d, y)
              ctx.lineTo(x, y + d)
              ctx.lineTo(x - d, y)
              ctx.closePath()
            } else ctx.arc(x, y, r, 0, Math.PI * 2)
            ctx.fillStyle = m.tone === 'unrecorded_topup' ? c.grid : m.shape === 'diamond' ? c.pv : c.text
            ctx.fill()
            ctx.lineWidth = (m.tone === 'discrepancy' ? 2.5 : 1.5) * px
            ctx.strokeStyle = m.tone === 'discrepancy' ? c.bad : c.panel
            ctx.stroke()
          }
          ctx.restore()
        },
      },
    }

    const width = host.clientWidth
    u = new uPlot(
      {
        width,
        height: heightFor(width),
        legend: { show: false },
        padding: [10, 8, 0, 0],
        cursor: { y: false, points: { show: false }, drag: { x: false, y: false } },
        scales: {
          x: { time: true },
          y: {
            range: () => {
              const [lo, hi] = yExtent()
              return uPlot.rangeNum(Math.max(0, lo), hi, 0.1, true)
            },
          },
        },
        axes: [
          { ...axis, values: xTicks, space: 64, size: 30 },
          { ...axis, values: (_u, s) => s.map((v) => `${v}`), size: 44, label: 'kWh', labelSize: 14, labelFont: `11px ${sans}` },
        ],
        series: [
          {},
          { label: 'Estimate', stroke: c.grid, width: 2, points: { show: false } },
          { label: 'Estimate across a gap', stroke: c.grid, width: 2, dash: [2, 4], points: { show: false } },
          { label: 'Band top', stroke: 'transparent', width: 0, points: { show: false } },
          { label: 'Low', stroke: c.faint, width: 1, points: { show: false } },
        ],
        bands: [{ series: [3, 4], fill: c.grid + '26' }],
        hooks: {
          setCursor: [
            (u) => {
              hoverIdx = u.cursor.idx ?? null
              const l = u.cursor.left
              hoverS = l === undefined || l < 0 ? null : u.posToVal(l, 'x')
            },
          ],
        },
        plugins: [overlay],
      },
      [[], [], [], [], []],
      host,
    )
    render()

    const ro = new ResizeObserver(() => {
      const w = host.clientWidth
      if (u && w > 0 && w !== u.width) u.setSize({ width: w, height: heightFor(w) })
    })
    ro.observe(host)
    return () => {
      ro.disconnect()
      u?.destroy()
      u = null
    }
  })

  const gapCount = $derived(view.gaps.length)
</script>

<div class="balance">
  <div class="key" aria-hidden="true">
    <span><i class="ln"></i>Estimate</span>
    <span><i class="rng"></i>Range</span>
    <span><i class="dot"></i>Reading</span>
    <span><i class="dot bad"></i>Discrepancy</span>
    <span><i class="dot blue"></i>Unrecorded top-up</span>
    <span><i class="dia"></i>Top-up</span>
    <span><i class="ln dash bad"></i>Floor</span>
    {#if gapCount}<span><i class="hatch"></i>Data gap</span>{/if}
  </div>
  <div
    class="plot"
    bind:this={host}
    role="img"
    aria-label="Chart of the estimated meter balance in kWh with its range, {marks.length} logged entr{marks.length === 1
      ? 'y'
      : 'ies'} as dots, the floor as a dashed line{gapCount ? `, ${gapCount} data gap${gapCount === 1 ? '' : 's'} hatched` : ''}, and the forecast to the floor."
  ></div>
  <p class="readout" aria-live="polite">{readout ?? ' '}</p>
</div>

<style>
  .balance {
    min-width: 0;
  }
  .key {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    margin: 12px 0 6px;
    font-size: 0.6875rem;
    color: var(--muted);
  }
  .key span {
    display: inline-flex;
    align-items: center;
    gap: 5px;
  }
  .ln {
    width: 14px;
    border-top: 2px solid var(--grid);
  }
  .ln.dash {
    border-top-style: dashed;
  }
  .ln.bad {
    border-top-color: var(--bad);
  }
  .rng {
    width: 14px;
    height: 8px;
    background: rgb(96 165 250 / 0.2);
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--text);
  }
  .dot.bad {
    background: var(--panel);
    box-shadow: 0 0 0 2px var(--bad);
  }
  .dot.blue {
    background: var(--grid);
  }
  .dia {
    width: 8px;
    height: 8px;
    background: var(--pv);
    transform: rotate(45deg);
  }
  .hatch {
    width: 14px;
    height: 8px;
    background: repeating-linear-gradient(135deg, rgb(139 152 169 / 0.45) 0 1px, transparent 1px 4px);
  }
  .plot {
    width: 100%;
    min-height: 220px;
  }
  @media (min-width: 560px) {
    .plot {
      min-height: 280px;
    }
  }
  .readout {
    margin: 4px 0 0;
    font-size: 0.75rem;
    color: var(--muted);
    min-height: 1.2em;
  }
  .plot :global(.u-cursor-x) {
    border-right: 1px solid var(--line-strong);
  }
  .plot :global(.uplot) {
    font-family: var(--sans);
    width: 100%;
  }
</style>
