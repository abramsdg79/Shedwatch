<script lang="ts">
  import { enteredKwh, maskedOrFull, serviceText, tariffText } from '../../lib/meter'
  import { meterStore } from '../../lib/meter.svelte'
  import { meterApi, type EditMeterEntry } from '../../lib/meterApi'
  import { entryLabel, signedKwh } from '../../lib/meterChart'
  import type { MeterEntry, MeterEntryView, MeterVoucherView } from '../../lib/types'

  interface Props {
    entries: MeterEntryView[]
    vouchers: MeterVoucherView[]
    admin: boolean
    onedit: (e: MeterEntryView) => void
    onload: (v: MeterVoucherView) => void
    oneditvoucher: (v: MeterVoucherView) => void
  }
  let { entries, vouchers, admin, onedit, onload, oneditvoucher }: Props = $props()

  const newestEntries = $derived([...entries].sort((a, b) => b.ts_ms - a.ts_ms || b.id - a.id))
  const newestVouchers = $derived([...vouchers].sort((a, b) => b.purchased_ms - a.purchased_ms || b.id - a.id))
  const loadedAt = $derived(new Map(entries.map((e) => [e.id, e.ts_ms])))

  let error = $state<string | null>(null)
  let busy = $state(false)

  const when = (ms: number) =>
    new Date(ms).toLocaleString(undefined, { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
  const day = (ms: number) => new Date(ms).toLocaleDateString(undefined, { day: 'numeric', month: 'short' })
  const rand = (v: number) => `R${v.toFixed(2)}`
  const k = (v: number) => `${v.toFixed(1)} kWh`

  function labelText(e: MeterEntryView): { text: string; tone: string } | null {
    const l = entryLabel(e)
    const d = e.check ? ` (${signedKwh(e.check.discrepancy_kwh)})` : ''
    if (l === 'discrepancy') return { text: `⚠ discrepancy${d}`, tone: 'bad' }
    if (l === 'unrecorded_topup') return { text: `unrecorded top-up${d}`, tone: 'info' }
    if (l === 'match') return { text: `matches${d}`, tone: 'ok' }
    return null
  }

  async function act(job: () => Promise<unknown>) {
    busy = true
    error = null
    try {
      await job()
      await meterStore.reload()
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      busy = false
    }
  }

  const fields = (e: MeterEntry): Omit<EditMeterEntry, 'label'> => ({
    ts_ms: e.ts_ms,
    kind: e.kind,
    balance_kwh: e.balance_kwh,
    loaded_kwh: e.loaded_kwh,
    amount_rand: e.amount_rand,
    voucher_id: e.voucher_id,
    photo: e.photo,
    note: e.note,
  })

  function relabel(e: MeterEntryView, value: string) {
    const label = value === 'discrepancy' || value === 'unrecorded_topup' ? value : null
    void act(() => meterApi.editEntry(e.id, { ...fields(e), label }))
  }

  function removeEntry(e: MeterEntryView) {
    if (confirm(`Delete the ${e.kind === 'reading' ? 'reading' : 'top-up'} of ${when(e.ts_ms)}?`)) void act(() => meterApi.deleteEntry(e.id))
  }
  function removeVoucher(v: MeterVoucherView) {
    if (confirm(`Delete the voucher bought ${when(v.purchased_ms)}?`)) void act(() => meterApi.deleteVoucher(v.id))
  }
</script>

{#if error}<p class="err" role="alert">{error}</p>{/if}

<details class="list" open={entries.length <= 5}>
  <summary>Entries <span>{entries.length}</span></summary>
  {#if !entries.length}
    <p class="empty">No entries yet.</p>
  {/if}
  <ul>
    {#each newestEntries as e (e.id)}
      {@const lab = labelText(e)}
      <li>
        {#if e.photo}
          <a class="thumb" href="/api/meter/photos/{e.photo}" target="_blank" rel="noopener" aria-label="Photo of the {when(e.ts_ms)} entry, full size">
            <img src="/api/meter/photos/{e.photo}" alt="" loading="lazy" />
          </a>
        {/if}
        <div class="body">
          <div class="line">
            <b>{e.kind === 'reading' ? 'Reading' : 'Top-up'}</b>
            <span class="mono">
              {#if e.kind === 'topup'}+{enteredKwh(e.loaded_kwh ?? 0)}{#if e.balance_kwh !== null}, then {enteredKwh(e.balance_kwh)}{/if}{:else}{enteredKwh(e.balance_kwh ?? 0)}{/if}
            </span>
            {#if e.amount_rand !== null}<span class="mono muted">{rand(e.amount_rand)}</span>{/if}
          </div>
          <div class="line sub">
            <span>{when(e.ts_ms)}</span>
            {#if lab}<span class="chip {lab.tone}">{lab.text}{#if e.label} · set by Admin{/if}</span>{/if}
            {#if e.voucher_id !== null}<span class="muted">voucher</span>{/if}
          </div>
          {#if e.note}<div class="note">{e.note}</div>{/if}
          {#if admin}
            <div class="admin">
              <button type="button" onclick={() => onedit(e)} disabled={busy}>Edit</button>
              <button type="button" onclick={() => removeEntry(e)} disabled={busy}>Delete</button>
              {#if e.kind === 'reading' && e.check}
                <label>
                  <span class="sr-only">Label for the {when(e.ts_ms)} reading</span>
                  <select value={e.label ?? ''} onchange={(ev) => relabel(e, ev.currentTarget.value)} disabled={busy}>
                    <option value="">Label: automatic</option>
                    <option value="discrepancy">Label: discrepancy</option>
                    <option value="unrecorded_topup">Label: unrecorded top-up</option>
                  </select>
                </label>
              {/if}
            </div>
          {/if}
        </div>
      </li>
    {/each}
  </ul>
</details>

<details class="list" open={vouchers.some((v) => v.loaded_entry === null)}>
  <summary>Vouchers <span>{vouchers.length}</span></summary>
  {#if !vouchers.length}
    <p class="empty">No vouchers yet.</p>
  {/if}
  <ul>
    {#each newestVouchers as v (v.id)}
      {@const tariff = tariffText(v)}
      {@const service = serviceText(v)}
      {@const loadedMs = v.loaded_entry === null ? undefined : loadedAt.get(v.loaded_entry)}
      <li>
        {#if v.photo}
          <a class="thumb" href="/api/meter/photos/{v.photo}" target="_blank" rel="noopener" aria-label="Slip of the {when(v.purchased_ms)} voucher, full size">
            <img src="/api/meter/photos/{v.photo}" alt="" loading="lazy" />
          </a>
        {/if}
        <div class="body">
          <div class="line">
            <b>{v.kwh === null ? 'Voucher' : k(v.kwh)}</b>
            {#if v.amount_rand !== null}<span class="mono">{rand(v.amount_rand)}</span>{/if}
            {#if v.token}<span class="mono muted">{maskedOrFull(v.token)}</span>{/if}
          </div>
          <div class="line sub">
            <span>{when(v.purchased_ms)}{v.vendor ? ` · ${v.vendor}` : ''}</span>
            {#if v.service_rand !== null}<span>service {rand(v.service_rand)}</span>{/if}
            {#if v.check.double_service}<span class="chip bad">double service charge?</span>{/if}
          </div>
          {#if tariff}<div class="line sub"><span class:warn={v.check.mismatch}>{tariff}</span></div>{/if}
          {#if service}<div class="line sub"><span>{service}</span></div>{/if}
          {#if v.note}<div class="note">{v.note}</div>{/if}
          <div class="admin">
            {#if v.loaded_entry === null}
              <span class="chip info">in hand</span>
              <button type="button" class="primary" onclick={() => onload(v)} disabled={busy}>Load now</button>
            {:else}
              <span class="chip ok">loaded{loadedMs === undefined ? '' : ` ${day(loadedMs)}`}</span>
            {/if}
            {#if admin}
              <button type="button" onclick={() => oneditvoucher(v)} disabled={busy}>Edit</button>
              <button type="button" onclick={() => removeVoucher(v)} disabled={busy}>Delete</button>
            {/if}
          </div>
        </div>
      </li>
    {/each}
  </ul>
</details>

<style>
  .list {
    margin-top: 12px;
    border-top: 1px solid var(--line);
    padding-top: 10px;
  }
  summary {
    cursor: pointer;
    font-size: 0.875rem;
    font-weight: 600;
  }
  summary span {
    font-weight: 400;
    color: var(--muted);
    margin-left: 4px;
  }
  ul {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
    display: grid;
    gap: 8px;
  }
  li {
    display: flex;
    gap: 10px;
    padding: 8px;
    border-radius: 10px;
    border: 1px solid var(--line);
  }
  .thumb {
    flex: none;
    width: 56px;
    height: 56px;
    border-radius: 8px;
    overflow: hidden;
    background: var(--bg);
    border: 1px solid var(--line);
  }
  .thumb img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
  }
  .body {
    flex: 1;
    display: grid;
    gap: 4px;
    min-width: 0;
  }
  .line {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 10px;
    font-size: 0.875rem;
  }
  .line.sub {
    font-size: 0.75rem;
    color: var(--muted);
  }
  .muted {
    color: var(--muted);
  }
  .warn {
    color: var(--pv);
  }
  .note {
    font-size: 0.75rem;
    color: var(--faint);
    overflow-wrap: anywhere;
  }
  .chip {
    font-size: 0.6875rem;
    padding: 1px 7px;
    border-radius: 999px;
    border: 1px solid var(--line-strong);
    color: var(--muted);
  }
  .chip.bad {
    color: #fca5a5;
    border-color: rgb(239 68 68 / 0.5);
  }
  .chip.info {
    color: var(--grid);
    border-color: rgb(96 165 250 / 0.5);
  }
  .chip.ok {
    color: var(--batt);
    border-color: rgb(34 197 94 / 0.4);
  }
  .admin {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    margin-top: 2px;
  }
  .admin button,
  .admin select {
    font-size: 0.75rem;
    padding: 4px 9px;
  }
  .empty {
    margin: 8px 0 0;
    font-size: 0.8125rem;
    color: var(--muted);
  }
  .err {
    margin: 10px 0 0;
    font-size: 0.8125rem;
    color: #fca5a5;
  }
</style>
