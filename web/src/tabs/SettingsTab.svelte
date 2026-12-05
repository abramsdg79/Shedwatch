<script lang="ts">
  import AccessSettings from '../components/settings/AccessSettings.svelte'
  import AlertsSettings from '../components/settings/AlertsSettings.svelte'
  import DevicesSettings from '../components/settings/DevicesSettings.svelte'
  import DiscordSettings from '../components/settings/DiscordSettings.svelte'
  import MeterSettings from '../components/settings/MeterSettings.svelte'
  import SystemSettings from '../components/settings/SystemSettings.svelte'
  import TariffSettings from '../components/settings/TariffSettings.svelte'
  import { api } from '../lib/api'
  import { loadSession, session } from '../lib/session.svelte'
  import { settingsApi, waitForRestart, type AuthStatus } from '../lib/settingsApi'
  import type { ConfigResponse, SettingsSection } from '../lib/types'

  let auth = $state<AuthStatus | null>(null)
  let cfg = $state<ConfigResponse | null>(null)
  let loadError = $state<string | null>(null)
  let password = $state('')
  let confirm = $state('')
  let code = $state('')
  let formError = $state<string | null>(null)
  let busy = $state(false)
  let restarting = $state<string | null>(null)

  async function refresh() {
    loadError = null
    try {
      auth = await settingsApi.status()
      cfg = auth.role === 'admin' ? await settingsApi.config() : null
    } catch (e) {
      loadError = e instanceof Error ? e.message : String(e)
    }
  }
  refresh()

  async function enter(e: SubmitEvent) {
    e.preventDefault()
    formError = null
    if (auth?.setup_needed && password !== confirm) {
      formError = "The passwords don't match."
      return
    }
    busy = true
    try {
      await (auth?.setup_needed ? settingsApi.setup(password, code.trim()) : settingsApi.login(password))
      password = confirm = code = ''
      await Promise.all([refresh(), loadSession()])
    } catch (err) {
      formError = err instanceof Error ? err.message : String(err)
    } finally {
      busy = false
    }
  }

  async function logout() {
    await settingsApi.logout().catch(() => {})
    await Promise.all([refresh(), loadSession()])
  }

  /** Saves (or resets) a section, then waits for the monitor to restart and reloads. */
  async function apply(action: () => Promise<{ restarting: boolean }>) {
    const before = (await api.info()).started_ms
    const r = await action()
    if (!r.restarting) return
    restarting = 'Saved. Restarting the monitor to apply it…'
    if (await waitForRestart(before)) {
      location.reload()
    } else {
      restarting = 'Saved, but the monitor has not come back yet. If it runs under systemd it restarts by itself; otherwise start it again.'
    }
  }
  const save = (section: SettingsSection) => (value: unknown) => apply(() => settingsApi.save(section, value))
  const reset = (section: SettingsSection) => () => apply(() => settingsApi.reset(section))
</script>

