<script lang="ts">
  import { untrack } from 'svelte'
  import EventLog from '../components/EventLog.svelte'
  import PowerFlow from '../components/PowerFlow.svelte'
  import RuntimeCard from '../components/RuntimeCard.svelte'
  import Timeline from '../components/Timeline.svelte'
  import TodayTiles from '../components/TodayTiles.svelte'
  import { dayEdges, median, usableNights } from '../lib/analysis'
  import { api } from '../lib/api'
  import { batteryStore } from '../lib/battery.svelte'
  import { coalesce } from '../lib/coalesce'
  import { isLive, rangeBounds, rangeLabel, type Range } from '../lib/range'
  import { settingsStore } from '../lib/settings.svelte'
  import type { Event, Reading } from '../lib/types'

  interface Props {
    reading: Reading | null
    stale: boolean
    now: number
    /** server ms the current outage began, when the grid is down */
    downSince: number | null
  }
  let { reading, stale, now, downSince }: Props = $props()

  // the runtime card (shutdown floor, register 217) reads the settings
  $effect(() => {
    settingsStore.start()
    return () => settingsStore.stop()
  })

  const gridConnected = $derived(reading ? reading.grid_connected : null)
  const outage = $derived(gridConnected === false)

  // The runtime card's "typical night": the median night load over the last
  // 7 days, from its own analysis (not the Energy/Battery range), refreshed
  // every 10 min. It also gives the battery store config and an estimate.
  let typicalW = $state<number | null>(null)
  const refreshNights = coalesce(async () => {
    try {
      const a = await api.energy(dayEdges({ key: '7d' }, Date.now()))
      batteryStore.feed(a)
      typicalW = median(usableNights(a.nights).map((n) => n.avg_load_w))
    } catch (err) {
      console.warn('could not load the 7-day analysis for the runtime card', err)
    }
  })
  $effect(() => {
    untrack(refreshNights)
    const id = setInterval(refreshNights, 10 * 60_000)
    return () => clearInterval(id)
  })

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

<main class="top">
  <PowerFlow {reading} {stale} />
  <div class="side">
    <TodayTiles {reading} {now} />
    <div class="runtime" class:first={outage}>
      <RuntimeCard {reading} {now} {downSince} {typicalW} typicalFrom="the last 7 days" />
    </div>
  </div>
</main>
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

<style>
  .top {
    display: grid;
    gap: 20px;
  }
  /* Narrow: the tiles and the runtime card are items of .top, so during an
     outage the card can move above the power flow. */
  .side {
    display: contents;
  }
  .runtime.first {
    order: -1;
  }
  .lower {
    display: grid;
    gap: 20px;
    margin-top: 20px;
  }
  @media (min-width: 900px) {
    .lower { margin-top: 24px; gap: 24px; }
    .top {
      grid-template-columns: minmax(0, 1.25fr) minmax(0, 1fr);
      gap: 24px;
    }
    .side {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-width: 0;
    }
  }
  @media (min-width: 1100px) {
    .lower {
      grid-template-columns: minmax(0, 1fr) 340px;
    }
  }
</style>
