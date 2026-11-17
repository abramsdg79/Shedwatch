<script lang="ts">
  import {
    METRICS,
    batteryVerdict,
    dataQuality,
    dayEdges,
    inverterVerdict,
    solarVerdict,
    summarise,
    usableNights,
    type Verdict,
    type View,
  } from '../lib/analysis'
  import { planFor } from '../lib/battery'
  import { batteryStore } from '../lib/battery.svelte'
  import { energyData, rangeText } from '../lib/energyData.svelte'
  import BarChart, { type Bar } from './BarChart.svelte'

  interface Props {
    view: View
    /** shows a close button when given */
    onclose?: () => void
  }
  let { view = $bindable(), onclose }: Props = $props()

  const data = $derived(energyData.data)
  const loading = $derived(energyData.loading)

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

  // the battery verdict uses the night planner's plan (Battery tab), under the shared assumptions
  const nights = $derived(usableNights(data?.nights ?? []))
  const capacity = $derived(batteryStore.resolved.capacityKwh)
  const thePlan = $derived(planFor(data, batteryStore.resolved, batteryStore.inputs))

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
</script>

<section class="energy panel" aria-labelledby="energy-h">
  <header>
    <h2 id="energy-h">Energy <span>{rangeText(energyData.range)}</span></h2>
    {#if onclose}<button type="button" class="close" aria-label="Close energy panel" onclick={onclose}>×</button>{/if}
  </header>

  {#if data && !quality.enough}
    <p class="warn" role="note">
      <strong>Not enough data to be accurate yet.</strong>
      {quality.full} full day{quality.full === 1 ? '' : 's'} recorded{quality.withData > quality.full ? ` (plus ${quality.withData - quality.full} part day${quality.withData - quality.full === 1 ? '' : 's'})` : ''}
      and {nights.length} complete night{nights.length === 1 ? '' : 's'}. The figures and suggestions below will settle as more data comes in; give it at least {7} full days, ideally a few weeks with some grid outages.
    </p>
  {/if}

  {#if energyData.failed && !data}
    <p class="empty bad">Could not load the energy analysis. <button type="button" class="link" onclick={energyData.refresh}>Retry</button></p>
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
      ariaLabel="Daily {view === 'balance' ? 'home energy by source' : meta?.label} for {rangeText(energyData.range)}"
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
  .verdict ul {
    margin: 0;
    padding-left: 18px;
    font-size: 0.75rem;
    line-height: 1.5;
    color: var(--muted);
  }

  button:focus-visible {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }
</style>