<main class="settings">
  {#if restarting}
    <div class="panel restarting" role="status">{restarting}</div>
  {/if}

  {#if loadError}
    <p class="panel box">Could not load the settings: {loadError}</p>
  {:else if !auth}
    <p class="panel box">Loading…</p>
  {:else if auth.role !== 'admin'}
    <section class="panel box gate" aria-labelledby="gate-h">
      <h2 id="gate-h">{auth.setup_needed ? 'Create a settings password' : 'Settings'}</h2>
      <p class="hint">
        {#if auth.setup_needed}
          Changing settings needs a password, so others who can open this dashboard can't change them. Choose one with
          at least 8 characters. To prove you have access to the monitor itself, also enter the setup code from its
          log: run <code>sudo journalctl -u shedwatch | grep 'setup code'</code> on the monitor. Forgot the password later?
          Run <code>sudo -u shedwatch shedwatch reset-password</code> there.
        {:else if auth.role === 'user'}
          You're logged in to view. Log in as admin to change settings.
        {:else}
          Enter the settings password.
        {/if}
      </p>
      <form onsubmit={enter}>
        <label
          >Password <input
            type="password"
            bind:value={password}
            autocomplete={auth.setup_needed ? 'new-password' : 'current-password'}
            minlength={auth.setup_needed ? 8 : undefined}
            required
          /></label
        >
        {#if auth.setup_needed}
          <label>Confirm <input type="password" bind:value={confirm} autocomplete="new-password" required /></label>
          <label
            >Setup code <input bind:value={code} autocomplete="off" placeholder="XXXX-XXXX" required spellcheck="false" /></label
          >
        {/if}
        {#if formError}<p class="error" role="alert">{formError}</p>{/if}
        <div class="actions">
          {#if auth.role === 'user'}<button type="button" onclick={logout}>Log out</button>{/if}
          <button type="submit" class="primary" disabled={busy}>{auth.setup_needed ? 'Create password' : 'Log in'}</button>
        </div>
      </form>
    </section>
  {:else if cfg}
    <div class="top">
      <p class="hint">Saving a section restarts the monitor (about 10 s) to apply it. Settings saved here replace that section of the config file.</p>
      <button type="button" onclick={logout}>Log out</button>
    </div>
    <AccessSettings locked={session.status?.locked ?? auth.locked} />
    <SystemSettings value={cfg.system} source={cfg.sources.system} onSave={save('system')} onReset={reset('system')} />
    <DiscordSettings
      configured={cfg.discord.configured}
      source={cfg.discord.source}
      onSave={save('discord')}
      onReset={reset('discord')}
    />
    <AlertsSettings value={cfg.alerts} source={cfg.sources.alerts} onSave={save('alerts')} onReset={reset('alerts')} />
    <TariffSettings value={cfg.tariff} source={cfg.sources.tariff} onSave={save('tariff')} onReset={reset('tariff')} />
    <MeterSettings />
    <DevicesSettings />
    <section class="panel box" aria-labelledby="file-h">
      <h2 id="file-h">Connection <span class="sub">config file only</span></h2>
      <p class="hint">These are needed to start, so they are only set in the config file.</p>
      <dl>
        <dt>Serial port</dt><dd class="mono">{cfg.file_only.serial_port} · {cfg.file_only.baud} baud · id {cfg.file_only.slave_id}</dd>
        <dt>Polling</dt><dd class="mono">every {cfg.file_only.poll_interval_ms} ms · stored every {cfg.file_only.store_every_s} s</dd>
        <dt>Web</dt><dd class="mono">{cfg.file_only.http_bind}</dd>
        <dt>Database</dt><dd class="mono">{cfg.file_only.storage_path}</dd>
      </dl>
    </section>
  {/if}
</main>

<style>
  .settings {
    display: grid;
    gap: 12px;
    min-width: 0;
    max-width: 880px;
  }
  .settings :global(.panel) {
    border-radius: 16px;
    padding: 14px 16px;
    min-width: 0;
  }
  .box h2,
  .settings :global(h2) {
    margin: 0 0 8px;
    font-size: 0.9375rem;
    font-weight: 600;
  }
  .settings :global(h3) {
    margin: 16px 0 8px;
    font-size: 0.8125rem;
    font-weight: 600;
    color: var(--muted);
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }
  .settings :global(.hint),
  .settings :global(.status) {
    margin: 0 0 10px;
    font-size: 0.8125rem;
    color: var(--muted);
  }
  .settings :global(.status) {
    color: var(--text);
  }
  .settings :global(.sub) {
    font-size: 0.75rem;
    color: var(--faint);
    font-weight: 400;
  }
  .settings :global(.grid) {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(170px, 1fr));
    gap: 10px 12px;
  }
  .settings :global(.wide) {
    grid-column: 1 / -1;
  }
  .settings :global(label) {
    display: grid;
    gap: 4px;
    font-size: 0.75rem;
    color: var(--muted);
  }
  .settings :global(input) {
    font: inherit;
    font-size: 0.8125rem;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--line-strong);
    border-radius: 8px;
    padding: 7px 9px;
    min-width: 0;
    color-scheme: dark;
  }
  .settings :global(input:disabled) {
    opacity: 0.5;
  }
  .settings :global(input:focus-visible),
  .settings :global(button:focus-visible) {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }
  .settings :global(fieldset.part) {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
    gap: 10px 12px;
    margin: 0 0 10px;
    padding: 12px;
    border: 0;
    border-radius: 12px;
    background: var(--panel-2);
  }
  .settings :global(.checks) {
    display: grid;
    gap: 10px;
    margin-top: 14px;
  }
  .settings :global(label.check) {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    font-size: 0.8125rem;
    color: var(--text);
  }
  .settings :global(input[type='checkbox']) {
    width: 16px;
    height: 16px;
    accent-color: var(--grid);
  }
  .settings :global(input.inline) {
    width: 6.5em;
    padding: 4px 6px;
  }
  /* room for a 12-hour clock's AM/PM */
  .settings :global(input.inline[type='time']) {
    width: 9.5em;
  }
  .settings :global(.blocks) {
    grid-column: 1 / -1;
    display: grid;
    gap: 6px;
  }
  .settings :global(.block) {
    display: grid;
    grid-template-columns: 1fr 1fr auto;
    gap: 8px;
    max-width: 420px;
  }
  .settings :global(button) {
    font: inherit;
    font-size: 0.8125rem;
    color: var(--text);
    background: var(--panel-2);
    border: 1px solid var(--line-strong);
    border-radius: 8px;
    padding: 7px 12px;
    cursor: pointer;
  }
  .settings :global(button:disabled) {
    opacity: 0.5;
    cursor: default;
  }
  .settings :global(button.primary) {
    background: var(--grid);
    border-color: var(--grid);
    color: #06121f;
    font-weight: 600;
  }
  .settings :global(button.add) {
    background: none;
    border-style: dashed;
    color: var(--muted);
  }
  .settings :global(button.remove) {
    justify-self: start;
    align-self: end;
    background: none;
    color: var(--muted);
  }
  .settings :global(.actions) {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 14px;
  }
  .settings :global(.error) {
    margin: 10px 0 0;
    font-size: 0.8125rem;
    color: var(--bad);
  }
  .settings :global(.ok) {
    margin: 10px 0 0;
    font-size: 0.8125rem;
    color: var(--batt);
  }
  .top {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .top .hint {
    flex: 1;
    margin: 0;
  }
  .gate {
    max-width: 420px;
  }
  .gate form {
    display: grid;
    gap: 10px;
  }
  .restarting {
    color: var(--pv);
    font-size: 0.875rem;
  }
  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 6px 16px;
    margin: 0;
    font-size: 0.8125rem;
  }
  dt {
    color: var(--muted);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--mono);
    font-size: 0.75rem;
  }
  code {
    font-family: var(--mono);
    font-size: 0.75rem;
  }
</style>
