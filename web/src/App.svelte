<script lang="ts">
  import { untrack } from 'svelte'
  import EnergyPanel from './components/EnergyPanel.svelte'
  import EventLog from './components/EventLog.svelte'
  import PowerFlow from './components/PowerFlow.svelte'
  import StatusBar from './components/StatusBar.svelte'
  import SystemMode from './components/SystemMode.svelte'
  import Timeline from './components/Timeline.svelte'
  import TodayTiles from './components/TodayTiles.svelte'
  import { api } from './lib/api'
  import { coalesce } from './lib/coalesce'
  import { isStale } from './lib/flow'
  import { live } from './lib/live.svelte'
  import { downSince, updatedText } from './lib/outage'
  import { isLive, rangeBounds, rangeLabel, type Range } from './lib/range'
  import type { Metric, View } from './lib/analysis'
  import type { Event, SettingsSnapshot } from './lib/types'

  // The Energy panel: open on the metric of the tile clicked; the same tile closes it.
  let energyView = $state<View | null>(null)
  function selectTile(m: Metric) {
    energyView = energyView === m ? null : m
  }

  // The inverter's settings, read by the backend once a minute.
  let settings = $state.raw<SettingsSnapshot | null>(null)
  let settingsLoading = $state(true)
  async function loadSettings() {
    try {
      settings = (await api.settings()) ?? settings
    } catch (err) {
      console.warn('could not load inverter settings', err)
    } finally {
      settingsLoading = false
    }
  }
  $effect(() => {
    loadSettings()
    const id = setInterval(loadSettings, 60_000)
    return () => clearInterval(id)
  })

  let now = $state(Date.now())
  $effect(() => {
    const id = setInterval(() => (now = Date.now()), 1000)
    return () => clearInterval(id)
  })

  const reading = $derived(live.reading)
  const gridConnected = $derived(reading ? reading.grid_connected : null)
  const stale = $derived(isStale(live.readingAt, now))

  // The last 24 h of events (for the outage start), fetched on load and
  // whenever the grid state changes. Until a grid_lost event exists, the
  // first tick seen with the grid down marks the start. This is its own
  // fetch, not the timeline's: the timeline range may be Today (from
  // midnight, missing an outage that began last night) or a custom range
  // in the past.
  let events = $state<Event[]>([])
  const refreshOutageEvents = coalesce(async () => {
    const to = Date.now()
    try {
      events = await api.events(to - 86_400_000, to + 60_000)
    } catch (err) {
      console.warn('could not load events for the outage timer', err)
    }
  })
  let firstSeenDown = $state<number | null>(null)
  let lastSeenUp = $state<number | null>(null)
  $effect(() => {
    if (reading?.grid_connected) lastSeenUp = reading.ts_ms
  })
  $effect(() => {
    if (gridConnected === null) return
    firstSeenDown = gridConnected ? null : untrack(() => live.reading?.ts_ms ?? null)
    untrack(refreshOutageEvents)
  })
  const since = $derived(gridConnected === false ? downSince(events, firstSeenDown, lastSeenUp) : null)

  // Events for the range shown in the timeline (outage bands + event log).
  // Results are tagged with their range, so after a range change the old
  // range's bands and events are not shown under the new label.
  let range = $state.raw<Range>({ key: 'today' })
  let fetched = $state.raw<{ range: Range; events: Event[]; failed: boolean } | null>(null)
  const current = $derived(fetched?.range === range ? fetched : null)
  const rangeEvents = $derived(current?.events ?? [])
  const refreshRangeEvents = coalesce(async () => {
    const r = range
    const b = rangeBounds(r, Date.now())
    try {
      // a little past now, so events logged as we fetch are not cut off
      const e = await api.events(b.fromMs, isLive(r.key) ? b.toMs + 60_000 : b.toMs)
      if (r === range) fetched = { range: r, events: e, failed: false }
    } catch (err) {
      console.warn('could not load events', err)
      if (r === range) fetched = { range: r, events: fetched?.range === r ? fetched.events : [], failed: true }
    }
  })
  $effect(() => {
    void range
    untrack(refreshRangeEvents)
  })
  $effect(() => {
    const id = setInterval(refreshRangeEvents, 30_000)
    return () => clearInterval(id)
  })
  // A grid change is logged after the debounce (5 s by default), so look again shortly after too.
  $effect(() => {
    if (gridConnected === null) return
    untrack(refreshRangeEvents)
    const id = setTimeout(refreshRangeEvents, 7_000)
    return () => clearTimeout(id)
  })
</script>

<div class="wrap">
  <StatusBar
    name="Sunsynk 5K"
    {gridConnected}
    downSince={since}
    updated={updatedText(live.tick, live.lastTickAt, live.readingAt, now)}
    {stale}
    {now}
  />
  <main class="top">
    <PowerFlow {reading} {stale} />
    <TodayTiles {reading} {now} selected={energyView} onselect={selectTile} />
  </main>
  {#if energyView !== null}
    <div class="energy-wrap">
      <EnergyPanel bind:view={() => energyView ?? "balance", (v) => (energyView = v)} onclose={() => (energyView = null)} settings={settings?.settings ?? null} />
    </div>
  {/if}
  <div class="lower">
    <Timeline bind:range events={rangeEvents} {reading} />
    <EventLog
      events={rangeEvents}
      label={rangeLabel(range, now)}
      loading={current === null}
      failed={current?.failed ?? false}
      {now}
    />
  </div>
  <div class="mode-wrap">
    <SystemMode snapshot={settings} loading={settingsLoading} {now} />
  </div>
</div>

<style>
  .wrap {
    max-width: 1180px;
    margin: 0 auto;
    padding: 20px 16px 48px;
  }
  .top {
    display: grid;
    gap: 20px;
  }
  .lower {
    display: grid;
    gap: 20px;
    margin-top: 20px;
  }
  .energy-wrap,
  .mode-wrap {
    margin-top: 20px;
  }
  @media (min-width: 900px) {
    .wrap { padding: 28px 28px 64px; }
    .lower { margin-top: 24px; gap: 24px; }
    .energy-wrap, .mode-wrap { margin-top: 24px; }
    .top {
      grid-template-columns: minmax(0, 1.25fr) minmax(0, 1fr);
      gap: 24px;
    }
  }
  @media (min-width: 1100px) {
    .lower {
      grid-template-columns: minmax(0, 1fr) 340px;
    }
  }
</style>
