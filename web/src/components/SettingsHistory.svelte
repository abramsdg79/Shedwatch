<script lang="ts">
  import { onMount } from 'svelte'
  import { dayEdges, isoDate } from '../lib/analysis'
  import { api } from '../lib/api'
  import { clock } from '../lib/runtime'
  import { diffSettings, nightAfter } from '../lib/settingsDiff'
  import type { EnergyAnalysis, SettingsSnapshot } from '../lib/types'

  const DAY_MS = 86_400_000
  /** how far back the list goes */
  const WINDOW_DAYS = 90
  /** nights before the earliest change, for its "before" average (7 plus slack) */
  const LEAD_DAYS = 9

  let rows = $state.raw<SettingsSnapshot[] | null>(null)
  let energy = $state.raw<EnergyAnalysis | null>(null)
  /** the history itself could not be loaded: nothing to list */
  let failed = $state(false)
  /** only the nights for "Night after" could not be loaded: the list still shows */
  let energyFailed = $state(false)
  let from = $state(0)

  async function load() {
    const now = Date.now()
    from = now - WINDOW_DAYS * DAY_MS
    let r: SettingsSnapshot[]
    try {
      r = await api.settingsHistory(from, now)
    } catch (err) {
      console.warn('could not load the settings history', err)
      failed = true
      return
    }
    rows = r
    const firstChange = r.length > 1 ? r[1].ts_ms : null
    if (firstChange === null) return
    try {
      const edges = dayEdges({ key: 'custom', from: isoDate(firstChange - LEAD_DAYS * DAY_MS), to: isoDate(now) }, now)
      energy = await api.energy(edges)
    } catch (err) {
      console.warn('could not load the nights after the settings changes', err)
      energyFailed = true
    }
  }

  onMount(() => {
    load()
  })

  // newest first; each row against the one before it (the first is the baseline)
  const changes = $derived(
    (rows ?? [])
      .slice(1)
      .map((r, i) => ({ ts: r.ts_ms, lines: diffSettings(rows![i].settings, r.settings) }))
      .filter((c) => c.lines.length)
      .reverse(),
  )

  const date = (ms: number) =>
    new Date(ms).toLocaleDateString(undefined, { weekday: 'short', day: 'numeric', month: 'short' })
  const kwh = (v: number) => `${v.toFixed(1)} kWh`
  const soc = (v: number | null) => (v === null ? '—' : `${Math.round(v)}%`)
</script>

<section class="hist panel" aria-labelledby="hist-h">
  <h2 id="hist-h">Settings changes <span>last {WINDOW_DAYS} days</span></h2>

  {#if failed}
    <p class="muted">Could not load the settings history.</p>
  {:else if !rows}
    <p class="muted">Loading…</p>
  {:else if !rows.length}
    <p class="muted">No settings recorded yet. Changes made on the inverter will appear here.</p>
  {:else if !changes.length}
    <p class="muted">
      {#if rows[0].ts_ms >= from}
        Recording since {date(rows[0].ts_ms)}. Changes made on the inverter will appear here.
      {:else}
        No changes in the last {WINDOW_DAYS} days.
      {/if}
    </p>
  {:else}
    <ol>
      {#each changes as c (c.ts)}
        {@const n = energy ? nightAfter(c.ts, energy.nights) : null}
        <li>
          <p class="when"><b>{date(c.ts)}</b> <span class="mono">{clock(c.ts)}</span></p>
          <ul class="lines">
            {#each c.lines as line (line)}
              <li>{line}</li>
            {/each}
          </ul>
          <div class="after">
            <span class="k">Night after</span>
            {#if energyFailed}
              <span class="muted">Could not load</span>
            {:else if !energy}
              <span class="muted">Loading…</span>
            {:else if !n}
              <span class="muted">No night has started since</span>
            {:else}
              <span>
                {date(n.night.start * 1000)}: lowest SoC <b>{soc(n.socMin)}</b> · grid at night <b>{kwh(n.gridKwh)}</b>
              </span>
              {#if n.before}
                <span class="before">
                  before (avg of up to 7 nights): {soc(n.before.socMin)} · {kwh(n.before.gridKwh)}
                </span>
              {/if}
            {/if}
          </div>
        </li>
      {/each}
    </ol>
    <p class="foot">
      Night after: from the evening (when solar stops covering the home) to the next morning. Lowest SoC and grid
      import are over that night; "before" is the average of up to 7 nights that had ended by the change.
    </p>
  {/if}
</section>

<style>
  .hist {
    border-radius: 16px;
    padding: 14px 16px;
    min-width: 0;
  }
  h2 {
    margin: 0 0 10px;
    font-size: 0.9375rem;
    font-weight: 600;
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 2px 10px;
  }
  h2 span {
    font-weight: 400;
    font-size: 0.8125rem;
    color: var(--muted);
  }
  .muted {
    margin: 0;
    font-size: 0.875rem;
    color: var(--muted);
  }
  ol {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  ol > li {
    padding: 10px 0;
    border-bottom: 1px solid var(--line);
    min-width: 0;
  }
  ol > li:first-child {
    padding-top: 0;
  }
  ol > li:last-child {
    border-bottom: 0;
  }
  .when {
    margin: 0 0 4px;
    font-size: 0.875rem;
  }
  .when b {
    font-weight: 600;
  }
  .when .mono {
    color: var(--muted);
    margin-left: 6px;
  }
  .lines {
    margin: 0 0 6px;
    padding-left: 18px;
    font-size: 0.8125rem;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .after {
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: 0.8125rem;
    padding: 6px 10px;
    border-radius: 10px;
    background: var(--panel-2);
  }
  .after .k {
    font-size: 0.75rem;
    color: var(--muted);
  }
  .after b {
    font-weight: 600;
    white-space: nowrap;
  }
  .after .muted {
    font-size: 0.8125rem;
  }
  .before {
    color: var(--muted);
  }
  .foot {
    margin: 10px 0 0;
    font-size: 0.75rem;
    line-height: 1.45;
    color: var(--muted);
  }
</style>
