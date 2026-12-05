<script lang="ts">
  import { tick } from 'svelte'
  import { dayEdges } from '../../lib/analysis'
  import { energyData } from '../../lib/energyData.svelte'
  import { daysText, readingPrompt } from '../../lib/meter'
  import { meterStore } from '../../lib/meter.svelte'
  import { chartWindow, showRange } from '../../lib/meterChart'
  import { session } from '../../lib/session.svelte'
  import type { MeterEntryKind, MeterEntryView, MeterVoucherView } from '../../lib/types'
  import MeterBalanceChart from './MeterBalanceChart.svelte'
  import MeterEntryForm from './MeterEntryForm.svelte'
  import MeterLists from './MeterLists.svelte'
  import MeterUsageChart from './MeterUsageChart.svelte'
  import MeterVoucherForm from './MeterVoucherForm.svelte'

  $effect(() => meterStore.load())

  type Sheet =
    | { type: 'entry'; kind: MeterEntryKind; entry?: MeterEntryView; voucher?: { id: number; kwh: number | null } }
    | { type: 'voucher'; voucher?: MeterVoucherView }

  let sheet = $state<Sheet | null>(null)
  let sheetKey = $state(0)
  let sheetHost = $state<HTMLDivElement>()

  const view = $derived(meterStore.view)
  const admin = $derived(session.status?.role === 'admin')
  const est = $derived(view?.estimate ?? null)
  const fc = $derived(view?.forecast ?? null)

  // The energy range picker's days; the 5 min store refresh re-evaluates "now".
  const win = $derived.by(() => {
    if (!view) return null
    const edges = dayEdges(energyData.range, Date.now())
    return chartWindow(edges[0] * 1000, edges[edges.length - 1] * 1000, Date.now(), view)
  })
  const days = $derived(fc ? daysText(fc) : null)
  /** "5–8 days to the floor", but "below floor" as it is. */
  const toFloor = $derived(days !== null && /\bdays?$/.test(days))
  // Re-evaluated with each 5 min store refresh, like the chart window.
  const prompt = $derived(view ? readingPrompt(view, Date.now()) : null)

  async function open(s: Sheet) {
    sheet = s
    sheetKey++
    await tick()
    sheetHost?.scrollIntoView({ behavior: 'smooth', block: 'nearest' })
  }
  const close = () => (sheet = null)

  const n0 = (v: number) => v.toFixed(0)
  const when = (ms: number) =>
    new Date(ms).toLocaleString(undefined, { weekday: 'short', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
</script>

{#if view && view.settings.enabled}
  <section class="meter panel" id="meter" aria-labelledby="meter-h">
    <header>
      <h2 id="meter-h">Prepaid meter</h2>
      <div class="add" role="group" aria-label="Add">
        <button type="button" onclick={() => open({ type: 'entry', kind: 'topup' })}>+ Top-up</button>
        <button type="button" onclick={() => open({ type: 'entry', kind: 'reading' })}>+ Reading</button>
        <button type="button" onclick={() => open({ type: 'voucher' })}>+ Voucher</button>
      </div>
    </header>

    {#if est?.stale_since_ms}
      <p class="banner" role="status">No data since {when(est.stale_since_ms)}: the estimate assumes typical use; the low end assumes the worst case.</p>
    {/if}

    {#if est}
      <div class="summary">
        <div class="big mono">
          ~{n0(est.mid)} kWh{#if showRange(est)}&nbsp;<span class="range">({n0(est.low)}–{n0(est.high)})</span>{/if}
        </div>
        {#if fc}
          <div class="fact">Floor <b class="mono">{n0(fc.floor_kwh)} kWh</b>{fc.floor_default ? ' (default)' : ''}</div>
        {/if}
        <div class="fact">
          {#if !view.rates}Not enough data yet{:else if days}<b>{days}</b>{toFloor ? ' to the floor' : ''}{/if}
        </div>
      </div>
    {/if}
    {#if prompt}
      <p class="start prompt" role="status">{prompt}</p>
    {:else if !est}
      <p class="start">Log a reading to start.</p>
    {/if}
    {#if view.in_hand_kwh > 0}
      <p class="in-hand">{n0(view.in_hand_kwh)} kWh in hand, not loaded</p>
    {/if}

    <div bind:this={sheetHost}>
      {#if sheet}
        {#key sheetKey}
          {#if sheet.type === 'entry'}
            <MeterEntryForm kind={sheet.kind} entry={sheet.entry ?? null} voucher={sheet.voucher ?? null} onclose={close} />
          {:else}
            <MeterVoucherForm voucher={sheet.voucher ?? null} onclose={close} />
          {/if}
        {/key}
      {/if}
    </div>

    {#if view.series.length && win}
      <MeterBalanceChart {view} window={win} />
    {/if}

    {#if view.intervals.length}
      <MeterUsageChart intervals={view.intervals} factor={view.factor} />
    {/if}

    <MeterLists
      entries={view.entries}
      vouchers={view.vouchers}
      {admin}
      onedit={(e) => open({ type: 'entry', kind: e.kind, entry: e })}
      onload={(v) => open({ type: 'entry', kind: 'topup', voucher: { id: v.id, kwh: v.kwh } })}
      oneditvoucher={(v) => open({ type: 'voucher', voucher: v })}
    />
  </section>
{:else if meterStore.failed && !view}
  <section class="meter panel" id="meter" aria-labelledby="meter-h">
    <h2 id="meter-h">Prepaid meter</h2>
    <p class="start">Could not load the meter. <button type="button" class="link" onclick={() => meterStore.reload()}>Retry</button></p>
  </section>
{/if}

<style>
  .meter {
    min-width: 0;
    border-radius: 16px;
    padding: 16px 16px 18px;
    scroll-margin-top: 12px;
  }
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px 12px;
  }
  h2 {
    margin: 0;
    font-size: 0.9375rem;
    font-weight: 600;
  }
  .add {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .banner {
    margin: 12px 0 0;
    padding: 8px 10px;
    border-radius: 8px;
    font-size: 0.8125rem;
    color: #fca5a5;
    background: rgb(239 68 68 / 0.1);
    border: 1px solid rgb(239 68 68 / 0.35);
  }
  .summary {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 6px 18px;
    margin-top: 12px;
  }
  .big {
    font-size: 1.5rem;
    font-weight: 700;
    letter-spacing: -0.02em;
  }
  .range {
    font-size: 0.875rem;
    font-weight: 500;
    color: var(--muted);
  }
  .fact {
    font-size: 0.875rem;
    color: var(--muted);
  }
  .fact b {
    color: var(--text);
    font-weight: 600;
  }
  .start,
  .in-hand {
    margin: 10px 0 0;
    font-size: 0.875rem;
    color: var(--muted);
  }
  .in-hand {
    color: var(--grid);
  }
  .prompt {
    color: var(--pv);
  }
  .link {
    font: inherit;
    color: var(--text);
    background: none;
    border: 0;
    padding: 0;
    text-decoration: underline;
    cursor: pointer;
  }

  /* shared by the forms and lists inside the panel */
  .meter :global(button),
  .meter :global(select) {
    font: inherit;
    font-size: 0.8125rem;
    color: var(--text);
    background: var(--panel-2);
    border: 1px solid var(--line-strong);
    border-radius: 8px;
    padding: 7px 12px;
    cursor: pointer;
  }
  .meter :global(button:disabled),
  .meter :global(select:disabled) {
    opacity: 0.5;
    cursor: default;
  }
  .meter :global(button.primary) {
    background: var(--grid);
    border-color: var(--grid);
    color: #06121f;
    font-weight: 600;
  }
  .meter :global(button:focus-visible),
  .meter :global(input:focus-visible),
  .meter :global(select:focus-visible),
  .meter :global(summary:focus-visible) {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }
  .meter :global(.sheet) {
    display: grid;
    gap: 12px;
    margin-top: 14px;
    padding: 14px;
    border-radius: 12px;
    background: var(--panel-2);
    border: 1px solid var(--line-strong);
  }
  .meter :global(.sheet h3) {
    margin: 0;
    font-size: 0.875rem;
    font-weight: 600;
  }
  .meter :global(.sheet .split) {
    display: grid;
    gap: 14px;
    align-items: start;
  }
  @media (min-width: 700px) {
    .meter :global(.sheet .split) {
      grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    }
  }
  .meter :global(.sheet .fields) {
    display: grid;
    gap: 10px;
    min-width: 0;
  }
  .meter :global(.sheet .pair) {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
  }
  .meter :global(.sheet label) {
    display: grid;
    gap: 4px;
    font-size: 0.75rem;
    color: var(--muted);
  }
  .meter :global(.sheet input) {
    font: inherit;
    font-size: 1rem;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--line-strong);
    border-radius: 8px;
    padding: 8px 10px;
    min-width: 0;
    width: 100%;
    color-scheme: dark;
  }
  .meter :global(.sheet .seg) {
    display: inline-flex;
    justify-self: start;
    padding: 3px;
    gap: 2px;
    border-radius: 10px;
    background: var(--bg);
    border: 1px solid var(--line);
  }
  .meter :global(.sheet .seg button) {
    border: 0;
    background: none;
    color: var(--muted);
    padding: 5px 14px;
  }
  .meter :global(.sheet .seg button[aria-pressed='true']) {
    color: var(--text);
    background: var(--panel-2);
    box-shadow: inset 0 0 0 1px var(--line-strong);
  }
  .meter :global(.sheet .tag) {
    justify-self: start;
    font-size: 0.6875rem;
    padding: 1px 7px;
    border-radius: 999px;
  }
  .meter :global(.sheet .tag.ok) {
    color: var(--batt);
    border: 1px solid rgb(34 197 94 / 0.4);
  }
  .meter :global(.sheet .tag.warn) {
    color: var(--pv);
    border: 1px solid rgb(245 179 1 / 0.45);
  }
  .meter :global(.sheet .warn-text) {
    margin: 0;
    font-size: 0.875rem;
    color: var(--pv);
  }
  .meter :global(.sheet .err) {
    margin: 0;
    font-size: 0.8125rem;
    color: #fca5a5;
  }
  .meter :global(.sheet .actions) {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
