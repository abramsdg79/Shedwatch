<script lang="ts">
  import EnergyPanel from '../components/EnergyPanel.svelte'
  import { go, route } from '../lib/route.svelte'
  import { settingsStore } from '../lib/settings.svelte'

  // the night planner (in the Energy panel until it moves to Battery) reads the settings
  $effect(() => {
    settingsStore.start()
    return () => settingsStore.stop()
  })
</script>

<main>
  <EnergyPanel bind:view={() => route.metric, (metric) => go({ metric })} settings={settingsStore.snapshot?.settings ?? null} />
</main>
