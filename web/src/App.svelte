<script lang="ts">
  import LoginScreen from './components/LoginScreen.svelte'
  import Dashboard from './Dashboard.svelte'
  import { canView, loadSession, session } from './lib/session.svelte'

  loadSession()
</script>

{#if session.status === null}
  <div class="wrap">
    {#if session.error}
      <p class="err" role="alert">{session.error}</p>
      <button onclick={() => loadSession()}>Retry</button>
    {:else}
      <p class="muted">Loading…</p>
    {/if}
  </div>
{:else if !canView(session.status)}
  <LoginScreen />
{:else}
  <Dashboard />
{/if}

<style>
  .wrap { max-width: 480px; margin: 0 auto; padding: 48px 16px; }
  .err { color: var(--bad); }
</style>
