<script lang="ts">
  import EnergyPanel from '../components/EnergyPanel.svelte'
  import RangePicker from '../components/RangePicker.svelte'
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
</main>

<style>
  main {
    display: grid;
    gap: 12px;
    min-width: 0;
  }
</style>
