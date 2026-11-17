<script lang="ts">
  import SystemMode from '../components/SystemMode.svelte'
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
  <SystemMode snapshot={settingsStore.snapshot} loading={settingsStore.loading} {now} />
</main>
