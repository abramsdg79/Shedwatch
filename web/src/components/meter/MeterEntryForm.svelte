<script lang="ts">
  import { untrack } from 'svelte'
  import { entryKwhError, numberField, saveWarning, timeAfterPhoto } from '../../lib/meter'
  import { meterStore } from '../../lib/meter.svelte'
  import { meterApi } from '../../lib/meterApi'
  import { parseLocalInput, toLocalInput } from '../../lib/range'
  import type { MeterEntryKind, MeterEntryView, NewMeterEntry } from '../../lib/types'
  import MeterPhotoInput, { type PickedPhoto } from './MeterPhotoInput.svelte'

  interface Props {
    kind: MeterEntryKind
    /** Editing this entry (Admin). */
    entry?: MeterEntryView | null
    /** Loading this voucher: a top-up with its kWh. */
    voucher?: { id: number; kwh: number | null } | null
    onclose: () => void
  }
  let { kind: initialKind, entry = null, voucher = null, onclose }: Props = $props()

  const init = untrack(() => ({ kind: initialKind, entry, voucher }))

  let kind = $state<MeterEntryKind>(init.entry?.kind ?? (init.voucher ? 'topup' : init.kind))
  let when = $state(toLocalInput(init.entry?.ts_ms ?? Date.now()))
  let timeSource = $state<'photo' | 'check' | null>(null)
  /** The user changed the time by hand: a photo without a time must not replace it. */
  let timeSet = false
  let balance = $state<number | null>(init.entry?.balance_kwh ?? null)
  let loaded = $state<number | null>(init.entry?.loaded_kwh ?? init.voucher?.kwh ?? null)
  let amount = $state<number | null>(init.entry?.amount_rand ?? null)
  let note = $state(init.entry?.note ?? '')
  let picked = $state<PickedPhoto | null>(null)
  let photoName = $state<string | null>(init.entry?.photo ?? null)

  let warning = $state<string | null>(null)
  let error = $state<string | null>(null)
  let saving = $state(false)

  const title = $derived(
    init.entry ? 'Edit entry' : init.voucher ? 'Load voucher' : kind === 'reading' ? 'Log a reading' : 'Log a top-up',
  )

  function onpick(p: PickedPhoto) {
    picked = p
    const t = timeAfterPhoto(parseLocalInput(when) ?? p.tsMs, timeSet, !!init.entry, p)
    when = toLocalInput(t.tsMs)
    timeSource = t.source
    // a time taken from a photo is kept if a later photo has none
    if (t.source === 'photo') timeSet = true
    warning = null
  }
  function onclear() {
    picked = null
    photoName = null
    timeSource = null
  }


  function build(): NewMeterEntry | string {
    const ts = parseLocalInput(when)
    if (ts === null) return 'Enter the date and time.'
    const b = numberField(balance)
    const l = numberField(loaded)
    const a = numberField(amount)
    if (b === undefined || l === undefined || a === undefined) return 'kWh and rand must be numbers, 0 or more.'
    if (kind === 'reading' && b === null) return 'Enter the balance the meter shows.'
    if (kind === 'topup' && l === null) return 'Enter the kWh loaded.'
    const tooMany = entryKwhError(b, kind === 'topup' ? l : null)
    if (tooMany) return tooMany
    return {
      ts_ms: ts,
      kind,
      balance_kwh: b,
      loaded_kwh: kind === 'topup' ? l : null,
      amount_rand: kind === 'topup' ? a : null,
      voucher_id: kind === 'topup' ? (init.voucher?.id ?? init.entry?.voucher_id ?? null) : null,
      photo: photoName,
      note: note.trim() || null,
    }
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault()
    error = null
    const body = build()
    if (typeof body === 'string') {
      error = body
      return
    }
    saving = true
    try {
      // A new entry is checked first; a warning turns the button into "Save anyway".
      if (!init.entry && warning === null && body.balance_kwh !== null) {
        const { check } = await meterApi.addEntry(body, true)
        const w = saveWarning(kind, check ?? null)
        if (w) {
          warning = w
          return
        }
      }
      if (picked) {
        body.photo = await meterApi.uploadPhoto(picked.blob)
        photoName = body.photo
        picked = null
      }
      if (init.entry) await meterApi.editEntry(init.entry.id, { ...body, label: init.entry.label })
      else await meterApi.addEntry(body)
      await meterStore.reload()
      onclose()
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      saving = false
    }
  }
</script>

<form class="sheet" onsubmit={submit} oninput={() => (warning = null)} aria-labelledby="meter-entry-h">
  <h3 id="meter-entry-h">{title}</h3>

  {#if !init.entry && !init.voucher}
    <div class="seg" role="group" aria-label="Entry type">
      <button type="button" aria-pressed={kind === 'reading'} onclick={() => ((kind = 'reading'), (warning = null))}>Reading</button>
      <button type="button" aria-pressed={kind === 'topup'} onclick={() => ((kind = 'topup'), (warning = null))}>Top-up</button>
    </div>
  {/if}

  <div class="split">
    <div class="fields">
      <label>
        Date and time
        <input type="datetime-local" bind:value={when} oninput={() => ((timeSource = null), (timeSet = true))} required />
        {#if timeSource === 'photo'}<span class="tag ok">from the photo</span>{/if}
        {#if timeSource === 'check'}<span class="tag warn">please check</span>{/if}
      </label>
      {#if kind === 'reading'}
        <label>
          Balance on the meter (kWh)
          <input type="number" inputmode="decimal" step="any" min="0" bind:value={balance} required />
        </label>
      {:else}
        <label>
          kWh loaded
          <input type="number" inputmode="decimal" step="any" min="0" bind:value={loaded} required />
        </label>
        <label>
          Balance after loading (kWh, optional)
          <input type="number" inputmode="decimal" step="any" min="0" bind:value={balance} />
        </label>
        <label>
          Amount paid (R, optional)
          <input type="number" inputmode="decimal" step="any" min="0" bind:value={amount} />
        </label>
      {/if}
      <label>
        Note (optional)
        <input type="text" maxlength="500" bind:value={note} />
      </label>
    </div>
    <MeterPhotoInput existing={photoName} {onpick} {onclear} />
  </div>

  {#if warning}<p class="warn-text" role="alert">{warning}</p>{/if}
  {#if error}<p class="err" role="alert">{error}</p>{/if}

  <div class="actions">
    <button type="button" onclick={onclose}>Cancel</button>
    <button type="submit" class="primary" disabled={saving}>{saving ? 'Saving…' : warning ? 'Save anyway' : 'Save'}</button>
  </div>
</form>
