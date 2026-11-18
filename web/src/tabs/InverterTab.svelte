<script lang="ts">
  import HealthPanel from '../components/HealthPanel.svelte'
  import SettingsHistory from '../components/SettingsHistory.svelte'
  import SystemCard from '../components/SystemCard.svelte'
  import SystemMode from '../components/SystemMode.svelte'
  import { infoStore } from '../lib/info.svelte'
  import { settingsStore } from '../lib/settings.svelte'

  interface Props {
    now: number
  }
  let { now }: Props = $props()

  // polled every 60 s while this tab is shown
  $effect(() => {
    settingsStore.start()
    return () => settingsStore.stop()
  })
</script>

<main>
  <SystemCard system={infoStore.info?.system ?? null} {now} />
  <HealthPanel snapshot={settingsStore.snapshot} />
  <SystemMode snapshot={settingsStore.snapshot} loading={settingsStore.loading} {now} />
  <SettingsHistory />
</main>

<style>
  main {
    display: grid;
    gap: 12px;
    min-width: 0;
  }
</style>
