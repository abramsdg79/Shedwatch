<script lang="ts">
  import { batteryKwh, dataQuality, median, usableNights } from '../lib/analysis'
  import { planFor } from '../lib/battery'
  import { batteryStore } from '../lib/battery.svelte'
  import { energyData, rangeText } from '../lib/energyData.svelte'
  import { settingsStore } from '../lib/settings.svelte'
  import { nightSettings } from '../lib/tou'
  import BarChart, { type Bar } from './BarChart.svelte'

  // ---- data and the shared battery assumptions -----------------------------

  const data = $derived(energyData.data)
  const settings = $derived(settingsStore.snapshot?.settings ?? null)
  const inputs = $derived(batteryStore.inputs)
  const quality = $derived(dataQuality(data?.days ?? []))

  const known = $derived(data ? batteryKwh(data) : null)
  const capacity = $derived(batteryStore.resolved.capacityKwh)
  const SOURCE = { input: 'entered here', config: 'from config.toml', estimate: 'estimated from discharge data' }
  const capacitySource = $derived(batteryStore.resolved.capacitySource ? SOURCE[batteryStore.resolved.capacitySource] : null)
  const shutdown = $derived(batteryStore.resolved.floor)
  const FLOOR_SOURCE = { input: 'entered here', inverter: 'read from the inverter', config: 'from config.toml' }
  const shutdownSource = $derived(FLOOR_SOURCE[batteryStore.resolved.floorSource])
  const nights = $derived(usableNights(data?.nights ?? []))
  const thePlan = $derived(planFor(data, batteryStore.resolved, inputs))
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

  function num(e: Event, min: number, max: number): number | null {
    const v = (e.currentTarget as HTMLInputElement).valueAsNumber
    return Number.isFinite(v) ? Math.min(max, Math.max(min, v)) : null
  }
</script>

<section class="planner panel" aria-labelledby="planner-h">
  <header>
    <h2 id="planner-h">Night battery planner <span>{rangeText(energyData.range)}</span></h2>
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
        <input type="number" min="0.5" max="500" step="0.1" placeholder={known ? known.kwh.toFixed(1) : 'e.g. 10.6'} value={inputs.capacity ?? ''} oninput={(e) => batteryStore.set({ capacity: num(e, 0.5, 500) })} />
        <small>{capacitySource ?? 'not known yet: enter it'}</small>
      </label>
      <label>
        Shutdown level (%)
        <input type="number" min="0" max="90" step="1" value={inputs.shutdown ?? shutdown} oninput={(e) => batteryStore.set({ shutdown: num(e, 0, 90) })} />
        <small>{shutdownSource}</small>
      </label>
      <label>
        Outage reserve (hours)
        <input type="number" min="0" max="24" step="0.5" value={inputs.reserve} oninput={(e) => batteryStore.set({ reserve: num(e, 0, 24) ?? 0 })} />
        <small>kept back for a grid outage at night</small>
      </label>
      <label>
        Charge at evening (%)
        <input type="number" min="1" max="100" step="1" value={inputs.start} oninput={(e) => batteryStore.set({ start: num(e, 1, 100) ?? 100 })} />
        <small>usually 100 if it charges by day</small>
      </label>
    </div>

    {#if !capacity}
      <p class="empty">Enter the battery's usable size to turn the kWh above into a percentage and a discharge level.</p>
    {:else if thePlan && thePlan.nights.length}
      <div class="plan">
        <div class="answer">
          <span class="t-label">Suggested lowest level (shutdown + outage reserve)</span>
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
  .planner {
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

  .t-label {
    font-size: 0.75rem;
    color: var(--muted);
  }
  .t-sub {
    font-size: 0.6875rem;
    color: var(--faint);
  }

  h4 {
    margin: 0;
    font-size: 0.8125rem;
    font-weight: 600;
  }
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
