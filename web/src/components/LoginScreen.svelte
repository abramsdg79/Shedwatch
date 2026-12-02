<script lang="ts">
  import { canView, loadSession, session } from '../lib/session.svelte'
  import { settingsApi } from '../lib/settingsApi'

  let password = $state('')
  let busy = $state(false)
  let formError = $state<string | null>(null)

  async function submit(e: SubmitEvent) {
    e.preventDefault()
    busy = true
    formError = null
    try {
      await settingsApi.login(password)
      password = ''
      await loadSession()
      // Logged in, but the status that would open the dashboard didn't load.
      if (!canView(session.status)) {
        formError = session.error
          ? `Logged in, but couldn't load the dashboard (${session.error}); try again.`
          : "Logged in, but couldn't load the dashboard; try again."
      }
    } catch (err) {
      formError = err instanceof Error ? err.message : String(err)
    } finally {
      busy = false
    }
  }
</script>

<div class="wrap">
  <section class="panel box gate" aria-labelledby="login-h">
    <h1 id="login-h">Shedwatch</h1>
    <form onsubmit={submit}>
      <label>Password <input type="password" bind:value={password} autocomplete="current-password" required /></label>
      {#if formError}<p class="error" role="alert">{formError}</p>{/if}
      <div class="actions">
        <button type="submit" class="primary" disabled={busy}>Log in</button>
      </div>
    </form>
  </section>
</div>

<style>
  .wrap { max-width: 1180px; margin: 0 auto; padding: 48px 16px; }
  .gate { max-width: 420px; margin: 0 auto; border-radius: 16px; padding: 14px 16px; }
  h1 { margin: 0 0 12px; font-size: 1.25rem; font-weight: 600; }
  form { display: grid; gap: 10px; }
  label { display: grid; gap: 4px; }
  .error { color: var(--bad); margin: 0; font-size: 0.875rem; }
</style>
