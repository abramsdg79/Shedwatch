<script lang="ts">
  import NightPlanner from '../components/NightPlanner.svelte'
  import OutageReport from '../components/OutageReport.svelte'
  import RangePicker from '../components/RangePicker.svelte'
  import RuntimeCard from '../components/RuntimeCard.svelte'
  import RuntimeTable from '../components/RuntimeTable.svelte'
  import { energyData } from '../lib/energyData.svelte'
  import { nightsStore } from '../lib/nights.svelte'
  import { settingsStore } from '../lib/settings.svelte'
  import type { Reading } from '../lib/types'

  interface Props {
    reading: Reading | null
    now: number
    downSince: number | null
  }
  let { reading, now, downSince }: Props = $props()

  // the runtime card's 7-day typical night, the same as on Live
  $effect(() => {
    nightsStore.start()
    return () => nightsStore.stop()
  })

  $effect(() => energyData.use())
  // the planner's shutdown floor and "now set" note read the inverter's settings
  $effect(() => {
    settingsStore.start()
    return () => settingsStore.stop()
  })
</script>

<main>
  <div class="runtime">
    <RuntimeCard {reading} {now} {downSince} plannerBelow />
    <RuntimeTable {reading} {now} />
  </div>
  <RangePicker />
  <NightPlanner />
  <OutageReport />
</main>

<style>
  main {
    display: grid;
    gap: 12px;
    min-width: 0;
  }
  .runtime {
    display: grid;
    gap: 12px;
    align-items: start;
  }
  @media (min-width: 900px) {
    .runtime {
      grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    }
  }
</style>
