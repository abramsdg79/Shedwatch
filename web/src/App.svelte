<script lang="ts">
  import { untrack } from 'svelte'
  import PowerFlow from './components/PowerFlow.svelte'
  import StatusBar from './components/StatusBar.svelte'
  import TodayTiles from './components/TodayTiles.svelte'
  import { api } from './lib/api'
  import { isStale } from './lib/flow'
  import { live } from './lib/live.svelte'
  import { downSince, updatedText } from './lib/outage'
  import type { Event } from './lib/types'

  let now = $state(Date.now())
  $effect(() => {
    const id = setInterval(() => (now = Date.now()), 1000)
    return () => clearInterval(id)
  })

  const reading = $derived(live.tick?.reading ?? null)
  const gridConnected = $derived(reading ? reading.grid_connected : null)
  const stale = $derived(isStale(live.lastTickAt, now, reading !== null && (live.tick?.comms.ok ?? false)))

  // The last 24 h of events (for the outage start), fetched on load and
  // whenever the grid state changes. Until a grid_lost event exists, the
  // first tick seen with the grid down marks the start.
  let events = $state<Event[]>([])
  let firstSeenDown = $state<number | null>(null)
  let lastSeenUp = $state<number | null>(null)
  $effect(() => {
    if (reading?.grid_connected) lastSeenUp = reading.ts_ms
  })
  $effect(() => {
    if (gridConnected === null) return
    firstSeenDown = gridConnected ? null : untrack(() => live.tick?.reading?.ts_ms ?? null)
    const to = Date.now()
    api.events(to - 86_400_000, to + 60_000).then(
      (e) => (events = e),
      (err) => console.warn('could not load events for the outage timer', err),
    )
  })
  const since = $derived(gridConnected === false ? downSince(events, firstSeenDown, lastSeenUp) : null)
</script>

<div class="wrap">
  <StatusBar
    name="Sunsynk 5K"
    {gridConnected}
    downSince={since}
    updated={updatedText(live.tick, live.lastTickAt, now)}
    {stale}
    {now}
  />
  <main class="top">
    <PowerFlow {reading} {stale} />
    <TodayTiles {reading} {now} />
  </main>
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
  @media (min-width: 900px) {
    .wrap { padding: 28px 28px 64px; }
    .top {
      grid-template-columns: minmax(0, 1.25fr) minmax(0, 1fr);
      gap: 24px;
    }
  }
</style>
