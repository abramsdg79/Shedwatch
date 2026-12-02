<script lang="ts">
  import { settingsApi } from '../../lib/settingsApi'
  import { accessStatusText } from '../../lib/settingsForm'
  import { loadSession } from '../../lib/session.svelte'

  interface Props {
    locked: boolean
  }
  let { locked }: Props = $props()

  let password = $state('')
  let confirmation = $state('')
  let busy = $state(false)
  let error = $state<string | null>(null)
  let note = $state<string | null>(null)

  async function run(f: () => Promise<void>) {
    busy = true
    error = null
    note = null
    try {
      await f()
      await loadSession()
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    } finally {
      busy = false
    }
  }

  function setPassword(e: SubmitEvent) {
    e.preventDefault()
    if (password !== confirmation) {
      error = "The passwords don't match."
      note = null
      return
    }
    run(async () => {
      await settingsApi.setUserPassword(password)
      password = confirmation = ''
    })
  }

  function remove() {
    if (!confirm('Remove the User password? Anyone who can reach the address will be able to see the dashboard.')) return
    run(() => settingsApi.removeUserPassword().then(() => {}))
  }
</script>

<section class="panel" aria-label="Access">
  <div class="head"><h2>Access</h2></div>
  <p class="status">{accessStatusText(locked)}</p>
  <form onsubmit={setPassword}>
    <div class="grid">
      <label
        >User password <input type="password" bind:value={password} autocomplete="new-password" minlength={8} required /></label
      >
      <label
        >Confirm <input type="password" bind:value={confirmation} autocomplete="new-password" minlength={8} required /></label
      >
    </div>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    {#if note}<p class="ok" role="status">{note}</p>{/if}
    <div class="actions">
      {#if locked}
        <button type="button" disabled={busy} onclick={() => run(() => settingsApi.logoutUsers().then(() => {}))}
          >Log out all User devices</button
        >
        <button type="button" disabled={busy} onclick={remove}>Remove User password</button>
      {/if}
      <button type="submit" class="primary" disabled={busy}>{locked ? 'Change User password' : 'Set User password'}</button>
    </div>
    {#if locked}<p class="hint">Changing it logs out every User device.</p>{/if}
  </form>
</section>

<style>
  .head {
    margin-bottom: 12px;
  }
</style>
