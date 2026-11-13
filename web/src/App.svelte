<script lang="ts">
  import { live } from './lib/live.svelte'
</script>

<main>
  <h1>Sunsynk Monitor</h1>
  <p>SOC: {live.tick?.reading?.battery_soc ?? '--'}%</p>
  <p>{live.connected ? 'connected' : 'disconnected'}</p>
</main>
