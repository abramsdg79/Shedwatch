<script lang="ts">
  import EnergyPanel from '../components/EnergyPanel.svelte'
  import RangePicker from '../components/RangePicker.svelte'
  import { energyData } from '../lib/energyData.svelte'
  import { go, route } from '../lib/route.svelte'

  $effect(() => energyData.use())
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
