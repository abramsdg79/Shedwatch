<script lang="ts">
  import { onMount, tick } from 'svelte'
  import { coalesce } from '../../lib/coalesce'
  import {
    canSaveOffline,
    canUpdate,
    deviceBody,
    deviceLine,
    firmwareLabel,
    fits,
    focusIsElsewhere,
    hardwareText,
    isRunning,
    isUnsettled,
    isWrongDevice,
    pickedFirmware,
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
    /** The note says that this device's update started. */
    started?: number
  }

  let devices = $state<DeviceView[] | null>(null)
  let firmware = $state<FirmwareFile[] | null>(null)
  let now = $state(Date.now())
  let loadError = $state<string | null>(null)
  let firmwareError = $state<string | null>(null)
  let form = $state<Form | null>(null)
  /** The open form's fields. The token is cleared when the form closes. */
  let fields = $state({ name: '', address: '', token: '' })
  let saving = $state(false)
  let uploading = $state(false)
  /** Rows with a request running: device IDs and firmware builds. */
  let busy = $state<Record<string, boolean>>({})
  /** Devices whose update was started and that no list has shown since. */
  let waiting = $state<Record<number, boolean>>({})
  /** The build picked for each device. */
  let picked = $state<Record<number, string>>({})
  let deviceMsg = $state<Message>({})
  let firmwareMsg = $state<Message>({})
  let nameInput = $state<HTMLInputElement>()
  let fileInput = $state<HTMLInputElement>()
  let section = $state<HTMLElement>()
  let addButton = $state<HTMLButtonElement>()
  let uploadButton = $state<HTMLButtonElement>()

  /** Cleared when the section goes: late replies then do nothing. */
  let alive = true
  function text(e: unknown): string {
    if (e instanceof ApiError && (e.status === 401 || e.status === 403)) unauthorized()
    if (e instanceof DOMException && e.name === 'TimeoutError') return 'the server did not answer in time'
    return e instanceof Error ? e.message : String(e)
  }

  async function load() {
    // A list asked for before an update started doesn't show it.
    const asked = Object.keys(waiting).map(Number)
    if (firmwareError !== null) void loadFirmware()
    try {
      const list = await devicesApi.list()
      if (!alive) return
      now = Date.now()
      devices = list
      loadError = null
      for (const id of asked) delete waiting[id]
      const id = deviceMsg.started
      if (id !== undefined && !waiting[id] && !list.some((d) => d.id === id && isUnsettled(d))) deviceMsg = {}
    } catch (e) {
      if (alive) loadError = text(e)
    }
  }
  // Not polled: the server reads every stored file to list them.
  const loadFirmware = coalesce(async () => {
    if (!alive) return
    try {
      const list = await devicesApi.firmware()
      if (!alive) return
      firmware = list
      firmwareError = null
    } catch (e) {
      if (alive) firmwareError = text(e)
    }
  })
  let refresher: ReturnType<typeof startRefresh> | null = null
  function reload(withFirmware = false) {
    if (withFirmware) void loadFirmware()
    void refresher?.now()
  }
  onMount(() => {
    void loadFirmware()
    refresher = startRefresh(load, () => refreshMs(devices ?? [], Object.keys(waiting).length > 0))
    return () => {
      alive = false
      closeForm()
      refresher?.stop()
    }
  })

  /** The button that opened the form. */
  let opener: HTMLElement | null = null

  async function openForm(d: DeviceView | null) {
    opener = document.activeElement as HTMLElement | null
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
    const back = opener
    opener = null
    if (back) void tick().then(() => {
      if (!alive || focusIsElsewhere(document.activeElement, document.body)) return
      const target = back.isConnected && !back.matches(':disabled') ? back : addButton
      target?.focus()
    })
  }

  /** The device being edited has an update in progress, so the server would refuse. */
  const blocked = $derived(
    form !== null && form.id !== null && (!!waiting[form.id] || !!devices?.some((d) => d.id === form?.id && isUnsettled(d))),
  )

  /** What was tested is no longer what would be saved. */
  function changed() {
    if (!form) return
    form.offer = false
    form.error = null
  }

  async function saveForm(saveOffline: boolean) {
    if (!form || saving || blocked) return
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

  const choice = (d: DeviceView) => pickedFirmware(d, firmware ?? [], picked[d.id])

  async function update(d: DeviceView) {
    const f = choice(d)
    if (!f || !confirm(updateConfirmText(d, f))) return
    const start = async () => {
      await devicesApi.update(d.id, f.build_id)
      waiting[d.id] = true
      delete picked[d.id]
    }
    await run(`d${d.id}`, start, (m) => (deviceMsg = m.note ? { ...m, started: d.id } : m), `Update of ${d.name} started.`, d.name)
  }

  async function remove(d: DeviceView) {
    if (!confirm(`Remove ${d.name}? Shedwatch forgets it and its token. The device itself is not changed.`)) return
    if (await run(`d${d.id}`, () => devicesApi.remove(d.id), showDevice, `${d.name} removed.`, d.name)) {
      delete picked[d.id]
      delete waiting[d.id]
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

  // A focused control that is disabled or removed would drop the focus; its
  // row, form or the nearest button takes it instead.
  $effect.pre(() => {
    void [devices, firmware, form?.offer, saving, uploading, blocked, $state.snapshot(busy), $state.snapshot(waiting), $state.snapshot(picked)]
    const el = document.activeElement
    if (!(el instanceof HTMLElement) || !section?.contains(el)) return
    const group = el.closest<HTMLElement>('li, form, .fw')
    const fallback = el.closest('.fwlist') ? uploadButton : addButton
    void tick().then(() => {
      const at = document.activeElement
      if (!alive || (el.isConnected && !el.matches(':disabled')) || (at !== el && at !== document.body)) return
      if (group?.isConnected) group.focus()
      else fallback?.focus()
    })
  })
</script>

{#snippet messages(m: Message)}
  {#if m.error}<p class="error" role="alert">{m.error}</p>{/if}
  {#if m.note}<p class="ok" role="status">{m.note}</p>{/if}
{/snippet}

<section class="panel devices" bind:this={section} aria-label="Devices">
  <div class="head">
    <h2>Devices</h2>
    <button bind:this={addButton} type="button" disabled={saving} onclick={() => openForm(null)}>Add device</button>
  </div>
  <p class="hint">ESP32 boards on your network. Changes here apply without a restart.</p>
  {#if loadError}<p class="error" role="alert">Could not refresh the devices: {loadError}</p>{/if}

  {#if devices}
    <ul>
      {#each devices as d (d.id)}
        {@const progress = updateText(d)}
        {@const locked = isUnsettled(d) || !!waiting[d.id] || !!busy[`d${d.id}`]}
        {@const matching = (firmware ?? []).filter((f) => fits(d, f))}
        <li tabindex="-1">
          <div class="what">
            <p><b>{d.name}</b> <span class="mono">{d.address}</span></p>
            <p class="line">{deviceLine(d, now)}</p>
            {#if hardwareText(d)}<p class="line">{hardwareText(d)}</p>{/if}
            {#if d.error && !d.online && !isWrongDevice(d)}<p class="line">{d.error}</p>{/if}
            {#if progress}<p class="line" role="status">{progress}</p>{/if}
          </div>
          <div class="row">
            <select
              aria-label="Firmware for {d.name}"
              value={choice(d)?.build_id ?? ''}
              onchange={(e) => (picked[d.id] = e.currentTarget.value)}
              disabled={!canUpdate(d) || locked || !matching.length}
            >
              <option value="">{matching.length ? 'Choose firmware' : firmware?.length ? 'No firmware for this chip' : 'No firmware stored'}</option>
              {#each matching as f (f.build_id)}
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
      tabindex="-1"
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
      {#if blocked}<p class="hint" role="status">An update is in progress on this device; save when it has finished.</p>{/if}
      <div class="actions">
        <button type="button" disabled={saving} onclick={closeForm}>Cancel</button>
        {#if form.offer}<button type="button" disabled={saving || blocked} onclick={() => saveForm(true)}>Save anyway</button>{/if}
        <button type="submit" class="primary" disabled={saving || blocked}>{saving ? 'Checking the device…' : 'Save device'}</button>
      </div>
    </form>
  {/if}

  <div class="head fw" tabindex="-1" role="group" aria-label="Firmware">
    <h3>Firmware</h3>
    <input bind:this={fileInput} type="file" accept=".bin" hidden aria-label="Firmware file" onchange={(e) => upload(e.currentTarget)} />
    <button bind:this={uploadButton} type="button" disabled={uploading} onclick={() => fileInput?.click()}>{uploading ? 'Uploading…' : 'Upload .bin'}</button>
  </div>
  <p class="hint">The newest 5 for each chip are kept. A device only installs firmware signed with its own key.</p>
  {#if firmwareError}<p class="error" role="alert">Could not load the firmware list: {firmwareError}</p>{/if}
  {#if firmware}
    <ul class="fwlist">
      {#each firmware as f (f.build_id)}
        <li tabindex="-1">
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
  .devices .head h2,
  .devices .head h3 {
    margin: 0;
  }
  .devices .fw {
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
  .mono {
    font-size: 0.75rem;
    color: var(--muted);
  }
  .line {
    color: var(--muted);
  }
  section.devices .error,
  section.devices .ok {
    margin: 10px 0;
  }
  .devices form .hint {
    margin-top: 10px;
  }
  .devices form .title {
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
  li:focus,
  form:focus,
  .fw:focus {
    outline: 2px solid var(--line-strong);
    outline-offset: 2px;
  }
  form:focus {
    outline-offset: 6px;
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
    max-width: 220px;
  }
  select:disabled {
    opacity: 0.5;
  }
  select:focus-visible {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }
</style>
