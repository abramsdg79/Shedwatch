<script lang="ts">
  import { onMount, tick } from 'svelte'
  import {
    canSaveOffline,
    canUpdate,
    deviceBody,
    deviceLine,
    firmwareLabel,
    isUnsettled,
    refreshMs,
    startRefresh,
    tooLargeText,
    updateConfirmText,
    updateText,
    uploadedText,
  } from '../../lib/devices'
  import { devicesApi, type DeviceView, type FirmwareFile } from '../../lib/devicesApi'
  import { unauthorized } from '../../lib/session.svelte'
  import { ApiError } from '../../lib/settingsApi'

  interface Form {
    /** The device being edited; null for a new one. */
    id: number | null
    title: string
    /** The server offered to save it without reaching the device. */
    offer: boolean
    error: string | null
  }
  interface Message {
    error?: string
    note?: string
  }

  let devices = $state<DeviceView[] | null>(null)
  let firmware = $state<FirmwareFile[] | null>(null)
  let now = $state(Date.now())
  let loadError = $state<string | null>(null)
  let form = $state<Form | null>(null)
  /** The open form's fields. The token is cleared when the form closes. */
  let fields = $state({ name: '', address: '', token: '' })
  let saving = $state(false)
  let uploading = $state(false)
  /** Rows with a request running: device IDs and firmware builds. */
  let busy = $state<Record<string, boolean>>({})
  /** The build picked for each device. */
  let picked = $state<Record<number, string>>({})
  let deviceMsg = $state<Message>({})
  let firmwareMsg = $state<Message>({})
  let nameInput = $state<HTMLInputElement>()
  let fileInput = $state<HTMLInputElement>()

  /** Cleared when the section goes: late replies then do nothing. */
  let alive = true
  // The server reads every stored file to list them, so this isn't polled.
  let firmwareStale = true

  function text(e: unknown): string {
    if (e instanceof ApiError && (e.status === 401 || e.status === 403)) unauthorized()
    return e instanceof Error ? e.message : String(e)
  }

  async function load() {
    const withFirmware = firmwareStale
    firmwareStale = false
    const [d, f] = await Promise.allSettled([devicesApi.list(), withFirmware ? devicesApi.firmware() : null])
    if (!alive) return
    now = Date.now()
    if (d.status === 'fulfilled') devices = d.value
    if (f.status === 'fulfilled') firmware = f.value ?? firmware
    else firmwareStale = true
    const failed = [d, f].find((r) => r.status === 'rejected')
    loadError = failed ? text(failed.reason) : null
  }
  let refresher: ReturnType<typeof startRefresh> | null = null
  function reload(withFirmware = false) {
    if (withFirmware) firmwareStale = true
    void refresher?.now()
  }
  onMount(() => {
    refresher = startRefresh(load, () => refreshMs(devices ?? []))
    return () => {
      alive = false
      closeForm()
      refresher?.stop()
    }
  })

  async function openForm(d: DeviceView | null) {
    form = {
      id: d?.id ?? null,
      title: d ? `Edit ${d.name}` : 'Add device',
      offer: false,
      error: null,
    }
    fields = { name: d?.name ?? '', address: d?.address ?? '', token: '' }
    await tick()
    nameInput?.focus()
  }

  function closeForm() {
    form = null
    fields = { name: '', address: '', token: '' }
  }

  /** What was tested is no longer what would be saved. */
  function changed() {
    if (!form) return
    form.offer = false
    form.error = null
  }

  async function saveForm(saveOffline: boolean) {
    if (!form || saving) return
    const id = form.id
    const body = deviceBody(fields, id !== null, saveOffline)
    saving = true
    form.offer = false
    form.error = null
    deviceMsg = {}
    try {
      await (id === null ? devicesApi.add(body) : devicesApi.edit(id, body))
      if (!alive) return
      const name = body.name.trim()
      closeForm()
      deviceMsg = { note: id === null ? `${name} added.` : `${name} saved.` }
      reload()
    } catch (e) {
      if (!alive) return
      if (form) {
        form.error = text(e)
        form.offer = canSaveOffline(e)
      }
    } finally {
      saving = false
    }
  }

  /** Runs a row's request, and shows what came of it. */
  async function run(key: string, f: () => Promise<unknown>, show: (m: Message) => void, done: string, name: string) {
    busy[key] = true
    show({})
    try {
      await f()
      if (alive) show({ note: done })
      return true
    } catch (e) {
      if (alive) show({ error: `${name}: ${text(e)}` })
      return false
    } finally {
      if (alive) {
        delete busy[key]
        reload(true)
      }
    }
  }
  const showDevice = (m: Message) => (deviceMsg = m)
  const showFirmware = (m: Message) => (firmwareMsg = m)

  const choice = (d: DeviceView) => firmware?.find((f) => f.build_id === picked[d.id])
  const isRunning = (d: DeviceView, f: FirmwareFile) => d.status?.build_id === f.build_id

  async function update(d: DeviceView) {
    const f = choice(d)
    if (!f || !confirm(updateConfirmText(d, f))) return
    if (await run(`d${d.id}`, () => devicesApi.update(d.id, f.build_id), showDevice, `Update of ${d.name} started.`, d.name)) {
      delete picked[d.id]
    }
  }

  async function remove(d: DeviceView) {
    if (!confirm(`Remove ${d.name}? Shedwatch forgets it and its token. The device itself is not changed.`)) return
    if (await run(`d${d.id}`, () => devicesApi.remove(d.id), showDevice, `${d.name} removed.`, d.name)) {
      delete picked[d.id]
      if (form?.id === d.id && !saving) closeForm()
    }
  }

  function removeFirmware(f: FirmwareFile) {
    const name = firmwareLabel(f)
    if (!confirm(`Delete firmware ${name}? Devices that run it are not changed.`)) return
    void run(`f${f.build_id}`, () => devicesApi.removeFirmware(f.build_id), showFirmware, `Deleted ${name}.`, name)
  }

  async function upload(input: HTMLInputElement) {
    const file = input.files?.[0]
    if (!file) return
    const tooLarge = tooLargeText(file.size)
    if (tooLarge) {
      firmwareMsg = { error: tooLarge }
      input.value = ''
      return
    }
    uploading = true
    firmwareMsg = {}
    try {
      const f = await devicesApi.upload(file)
      if (alive) firmwareMsg = { note: `Uploaded ${firmwareLabel(f)}.` }
    } catch (e) {
      if (alive) firmwareMsg = { error: text(e) }
    } finally {
      // So that the same file can be picked again.
      input.value = ''
      uploading = false
      reload(true)
    }
  }
