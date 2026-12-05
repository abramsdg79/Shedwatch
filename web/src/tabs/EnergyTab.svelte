<script lang="ts">
  import CostCard from '../components/CostCard.svelte'
  import EnergyPanel from '../components/EnergyPanel.svelte'
  import LoadHeatmap from '../components/LoadHeatmap.svelte'
  import RangePicker from '../components/RangePicker.svelte'
  import SolarPanel from '../components/SolarPanel.svelte'
  import MeterPanel from '../components/meter/MeterPanel.svelte'
  import { energyData } from '../lib/energyData.svelte'
  import { go, route } from '../lib/route.svelte'
  import { settingsStore } from '../lib/settings.svelte'

  $effect(() => energyData.use())
  // the battery verdict's shutdown floor comes from the inverter (register 217)
  $effect(() => {
    settingsStore.start()
    return () => settingsStore.stop()
  })
</script>

<main>
  <RangePicker />
  <EnergyPanel bind:view={() => route.metric, (metric) => go({ metric })} />
  {#if energyData.days.length}
    <CostCard />
    <MeterPanel />
    <SolarPanel days={energyData.days} />
    <LoadHeatmap days={energyData.days} />
  {/if}
</main>

<style>
  main {
    display: grid;
    gap: 12px;
    min-width: 0;
  }
</style>
