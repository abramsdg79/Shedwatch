<script lang="ts">
  import { settingsApi } from '../../lib/settingsApi'
  import type { SettingsSource } from '../../lib/types'
  import SectionHead from './SectionHead.svelte'

  interface Props {
    configured: boolean
    source: SettingsSource
    onSave: (v: { webhook_url: string | null }) => Promise<void>
    onReset: () => Promise<void>
  }
  let { configured, source, onSave, onReset }: Props = $props()

  let url = $state('')
  let busy = $state(false)
  let error = $state<string | null>(null)
  let note = $state<string | null>(null)
  const env = $derived(source === 'env')

  async function run(f: () => Promise<void>) {
    busy = true
    error = null
    note = null
    try {
      await f()
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    } finally {
      busy = false
    }
  }
</script>

<section class="panel" aria-label="Discord">
  <SectionHead title="Discord alerts" {source} {busy} onReset={() => run(onReset)} />
  <p class="status">
    {#if configured}Webhook <b>configured</b>. It is never shown here; enter a new one to replace it.{:else}No webhook set, so no alerts are sent.{/if}
  </p>
  {#if env}
    <p class="hint">The webhook comes from the SHEDWATCH_DISCORD_WEBHOOK environment variable, so it can't be changed here.</p>
  {/if}
  <form
    onsubmit={(e) => {
      e.preventDefault()
      run(() => onSave({ webhook_url: url.trim() }))
    }}
  >
    <div class="grid">
      <label class="wide"
        >New webhook URL <input
          type="url"
          bind:value={url}
          disabled={env}
          autocomplete="off"
          placeholder="https://discord.com/api/webhooks/…"
        /></label
      >
    </div>
    <p class="hint">In Discord: Server Settings → Integrations → Webhooks → New Webhook → Copy Webhook URL.</p>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    {#if note}<p class="ok" role="status">{note}</p>{/if}
    <div class="actions">
      <button
        type="button"
        disabled={busy || (!configured && !url.trim())}
        onclick={() =>
          run(async () => {
            await settingsApi.testDiscord(url.trim() || null)
            note = 'Test message sent. Check your Discord channel.'
          })}>Send test</button
      >
      {#if configured && !env}
        <button type="button" disabled={busy} onclick={() => run(() => onSave({ webhook_url: null }))}>Turn off alerts</button>
      {/if}
      <button type="submit" class="primary" disabled={busy || env || !url.trim()}>Save webhook</button>
    </div>
  </form>
</section>
