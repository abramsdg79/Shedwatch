<script lang="ts">
  import { costView, tariffOn } from '../lib/cost'
  import { isoDate } from '../lib/analysis'
  import { energyData, rangeText } from '../lib/energyData.svelte'

  const days = $derived(energyData.days)
  const tariffs = $derived(energyData.data?.tariffs ?? [])
  // the 5 min refresh re-evaluates this, so "today" stays current
  const view = $derived(costView(energyData.leadDays, days, tariffs, Date.now()))

  const importKwh = $derived(days.reduce((a, d) => a + d.totals.import, 0))
  const loadKwh = $derived(days.reduce((a, d) => a + d.totals.load, 0))

  const rand = (v: number | null) => {
    if (v === null) return '—'
    const a = Math.abs(v)
    return `${v < 0 ? '−' : ''}R${a >= 1000 ? Math.round(a).toLocaleString('en-ZA') : a.toFixed(2)}`
  }
  const kwh = (v: number) => `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} kWh`
  const plural = (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}`
  // the fixed rate in force on the range's last day, incl. VAT
  const fixedRate = $derived.by(() => {
    const t = days.length ? tariffOn(tariffs, isoDate(days[days.length - 1].start * 1000)) : null
    if (!t) return ''
    const parts = []
    if (t.fixed_monthly > 0) parts.push(`${rand(t.fixed_monthly * (1 + t.vat))}/month`)
    if (t.fixed_daily > 0) parts.push(`${rand(t.fixed_daily * (1 + t.vat))}/day`)
    return parts.join(' + ')
  })
  const monthName = $derived(days.length ? new Date(days[days.length - 1].start * 1000).toLocaleDateString(undefined, { month: 'long' }) : '')
</script>

<section class="cost panel" aria-labelledby="cost-h">
  <h2 id="cost-h">Cost <span>{rangeText(energyData.range)}</span></h2>

  {#if view}
    <div class="tiles">
      <div class="tile">
        <span class="t-label">Grid energy</span>
        <span class="big mono">{rand(view.grid)}</span>
        <span class="t-sub">{kwh(importKwh)} imported</span>
      </div>
      <div class="tile">
        <span class="t-label">Fixed charges</span>
        <span class="big mono">{rand(view.fixed)}</span>
        <span class="t-sub">{fixedRate ? `${fixedRate}, ` : ''}for the {plural(view.fixedDays, 'day')} recorded; same with or without solar</span>
      </div>
      <div class="tile">
        <span class="t-label">Without solar and battery</span>
        <span class="big mono">{rand(view.without)}</span>
        <span class="t-sub">{kwh(loadKwh)} the home used</span>
      </div>
      <div class="tile">
        <span class="t-label">Saved</span>
        <span class="big mono" class:good={(view.saved ?? 0) > 0}>{rand(view.saved)}</span>
        <span class="t-sub">energy only</span>
      </div>
    </div>
    {#if view.unpriced > 0}
      <p class="muted">{view.unpriced} day{view.unpriced === 1 ? '' : 's'} before the first tariff's date {view.unpriced === 1 ? 'is' : 'are'} not priced.</p>
    {/if}
    {#if view.month}
      <p class="month">
        <b>This month</b> ({monthName}): <span class="mono">{rand(view.month.mtd)}</span> for {kwh(view.month.mtdKwh)} so far
        + <span class="mono">{rand(view.month.fixedMtd)}</span> fixed for the days recorded ·
        estimate for the whole month <span class="mono">{view.month.projection === null ? '—' : `≈ ${rand(view.month.projection)}`}</span> + <span class="mono">{rand(view.month.fixedMonth)}</span> fixed,
        from the daily average over the {view.month.elapsedDays.toFixed(1)} days since recording began this month{view.month.elapsedDays < 7 ? ', so a rough estimate for now' : ''}.
      </p>
    {/if}
    <p class="fine">Priced as used; your token cost depends on when you buy. Only what passes through the inverter is counted. Includes VAT.</p>
  {:else}
    <div class="tiles">
      <div class="tile">
        <span class="t-label">Grid import</span>
        <span class="big mono">{kwh(importKwh)}</span>
      </div>
      <div class="tile">
        <span class="t-label">The home used</span>
        <span class="big mono">{kwh(loadKwh)}</span>
      </div>
      <div class="tile">
        <span class="t-label">Not from the grid</span>
        <span class="big mono">{kwh(Math.max(0, loadKwh - importKwh))}</span>
      </div>
    </div>
    <p class="muted">Add a <code>[[tariff]]</code> to config.toml to see rand.</p>
    <p class="fine">Only what passes through the inverter is counted.</p>
  {/if}
</section>

<style>
  .cost {
    min-width: 0;
    border-radius: 16px;
    padding: 16px 16px 18px;
  }
  h2 {
    margin: 0 0 10px;
    font-size: 0.9375rem;
    font-weight: 600;
    display: flex;
    align-items: baseline;
    gap: 10px;
  }
  h2 span {
    font-weight: 400;
    font-size: 0.8125rem;
    color: var(--muted);
  }
  .tiles {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
  }
  @media (min-width: 900px) {
    .tiles {
      grid-template-columns: repeat(4, minmax(0, 1fr));
    }
  }
  .tile {
    display: grid;
    gap: 4px;
    align-content: start;
    padding: 10px 12px;
    border-radius: 10px;
    border: 1px solid var(--line);
    min-width: 0;
  }
  .t-label {
    font-size: 0.75rem;
    color: var(--muted);
  }
  .t-sub {
    font-size: 0.6875rem;
    color: var(--faint);
  }
  .big {
    font-size: 1.375rem;
    font-weight: 700;
    letter-spacing: -0.02em;
    overflow-wrap: anywhere;
  }
  .big.good {
    color: var(--pv);
  }
  p {
    margin: 10px 0 0;
    font-size: 0.875rem;
    line-height: 1.5;
  }
  .month {
    color: var(--muted);
  }
  .month b,
  .month .mono {
    color: var(--text);
  }
  .muted {
    color: var(--muted);
  }
  .fine {
    margin-top: 8px;
    font-size: 0.75rem;
    color: var(--faint);
  }
</style>
