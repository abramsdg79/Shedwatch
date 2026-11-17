<script lang="ts">
  import NightPlanner from '../components/NightPlanner.svelte'
  import RangePicker from '../components/RangePicker.svelte'
  import { energyData } from '../lib/energyData.svelte'
  import { settingsStore } from '../lib/settings.svelte'

  $effect(() => energyData.use())
  // the planner's shutdown floor and "now set" note read the inverter's settings
  $effect(() => {
    settingsStore.start()
    return () => settingsStore.stop()
  })
</script>

<main>
  <RangePicker />
  <NightPlanner />
</main>

<style>
  main {
    display: grid;
    gap: 12px;
    min-width: 0;
  }
</style>
