<script lang="ts">
  import { untrack } from 'svelte'
  import Footer from './components/Footer.svelte'
  import StatusBar from './components/StatusBar.svelte'
  import TabBar from './components/TabBar.svelte'
  import { api } from './lib/api'
  import { coalesce } from './lib/coalesce'
  import { infoStore } from './lib/info.svelte'
  import { isStale } from './lib/flow'
  import { live, startLive } from './lib/live.svelte'
  import { commsState, downSince } from './lib/outage'
  import { route } from './lib/route.svelte'
  import type { Event } from './lib/types'
  import BatteryTab from './tabs/BatteryTab.svelte'
  import EnergyTab from './tabs/EnergyTab.svelte'
  import InverterTab from './tabs/InverterTab.svelte'
  import LiveTab from './tabs/LiveTab.svelte'
  import SettingsTab from './tabs/SettingsTab.svelte'

  infoStore.load()
  startLive()
  const appName = $derived(infoStore.info?.name ?? 'Shedwatch')
  $effect(() => {
    document.title = appName === 'Shedwatch' ? 'Shedwatch' : `${appName} · Shedwatch`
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
  // in the past. It lives here because the status bar is on every tab.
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
</script>

<div class="wrap">
  <StatusBar
    name={appName}
    {gridConnected}
    downSince={since}
    comms={commsState(live.tick, live.lastTickAt, live.readingAt, now)}
    {stale}
    {now}
  >
    {#snippet nav()}<TabBar active={route.tab} />{/snippet}
  </StatusBar>
  {#if route.tab === 'live'}
    <LiveTab {reading} {stale} {now} downSince={since} />
  {:else if route.tab === 'energy'}
    <EnergyTab />
  {:else if route.tab === 'battery'}
    <BatteryTab {reading} {now} downSince={since} />
  {:else if route.tab === 'inverter'}
    <InverterTab {now} />
  {:else}
    <SettingsTab />
  {/if}
  <Footer />
</div>

<style>
  .wrap {
    max-width: 1180px;
    margin: 0 auto;
    padding: 20px 16px 48px;
  }
  @media (min-width: 900px) {
    .wrap { padding: 28px 28px 64px; }
  }
</style>
