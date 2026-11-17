<script lang="ts">
  import { untrack } from 'svelte'
  import {
    METRICS,
    batteryKwh,
    batteryVerdict,
    dataQuality,
    dayEdges,
    inverterVerdict,
    isoDate,
    median,
    plan,
    solarVerdict,
    summarise,
    usableNights,
    type EnergyRange,
    type Verdict,
    type View,
  } from '../lib/analysis'
  import { api } from '../lib/api'
  import { nightSettings } from '../lib/tou'
  import type { EnergyAnalysis, InverterSettings } from '../lib/types'
  import BarChart, { type Bar } from './BarChart.svelte'

  interface Props {
    view: View
    /** shows a close button when given */
    onclose?: () => void
    /** the inverter's settings, when read */
    settings: InverterSettings | null
  }
  let { view = $bindable(), onclose, settings }: Props = $props()

  // ---- range + data -------------------------------------------------------

  let range = $state.raw<EnergyRange>({ key: '7d' })
  let customOpen = $state(false)
  let customFrom = $state(isoDate(Date.now() - 13 * 86_400_000))
  let customTo = $state(isoDate(Date.now()))
  const customOk = $derived(customFrom !== '' && customTo !== '' && customFrom <= customTo)

  let data = $state.raw<EnergyAnalysis | null>(null)
  let loading = $state(true)
  let failed = $state(false)
  let token = 0

  async function load() {
    const my = ++token
    loading = true
    try {
      const a = await api.energy(dayEdges(range, Date.now()))
      if (my !== token) return
      data = a
      failed = false
    } catch (err) {
      if (my !== token) return
      console.warn('could not load energy analysis', err)
      failed = true
    } finally {
      if (my === token) loading = false
    }
  }
  $effect(() => {
    void range
    untrack(load)
  })
  // Today's bar grows; refresh now and then.
  $effect(() => {
    const id = setInterval(() => {
      if (range.key !== 'custom') load()
    }, 300_000)
    return () => clearInterval(id)
  })

  function pick(key: '7d' | '30d' | 'custom') {
    if (key === 'custom') {
      customOpen = true
      return
    }
    customOpen = false
    range = { key }
  }
  function applyCustom(e: SubmitEvent) {
    e.preventDefault()
    if (customOk) range = { key: 'custom', from: customFrom, to: customTo }
  }
  const activeTab = $derived(customOpen ? 'custom' : range.key)
  const rangeText = $derived(
    range.key === 'custom'
      ? `${fmtDate(range.from)} – ${fmtDate(range.to)}`
      : range.key === '7d'
        ? 'Last 7 days'
        : 'Last 30 days',
  )
  function fmtDate(iso: string): string {
    const [y, m, d] = iso.split('-').map(Number)
    return new Date(y, m - 1, d).toLocaleDateString(undefined, { day: 'numeric', month: 'short' })
  }

  // ---- derived figures ----------------------------------------------------

  const days = $derived(data?.days ?? [])
  const quality = $derived(dataQuality(days))
  const summary = $derived(summarise(days))
  const todayStart = $derived(dayEdges({ key: '7d' }, Date.now())[6])

  const kwh = (v: number) => (v >= 100 ? v.toFixed(0) : v.toFixed(1))
  const dayLabel = (s: number) =>
    new Date(s * 1000).toLocaleDateString(undefined, days.length > 10 ? { day: 'numeric' } : { weekday: 'short', day: 'numeric' })
  const dayTitle = (s: number) => new Date(s * 1000).toLocaleDateString(undefined, { weekday: 'long', day: 'numeric', month: 'long' })

  function dayNote(coverage: number, start: number): string | undefined {
    if (start === todayStart) return 'Today so far'
    if (coverage === 0) return 'No data'
    if (coverage < 0.9) return `Only ${Math.round(coverage * 100)}% of the day recorded`
  }

  const meta = $derived(view === 'balance' ? null : METRICS.find((m) => m.key === view)!)
  const bars = $derived.by((): Bar[] =>
    days.map((d) => {
      const common = {
        label: dayLabel(d.start),
        title: dayTitle(d.start),
        faint: d.coverage < 0.9,
        note: dayNote(d.coverage, d.start),
      }
      if (view === 'balance')
        return {
          ...common,
          segments: [
            { name: 'Home from solar', value: d.home_from_solar, colour: 'var(--pv)' },
            { name: 'Home from battery', value: d.home_from_battery, colour: 'var(--batt)' },
            { name: 'Home from grid', value: d.home_from_grid, colour: 'var(--grid)' },
          ],
          marker: { name: 'Solar made', value: d.totals.pv, colour: '#fde68a' },
        }
      return { ...common, segments: [{ name: meta!.label, value: d.totals[view], colour: meta!.colour }] }
    }),
  )

  const homeTotal = $derived(days.reduce((a, d) => a + d.home_from_solar + d.home_from_battery + d.home_from_grid, 0))
  const share = (part: number) => (homeTotal > 0 ? Math.round((part / homeTotal) * 100) : 0)
  const fromSolar = $derived(days.reduce((a, d) => a + d.home_from_solar, 0))
  const fromBattery = $derived(days.reduce((a, d) => a + d.home_from_battery, 0))
  const fromGrid = $derived(days.reduce((a, d) => a + d.home_from_grid, 0))

  // ---- night planner inputs (what-if, kept in this browser) ----------------

  const KEY = 'sunsynk.planner'
  type Inputs = { capacity: number | null; shutdown: number | null; reserve: number; start: number }
  function loadInputs(): Inputs {
    try {
      const v = JSON.parse(localStorage.getItem(KEY) ?? 'null')
      if (v && typeof v === 'object') return { capacity: null, shutdown: null, reserve: 2, start: 100, ...v }
    } catch {
      /* storage unavailable */
    }
    return { capacity: null, shutdown: null, reserve: 2, start: 100 }
  }
  let inputs = $state(loadInputs())
  $effect(() => {
    const v = JSON.stringify(inputs)
    try {
      localStorage.setItem(KEY, v)
    } catch {
      /* storage unavailable */
    }
  })

  const known = $derived(data ? batteryKwh(data) : null)
  const capacity = $derived(inputs.capacity ?? known?.kwh ?? null)
  const capacitySource = $derived(
    inputs.capacity !== null ? 'entered here' : known?.source === 'config' ? 'from config.toml' : known ? 'estimated from discharge data' : null,
  )
  const shutdown = $derived(inputs.shutdown ?? settings?.battery_shutdown_soc ?? data?.system.shutdown_soc ?? 20)
  const shutdownSource = $derived(
    inputs.shutdown !== null ? 'entered here' : settings ? 'read from the inverter' : 'from config.toml',
  )
  const nights = $derived(usableNights(data?.nights ?? []))
  const thePlan = $derived(
    data && capacity
      ? plan(data.nights, {
          capacityKwh: capacity,
          shutdownSoc: shutdown,
          reserveHours: inputs.reserve,
          startSoc: inputs.start,
          efficiency: data.system.efficiency,
        })
      : null,
  )
  const nightNeedKwh = $derived(median(nights.map((n) => n.need_kwh)))
  const worstNeedKwh = $derived(nights.length ? Math.max(...nights.map((n) => n.need_kwh)) : null)
  const avgNightLoad = $derived(median(nights.map((n) => n.avg_load_w)))

  const clock = (ts: number) => new Date(ts * 1000).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
  function medianClock(tss: number[]): string | null {
    if (!tss.length) return null
    const mins = tss.map((t) => {
      const d = new Date(t * 1000)
      return d.getHours() * 60 + d.getMinutes()
    })
    const m = Math.round(median(mins)!)
    return `${String(Math.floor(m / 60) % 24).padStart(2, '0')}:${String(m % 60).padStart(2, '0')}`
  }
  const eveningAt = $derived(medianClock(nights.map((n) => n.start)))
  const morningAt = $derived(medianClock(nights.map((n) => n.end)))
  const inverterNight = $derived(settings && eveningAt && morningAt ? nightSettings(settings, eveningAt, morningAt) : null)

  const floorAt = $derived.by(() => {
    const m = thePlan?.typicalFloorMin
    if (m == null) return null
    const mm = Math.round(m) % 1440
    return `${String(Math.floor(mm / 60)).padStart(2, '0')}:${String(mm % 60).padStart(2, '0')}`
  })

  const nightBars = $derived.by((): Bar[] =>
    (thePlan?.nights ?? []).map((p) => ({
      label: new Date(p.night.start * 1000).toLocaleDateString(undefined, { weekday: 'short', day: 'numeric' }),
      title: `Night of ${new Date(p.night.start * 1000).toLocaleDateString(undefined, { weekday: 'long', day: 'numeric', month: 'short' })}, ${clock(p.night.start)} – ${clock(p.night.end)}`,
      segments: [{ name: 'Battery needed', value: p.needPct, colour: p.covered ? 'var(--batt)' : '#f59e0b' }],
      note: `${p.night.need_kwh.toFixed(1)} kWh · avg ${(p.night.avg_load_w / 1000).toFixed(2)} kW · ${
        p.covered ? 'battery lasts' : `reaches the floor at ${clock(p.floorAt ?? p.night.end)}`
      }`,
    })),
  )

  const verdicts = $derived.by((): { name: string; v: Verdict }[] =>
    data
      ? [
          { name: 'Inverter', v: inverterVerdict(days, data.system) },
          { name: 'Battery', v: batteryVerdict(thePlan, capacity, days) },
          { name: 'Solar panels', v: solarVerdict(days, summary) },
        ]
      : [],
  )
  const TONE = { ok: 'Fine', watch: 'Watch', tight: 'Undersized', unknown: 'Unknown' }

  function num(e: Event, min: number, max: number): number | null {
    const v = (e.currentTarget as HTMLInputElement).valueAsNumber
    return Number.isFinite(v) ? Math.min(max, Math.max(min, v)) : null
  }
