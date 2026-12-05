<script lang="ts">
  import { untrack } from 'svelte'
  import { maskedOrFull, numberField, timeAfterPhoto } from '../../lib/meter'
  import { meterStore } from '../../lib/meter.svelte'
  import { meterApi } from '../../lib/meterApi'
  import { parseLocalInput, toLocalInput } from '../../lib/range'
  import type { MeterVoucherView, NewMeterVoucher } from '../../lib/types'
  import MeterPhotoInput, { type PickedPhoto } from './MeterPhotoInput.svelte'

  interface Props {
    /** Editing this voucher (Admin, so its token is not masked). */
    voucher?: MeterVoucherView | null
    onclose: () => void
  }
  let { voucher = null, onclose }: Props = $props()

  const v0 = untrack(() => voucher)

  let when = $state(toLocalInput(v0?.purchased_ms ?? Date.now()))
  let timeSource = $state<'photo' | 'check' | null>(null)
  /** The user changed the time by hand: a photo without a time must not replace it. */
  let timeSet = false
  let vendor = $state(v0?.vendor ?? '')
  let amount = $state<number | null>(v0?.amount_rand ?? null)
  let kwh = $state<number | null>(v0?.kwh ?? null)
  let service = $state<number | null>(v0?.service_rand ?? null)
  let other = $state<number | null>(v0?.other_rand ?? null)
  let token = $state(maskedOrFull(v0?.token ?? null))
  let note = $state(v0?.note ?? '')
  let picked = $state<PickedPhoto | null>(null)
  let photoName = $state<string | null>(v0?.photo ?? null)

  let error = $state<string | null>(null)
  let saving = $state(false)

  function onpick(p: PickedPhoto) {
    picked = p
    const t = timeAfterPhoto(parseLocalInput(when) ?? p.tsMs, timeSet, !!v0, p)
    when = toLocalInput(t.tsMs)
    timeSource = t.source
    // a time taken from a photo is kept if a later photo has none
    if (t.source === 'photo') timeSet = true
  }
  function onclear() {
    picked = null
    photoName = null
    timeSource = null
  }

  /** Digits only, at most 20, in groups of four as typed. */
  function formatToken(e: Event) {
    const digits = (e.currentTarget as HTMLInputElement).value.replace(/\D/g, '').slice(0, 20)
    token = maskedOrFull(digits)
  }


  function build(): NewMeterVoucher | string {
    const ts = parseLocalInput(when)
    if (ts === null) return 'Enter the date and time of the purchase.'
    const nums = [amount, kwh, service, other].map(numberField)
    if (nums.includes(undefined)) return 'Amounts and kWh must be numbers, 0 or more.'
    const digits = token.replace(/\D/g, '')
    if (digits && digits.length !== 20) return 'The token has 20 digits.'
    const [amount_rand, k, service_rand, other_rand] = nums as (number | null)[]
    return {
      purchased_ms: ts,
      vendor: vendor.trim() || null,
      amount_rand,
      kwh: k,
      service_rand,
      other_rand,
      token: digits || null,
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
      if (picked) {
        body.photo = await meterApi.uploadPhoto(picked.blob)
        photoName = body.photo
        picked = null
      }
      if (v0) await meterApi.editVoucher(v0.id, body)
      else await meterApi.addVoucher(body)
      await meterStore.reload()
      onclose()
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      saving = false
    }
  }
</script>

<form class="sheet" onsubmit={submit} aria-labelledby="meter-voucher-h">
  <h3 id="meter-voucher-h">{v0 ? 'Edit voucher' : 'Add a voucher'}</h3>
  <div class="split">
    <div class="fields">
      <label>
        Bought on
        <input type="datetime-local" bind:value={when} oninput={() => ((timeSource = null), (timeSet = true))} required />
        {#if timeSource === 'photo'}<span class="tag ok">from the photo</span>{/if}
        {#if timeSource === 'check'}<span class="tag warn">please check</span>{/if}
      </label>
      <label>
        Vendor (optional)
        <input type="text" maxlength="500" bind:value={vendor} />
      </label>
      <div class="pair">
        <label>
          Amount paid (R)
          <input type="number" inputmode="decimal" step="any" min="0" bind:value={amount} />
        </label>
        <label>
          kWh on the voucher
          <input type="number" inputmode="decimal" step="any" min="0" bind:value={kwh} />
        </label>
        <label>
          Service charge (R)
          <input type="number" inputmode="decimal" step="any" min="0" bind:value={service} />
        </label>
        <label>
          Other charges (R)
          <input type="number" inputmode="decimal" step="any" min="0" bind:value={other} />
        </label>
      </div>
      <label>
        Token (20 digits, optional)
        <input
          class="mono"
          type="text"
          inputmode="numeric"
          autocomplete="off"
          placeholder="0000 0000 0000 0000 0000"
          value={token}
          oninput={formatToken}
        />
      </label>
      <label>
        Note (optional; say what other charges were)
        <input type="text" maxlength="500" bind:value={note} />
      </label>
    </div>
    <MeterPhotoInput existing={photoName} of="slip" {onpick} {onclear} />
  </div>

  {#if error}<p class="err" role="alert">{error}</p>{/if}

  <div class="actions">
    <button type="button" onclick={onclose}>Cancel</button>
    <button type="submit" class="primary" disabled={saving}>{saving ? 'Saving…' : 'Save'}</button>
  </div>
</form>