</script>

{#snippet messages(m: Message)}
  {#if m.error}<p class="error" role="alert">{m.error}</p>{/if}
  {#if m.note}<p class="ok" role="status">{m.note}</p>{/if}
{/snippet}

<section class="panel" aria-label="Devices">
  <div class="head">
    <h2>Devices</h2>
    <button type="button" disabled={saving} onclick={() => openForm(null)}>Add device</button>
  </div>
  <p class="hint">ESP32 boards on your network. Changes here apply without a restart.</p>
  {#if loadError}<p class="error" role="alert">Could not refresh the devices: {loadError}</p>{/if}

  {#if devices}
    <ul>
      {#each devices as d (d.id)}
        {@const progress = updateText(d)}
        {@const locked = isUnsettled(d) || !!busy[`d${d.id}`]}
        <li>
          <div class="what">
            <p><b>{d.name}</b> <span class="mono">{d.address}</span></p>
            <p class="line">{deviceLine(d, now)}</p>
            {#if d.error && !d.online}<p class="line">{d.error}</p>{/if}
            {#if progress}<p class="line" role="status">{progress}</p>{/if}
          </div>
          <div class="row">
            <select
              aria-label="Firmware for {d.name}"
              value={choice(d)?.build_id ?? ''}
              onchange={(e) => (picked[d.id] = e.currentTarget.value)}
              disabled={!canUpdate(d) || locked || !firmware?.length}
            >
              <option value="">{firmware?.length ? 'Choose firmware' : 'No firmware stored'}</option>
              {#each firmware ?? [] as f (f.build_id)}
                <option value={f.build_id} disabled={isRunning(d, f)}>{firmwareLabel(f)}{isRunning(d, f) ? ' (running)' : ''}</option>
              {/each}
            </select>
            <button type="button" aria-label="Update {d.name}" disabled={!canUpdate(d) || locked || !choice(d)} onclick={() => update(d)}>Update</button>
            <button type="button" aria-label="Edit {d.name}" disabled={locked || saving} onclick={() => openForm(d)}>Edit</button>
            <button type="button" aria-label="Remove {d.name}" disabled={locked} onclick={() => remove(d)}>Remove</button>
          </div>
        </li>
      {:else}
        <li class="line">No devices yet.</li>
      {/each}
    </ul>
  {:else if !loadError}
    <p class="hint">Loading…</p>
  {/if}
  {@render messages(deviceMsg)}

  {#if form}
    <form
      onsubmit={(e) => {
        e.preventDefault()
        void saveForm(false)
      }}
    >
      <h3 class="title">{form.title}</h3>
      <div class="grid">
        <label>Name <input bind:this={nameInput} bind:value={fields.name} maxlength="40" readonly={saving} required /></label>
        <label
          >Address <input
            bind:value={fields.address}
            oninput={changed}
            readonly={saving}
            autocomplete="off"
            autocapitalize="off"
            spellcheck="false"
            placeholder="192.168.1.50"
            required
          /></label
        >
        <label class="wide"
          >Token <input
            type="password"
            bind:value={fields.token}
            oninput={changed}
            readonly={saving}
            autocomplete="new-password"
            placeholder={form.id === null ? '' : 'keep the current token'}
            required={form.id === null}
          /></label
        >
      </div>
      {@render messages({ error: form.error ?? undefined })}
      <div class="actions">
        <button type="button" disabled={saving} onclick={closeForm}>Cancel</button>
        {#if form.offer}<button type="button" disabled={saving} onclick={() => saveForm(true)}>Save anyway</button>{/if}
        <button type="submit" class="primary" disabled={saving}>{saving ? 'Checking the device…' : 'Save device'}</button>
      </div>
    </form>
  {/if}

  <div class="head fw">
    <h3>Firmware</h3>
    <input bind:this={fileInput} type="file" accept=".bin" hidden aria-label="Firmware file" onchange={(e) => upload(e.currentTarget)} />
    <button type="button" disabled={uploading} onclick={() => fileInput?.click()}>{uploading ? 'Uploading…' : 'Upload .bin'}</button>
  </div>
  <p class="hint">The newest 5 are kept. A device only installs firmware signed with its own key.</p>
  {#if firmware}
    <ul>
      {#each firmware as f (f.build_id)}
        <li>
          <p class="what">{firmwareLabel(f)} <span class="sub">{uploadedText(f.uploaded_ms, now)}</span></p>
          <button
            type="button"
            aria-label="Delete firmware {firmwareLabel(f)}"
            disabled={!!busy[`f${f.build_id}`] || devices?.some((d) => d.pending_build === f.build_id)}
            onclick={() => removeFirmware(f)}>Delete</button
          >
        </li>
      {:else}
        <li class="line">No firmware stored.</li>
      {/each}
    </ul>
  {/if}
  {@render messages(firmwareMsg)}
</section>

<style>
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-bottom: 8px;
  }
  .head h2,
  .head h3 {
    margin: 0;
  }
  .fw {
    margin-top: 20px;
  }
  ul {
    display: grid;
    gap: 8px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px 12px;
    min-width: 0;
    padding: 10px 12px;
    border-radius: 12px;
    background: var(--panel-2);
    font-size: 0.8125rem;
  }
  .what {
    flex: 1 1 220px;
    min-width: 0;
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .hint {
    margin-bottom: 10px;
  }
  .mono {
    font-size: 0.75rem;
    color: var(--muted);
  }
  .line {
    color: var(--muted);
  }
  .error,
  .ok {
    margin: 10px 0;
  }
  .title {
    overflow-wrap: anywhere;
    text-transform: none;
    letter-spacing: 0;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    min-width: 0;
  }
  select {
    font: inherit;
    font-size: 0.8125rem;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--line-strong);
    border-radius: 8px;
    padding: 7px 9px;
    min-width: 0;
    max-width: 100%;
  }
  select:disabled {
    opacity: 0.5;
  }
  select:focus-visible {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }
</style>