</script>

<section class="energy panel" aria-labelledby="energy-h">
  <header>
    <h2 id="energy-h">Energy <span>{rangeText}</span></h2>
    <div class="head-right">
      <div class="tabs" role="group" aria-label="Energy range">
        {#each [['7d', '7 days'], ['30d', '30 days'], ['custom', 'Custom']] as [k, l] (k)}
          <button type="button" aria-pressed={activeTab === k} onclick={() => pick(k as '7d' | '30d' | 'custom')}>{l}</button>
        {/each}
      </div>
      {#if onclose}<button type="button" class="close" aria-label="Close energy panel" onclick={onclose}>×</button>{/if}
    </div>
  </header>

  {#if customOpen}
    <form class="custom" onsubmit={applyCustom}>
      <label>From <input type="date" bind:value={customFrom} max={customTo} /></label>
      <label>To <input type="date" bind:value={customTo} min={customFrom} /></label>
      <button type="submit" disabled={!customOk}>Show</button>
    </form>
  {/if}

  {#if data && !quality.enough}
    <p class="warn" role="note">
      <strong>Not enough data to be accurate yet.</strong>
      {quality.full} full day{quality.full === 1 ? '' : 's'} recorded{quality.withData > quality.full ? ` (plus ${quality.withData - quality.full} part day${quality.withData - quality.full === 1 ? '' : 's'})` : ''}
      and {nights.length} complete night{nights.length === 1 ? '' : 's'}. The figures and suggestions below will settle as more data comes in; give it at least {7} full days, ideally a few weeks with some grid outages.
    </p>
  {/if}

  {#if failed && !data}
    <p class="empty bad">Could not load the energy analysis. <button type="button" class="link" onclick={load}>Retry</button></p>
  {:else if !data}
    <p class="empty">Loading…</p>
  {:else}
    <div class="chips" role="group" aria-label="Chart">
      <button type="button" class="chip" aria-pressed={view === 'balance'} onclick={() => (view = 'balance')}>Balance</button>
      {#each METRICS as m (m.key)}
        <button type="button" class="chip" style:--c={m.colour} aria-pressed={view === m.key} onclick={() => (view = m.key)}>{m.label}</button>
      {/each}
    </div>

    <div class="headline" class:busy={loading}>
      {#if view === 'balance'}
        <span class="big mono">{kwh(homeTotal)} <small>kWh</small></span>
        <span>used by the home: <b style:color="var(--pv)">{share(fromSolar)}% solar</b>, <b style:color="var(--batt)">{share(fromBattery)}% battery</b>, <b style:color="var(--grid)">{share(fromGrid)}% grid</b>. The light tick on each bar is the solar made that day.</span>
      {:else}
        <span class="big mono" style:color={meta?.colour}>{kwh(summary.totals[view])} <small>kWh</small></span>
        <span>{meta?.label.toLowerCase()} in total over {summary.days} day{summary.days === 1 ? '' : 's'} with data, {kwh(summary.average[view])} kWh a day on average</span>
      {/if}
    </div>

    <BarChart
      {bars}
      unit="kWh"
      ariaLabel="Daily {view === 'balance' ? 'home energy by source' : meta?.label} for {rangeText}"
    />
    {#if view === 'balance'}
      <div class="legend">
        <span><i style:background="var(--pv)"></i>Home from solar</span>
        <span><i style:background="var(--batt)"></i>Home from battery</span>
        <span><i style:background="var(--grid)"></i>Home from grid</span>
        <span><i class="tick"></i>Solar made</span>
      </div>
    {/if}

    <div class="totals">
      {#each METRICS as m (m.key)}
        <button type="button" class="total" style:--c={m.colour} aria-pressed={view === m.key} onclick={() => (view = m.key)}>
          <span class="t-label">{m.label}</span>
          <span class="t-value mono"><b>{kwh(summary.totals[m.key])}</b> kWh</span>
          <span class="t-sub">{kwh(summary.average[m.key])} a day</span>
        </button>
      {/each}
      <div class="total" style:--c="var(--text)">
        <span class="t-label">Self-sufficiency</span>
        <span class="t-value mono"><b>{summary.selfSufficiency === null ? '–' : Math.round(summary.selfSufficiency * 100)}</b> %</span>
        <span class="t-sub">of home use not from the grid</span>
      </div>
      <div class="total" style:--c="var(--grid)">
        <span class="t-label">Grid import, daylight / dark</span>
        <span class="t-value mono"><b>{kwh(summary.importDaylight)}</b> / <b>{kwh(summary.importDark)}</b> kWh</span>
        <span class="t-sub">daylight: short of solar · dark: short of battery</span>
      </div>
    </div>

    <h3>Is the system big enough?</h3>
    <div class="verdicts">
      {#each verdicts as { name, v } (name)}
        <article class="verdict {v.tone}">
          <header><h4>{name}</h4><span class="badge">{TONE[v.tone]}</span></header>
          <p class="vh">{v.headline}</p>
          <ul>
            {#each v.detail as d (d)}<li>{d}</li>{/each}
          </ul>
        </article>
      {/each}
    </div>

    <h3>Night battery planner</h3>
    <p class="lead">
      How much battery it takes to run the home from the evening, when solar stops covering it{eveningAt ? ` (typically ${eveningAt})` : ''},
      to the morning, when it takes over again{morningAt ? ` (typically ${morningAt})` : ''}.
      {#if nightNeedKwh !== null}
        A typical night needs <b>{nightNeedKwh.toFixed(1)} kWh</b> from the battery{worstNeedKwh !== null && nights.length > 1 ? `, the heaviest ${worstNeedKwh.toFixed(1)} kWh` : ''}
        (home averaging {((avgNightLoad ?? 0) / 1000).toFixed(2)} kW, plus {Math.round((1 - data.system.efficiency) * 100)}% for inverter and battery losses).
      {/if}
    </p>

    <div class="inputs">
      <label>
        Usable battery (kWh)
        <input type="number" min="0.5" max="500" step="0.1" placeholder={known ? known.kwh.toFixed(1) : 'e.g. 10.6'} value={inputs.capacity ?? ''} oninput={(e) => (inputs.capacity = num(e, 0.5, 500))} />
        <small>{capacitySource ?? 'not known yet: enter it'}</small>
      </label>
      <label>
        Shutdown level (%)
        <input type="number" min="0" max="90" step="1" value={inputs.shutdown ?? shutdown} oninput={(e) => (inputs.shutdown = num(e, 0, 90))} />
        <small>{shutdownSource}</small>
      </label>
      <label>
        Outage reserve (hours)
        <input type="number" min="0" max="24" step="0.5" value={inputs.reserve} oninput={(e) => (inputs.reserve = num(e, 0, 24) ?? 0)} />
        <small>kept back for a grid outage at night</small>
      </label>
      <label>
        Charge at evening (%)
        <input type="number" min="1" max="100" step="1" value={inputs.start} oninput={(e) => (inputs.start = num(e, 1, 100) ?? 100)} />
        <small>usually 100 if it charges by day</small>
      </label>
    </div>

    {#if !capacity}
      <p class="empty">Enter the battery's usable size to turn the kWh above into a percentage and a discharge level.</p>
    {:else if thePlan && thePlan.nights.length}
      <div class="plan">
        <div class="answer">
          <span class="t-label">Lowest level to discharge to at night</span>
          <span class="big mono">{thePlan.floor}<small>%</small></span>
          <span class="t-sub">{shutdown}% shutdown + {Math.round(thePlan.reservePct)}% for a {inputs.reserve} h outage</span>
        </div>
        <div class="answer">
          <span class="t-label">Battery used on a typical night</span>
          <span class="big mono" class:over={(thePlan.typicalStart ?? 0) > inputs.start}>{Math.round(thePlan.typicalPct ?? 0)}<small>%</small></span>
          <span class="t-sub">
            {#if (thePlan.typicalStart ?? 0) <= inputs.start}
              start the night at {Math.ceil(thePlan.typicalStart ?? 0)}% or more to keep the {thePlan.floor}% floor{(thePlan.worstStart ?? 0) > (thePlan.typicalStart ?? 0) + 1 ? `; ${Math.min(100, Math.ceil(thePlan.worstStart ?? 0))}${(thePlan.worstStart ?? 0) > 100 ? '+' : ''}% for the heaviest night` : ''}
            {:else}
              more than the {inputs.start - thePlan.floor}% available above the floor, so the grid has to cover the rest of the night
            {/if}
          </span>
        </div>
        <div class="answer">
          <span class="t-label">Nights the battery lasts to morning</span>
          <span class="big mono">{thePlan.covered}<small> / {thePlan.nights.length}</small></span>
          <span class="t-sub">{floorAt ? `otherwise it typically reaches ${thePlan.floor}% around ${floorAt}, then the grid takes over` : 'starting from ' + inputs.start + '%'}</span>
        </div>
        <div class="answer">
          <span class="t-label">Grid energy moved to the battery</span>
          <span class="big mono">{(thePlan.avgSavedKwh ?? 0).toFixed(1)}<small> kWh a night</small></span>
          <span class="t-sub">≈ {((thePlan.avgSavedKwh ?? 0) * 30).toFixed(0)} kWh a month; it must be put back by solar the next day to be a real saving</span>
        </div>
      </div>

      <BarChart
        bars={nightBars}
        unit="%"
        ref={{ value: Math.max(0, inputs.start - thePlan.floor), label: `usable above ${thePlan.floor}%` }}
        ariaLabel="Battery percentage needed each night"
        height={180}
        format={(v) => v.toFixed(0)}
      />

      <div class="howto">
        <h4>Trying it on the inverter</h4>
        {#if settings}
          <p class="now-set">
            {#if !settings.use_timer}
              Now: Time of Use is <b>off</b>, so the slots are not in use.
            {:else if inverterNight}
              Now: the slots covering the night ({inverterNight.slots.map((x) => `${x.start}–${x.end}`).join(', ')}) keep the battery at
              <b>{inverterNight.floor}%</b> or above{inverterNight.gridCharge ? ', with grid charge on' : ''}.
              {#if inverterNight.floor > thePlan.floor}The planner suggests {thePlan.floor}%.{:else if inverterNight.floor < thePlan.floor}That is below the planner's {thePlan.floor}%, leaving less than {inputs.reserve} h for an outage.{:else}That matches the planner.{/if}
            {/if}
          </p>
        {/if}
        <ol>
          <li>In <b>System Mode → Time of Use</b>, set the SoC of the evening and night slots to <b>{thePlan.floor}%</b> and untick <b>Grid charge</b> for them, so the battery runs the home down to {thePlan.floor}% and the grid takes over below that.</li>
          <li>Leave grid charging on for a slot after sunrise if you want it to top up when solar is weak.</li>
          <li>Start higher than this if outages are common at night: each extra hour of reserve adds about {capacity && avgNightLoad ? Math.round((avgNightLoad / 1000 / data.system.efficiency / capacity) * 100) : '–'}%.</li>
          <li>Watch the planner over the next weeks: the green bars should stay under the red line most nights.</li>
        </ol>
        <p class="fine">Estimates from 30 s averages and the battery's whole-percent SoC; check the inverter's own battery settings (shutdown, low battery, restart) match the shutdown level above.</p>
      </div>
    {:else}
      <p class="empty">No complete night recorded in this range yet.</p>
    {/if}
  {/if}
</section>

<style>
  .energy {
    border-radius: 16px;
    padding: 16px 16px 18px;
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
  h3 {
    margin: 22px 0 10px;
    font-size: 0.875rem;
    font-weight: 600;
  }
  .head-right {
    display: flex;
    align-items: center;
    gap: 8px;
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
  .close {
    font: inherit;
    font-size: 1.25rem;
    line-height: 1;
    width: 32px;
    height: 32px;
    color: var(--muted);
    background: none;
    border: 1px solid var(--line);
    border-radius: 8px;
    cursor: pointer;
  }
  .close:hover {
    color: var(--text);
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
  label {
    display: grid;
    gap: 4px;
    font-size: 0.75rem;
    color: var(--muted);
  }
  input {
    font: inherit;
    font-size: 0.8125rem;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--line-strong);
    border-radius: 8px;
    padding: 6px 8px;
    min-width: 0;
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
  }

  .warn {
    margin: 14px 0 0;
    padding: 10px 12px;
    border-radius: 10px;
    font-size: 0.8125rem;
    line-height: 1.45;
    color: #fde68a;
    background: rgb(245 158 11 / 0.1);
    border: 1px solid rgb(245 158 11 / 0.4);
  }
  .empty {
    margin: 14px 0 0;
    font-size: 0.875rem;
    color: var(--muted);
  }
  .empty.bad {
    color: #fca5a5;
  }
  .link {
    font: inherit;
    color: var(--text);
    background: none;
    border: 0;
    text-decoration: underline;
    cursor: pointer;
  }

  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 14px 0 10px;
  }
  .chip {
    font: inherit;
    font-size: 0.8125rem;
    color: var(--muted);
    background: none;
    border: 1px solid var(--line);
    border-radius: 999px;
    padding: 4px 11px;
    cursor: pointer;
  }
  .chip:hover {
    color: var(--text);
  }
  .chip[aria-pressed='true'] {
    color: var(--text);
    border-color: var(--c, var(--line-strong));
    background: var(--panel-2);
  }

  .headline {
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: 4px 12px;
    margin-bottom: 30px;
    font-size: 0.8125rem;
    color: var(--muted);
    transition: opacity 0.2s;
  }
  .headline.busy {
    opacity: 0.6;
  }
  .big {
    font-size: 1.5rem;
    font-weight: 700;
    letter-spacing: -0.02em;
    color: var(--text);
  }
  .big small {
    font-size: 0.8125rem;
    font-weight: 500;
    color: var(--muted);
  }
  .big.over {
    color: #f59e0b;
  }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 14px;
    font-size: 0.75rem;
    color: var(--muted);
    margin-top: 4px;
  }
  .legend i {
    display: inline-block;
    width: 9px;
    height: 9px;
    border-radius: 2px;
    margin-right: 6px;
  }
  .legend i.tick {
    height: 3px;
    background: #fde68a;
    vertical-align: middle;
  }

  .totals {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
    margin-top: 14px;
  }
  @media (min-width: 640px) {
    .totals { grid-template-columns: repeat(4, minmax(0, 1fr)); }
  }
  .total {
    position: relative;
    display: grid;
    gap: 4px;
    text-align: left;
    font: inherit;
    color: var(--text);
    border-radius: 10px;
    padding: 9px 12px 10px;
    background: var(--panel-2);
    border: 1px solid var(--line);
    overflow: hidden;
  }
  button.total {
    cursor: pointer;
  }
  button.total[aria-pressed='true'] {
    border-color: var(--c);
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
  }
  .t-value {
    font-size: 0.75rem;
    color: var(--muted);
  }
  .t-value b {
    font-size: 1.0625rem;
    color: var(--c);
  }
  .t-sub {
    font-size: 0.6875rem;
    color: var(--faint);
  }

  .verdicts {
    display: grid;
    gap: 10px;
  }
  @media (min-width: 900px) {
    .verdicts { grid-template-columns: repeat(3, minmax(0, 1fr)); }
  }
  .verdict {
    --tone: var(--muted);
    border-radius: 12px;
    padding: 12px 14px;
    background: var(--panel-2);
    border: 1px solid var(--line);
    border-top: 3px solid var(--tone);
  }
  .verdict.ok { --tone: var(--batt); }
  .verdict.watch { --tone: #f59e0b; }
  .verdict.tight { --tone: var(--bad); }
  .verdict header {
    flex-wrap: nowrap;
  }
  h4 {
    margin: 0;
    font-size: 0.8125rem;
    font-weight: 600;
  }
  .badge {
    font-size: 0.6875rem;
    font-weight: 600;
    color: var(--tone);
    border: 1px solid var(--tone);
    border-radius: 999px;
    padding: 1px 8px;
  }
  .vh {
    margin: 8px 0 6px;
    font-size: 0.8125rem;
    line-height: 1.4;
  }
  .verdict ul,
  .howto ol {
    margin: 0;
    padding-left: 18px;
    font-size: 0.75rem;
    line-height: 1.5;
    color: var(--muted);
  }

  .lead {
    margin: 0 0 12px;
    font-size: 0.8125rem;
    line-height: 1.5;
    color: var(--muted);
  }
  .lead b {
    color: var(--text);
  }
  .inputs {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px 12px;
    padding: 12px;
    border-radius: 12px;
    background: var(--panel-2);
    border: 1px solid var(--line);
  }
  @media (min-width: 760px) {
    .inputs { grid-template-columns: repeat(4, minmax(0, 1fr)); }
  }
  .inputs small {
    color: var(--faint);
    font-size: 0.6875rem;
  }
  .plan {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
    margin: 12px 0 30px;
  }
  @media (min-width: 900px) {
    .plan { grid-template-columns: repeat(4, minmax(0, 1fr)); }
  }
  .answer {
    display: grid;
    gap: 4px;
    align-content: start;
    padding: 10px 12px;
    border-radius: 10px;
    border: 1px solid var(--line);
  }
  .howto {
    margin-top: 12px;
    padding: 12px 14px;
    border-radius: 12px;
    border: 1px solid var(--line);
  }
  .howto h4 {
    margin-bottom: 6px;
  }
  .now-set {
    margin: 0 0 8px;
    font-size: 0.8125rem;
    line-height: 1.5;
    color: var(--muted);
  }
  .now-set b {
    color: var(--text);
  }
  .fine {
    margin: 8px 0 0;
    font-size: 0.6875rem;
    color: var(--faint);
  }
  button:focus-visible,
  input:focus-visible {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }
</style>
