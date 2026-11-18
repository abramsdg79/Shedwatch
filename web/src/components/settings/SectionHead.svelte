<script lang="ts">
  import type { SettingsSource } from '../../lib/types'

  interface Props {
    title: string
    source: SettingsSource
    busy: boolean
    onReset: () => void
  }
  let { title, source, busy, onReset }: Props = $props()
  const label = $derived(
    source === 'app' ? 'set in the app' : source === 'env' ? 'set by environment variable' : 'from config file',
  )
</script>

<div class="head">
  <h2>{title}</h2>
  <span class="badge {source}">{label}</span>
  {#if source === 'app'}
    <button type="button" class="link" disabled={busy} onclick={onReset}>Reset to config file</button>
  {/if}
</div>

<style>
  .head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px 10px;
    margin-bottom: 12px;
  }
  h2 {
    margin: 0;
    font-size: 0.9375rem;
    font-weight: 600;
  }
  .badge {
    font-size: 0.6875rem;
    padding: 2px 8px;
    border-radius: 999px;
    border: 1px solid var(--line-strong);
    color: var(--muted);
  }
  .badge.app {
    color: var(--grid);
    border-color: color-mix(in srgb, var(--grid) 40%, transparent);
  }
  .badge.env {
    color: var(--pv);
    border-color: color-mix(in srgb, var(--pv) 40%, transparent);
  }
  .link {
    margin-left: auto;
    background: none;
    border: 0;
    padding: 0;
    color: var(--muted);
    font: inherit;
    font-size: 0.75rem;
    text-decoration: underline;
    cursor: pointer;
  }
  .link:hover {
    color: var(--text);
  }
</style>
