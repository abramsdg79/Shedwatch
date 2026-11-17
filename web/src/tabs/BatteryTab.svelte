<script lang="ts">
  import NightPlanner from '../components/NightPlanner.svelte'
  import RangePicker from '../components/RangePicker.svelte'
  import RuntimeCard from '../components/RuntimeCard.svelte'
  import RuntimeTable from '../components/RuntimeTable.svelte'
  import { median, usableNights } from '../lib/analysis'
  import { energyData, rangeText } from '../lib/energyData.svelte'
  import { settingsStore } from '../lib/settings.svelte'
  import type { Reading } from '../lib/types'

  interface Props {
    reading: Reading | null
    now: number
    downSince: number | null
  }
  let { reading, now, downSince }: Props = $props()

  // the typical night here follows the chosen range, like the planner
  const typicalW = $derived(median(usableNights(energyData.data?.nights ?? []).map((n) => n.avg_load_w)))
  const typicalFrom = $derived(energyData.range.key === 'custom' ? rangeText(energyData.range) : `the ${rangeText(energyData.range).toLowerCase()}`)

  $effect(() => energyData.use())
  // the planner's shutdown floor and "now set" note read the inverter's settings
  $effect(() => {
    settingsStore.start()
    return () => settingsStore.stop()
  })
</script>

<main>
  <div class="runtime">
    <RuntimeCard {reading} {now} {downSince} {typicalW} {typicalFrom} />
    <RuntimeTable {reading} {now} />
  </div>
  <RangePicker />
  <NightPlanner />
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
