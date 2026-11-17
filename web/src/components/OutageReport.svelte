<script lang="ts">
  import { batteryStore } from '../lib/battery.svelte'
  import { energyData, rangeText } from '../lib/energyData.svelte'
  import { byHour, outageSummary, wouldLast } from '../lib/outages'
  import { clock, duration } from '../lib/runtime'

  const data = $derived(energyData.data)
  // newest first
  const outages = $derived([...(data?.outages ?? [])].sort((a, b) => b.start - a.start))
  const summary = $derived(outageSummary(outages))
  const hours = $derived(byHour(outages))
  const peak = $derived(Math.max(0, ...hours))
  const anyPartial = $derived(outages.some((o) => !o.complete))

  const startSoc = $derived(batteryStore.inputs.start)
  const floor = $derived(batteryStore.resolved.floor)
  const capacity = $derived(batteryStore.resolved.capacityKwh)

  const len = (m: number) => (m < 1 ? '< 1 min' : duration(m))
  const day = (ts: number) => new Date(ts * 1000).toLocaleDateString(undefined, { day: 'numeric', month: 'short' })
  const pad = (h: number) => String(h).padStart(2, '0')
</script>

<section class="outages panel" aria-labelledby="out-h">
  <h2 id="out-h">Grid outages <span>{rangeText(energyData.range)}</span></h2>
  {#if !data}
    <p class="muted">{energyData.failed ? 'Could not load the outages.' : 'Loading…'}</p>
  {:else if !outages.length}
    <p class="muted">No outages in this range</p>
  {:else}
    <p class="summary">
      <b>{summary.count}</b> outage{summary.count === 1 ? '' : 's'} · <b>{len(summary.totalMin)}</b> in total ·
      longest <b>{len(summary.longestMin)}</b> · average <b>{len(summary.avgMin)}</b>
    </p>

    <figure class="strip">
      <svg viewBox="0 0 240 22" preserveAspectRatio="none" role="img" aria-label="Minutes of outage by hour of day">
        {#each hours as m, h (h)}
          <rect
            x={h * 10 + 0.5}
            y="0"
            width="9"
            height="22"
            rx="1.5"
            fill={m > 0 ? '#f59e0b' : 'var(--panel-2)'}
            fill-opacity={m > 0 ? 0.2 + (0.8 * m) / peak : 1}
          >
            <title>{pad(h)}:00–{pad((h + 1) % 24)}:00: {m > 0 ? len(m) : 'none'}</title>
          </rect>
        {/each}
      </svg>
      <div class="ticks" aria-hidden="true"><span>00</span><span>06</span><span>12</span><span>18</span><span>24</span></div>
      <figcaption>When outages happen: minutes of outage in each hour of the day (local time), darker is more.</figcaption>
    </figure>

    <div class="scroll">
      <table>
        <thead>
          <tr>
            <th scope="col">Date</th>
            <th scope="col">Start</th>
            <th scope="col">Length</th>
            <th scope="col">SoC</th>
            <th scope="col">Would {startSoc}% have lasted? <small>estimate</small></th>
          </tr>
        </thead>
        <tbody>
          {#each outages as o (o.start)}
            {@const w = capacity ? wouldLast(o, startSoc, floor, capacity) : null}
            <tr>
              <td>{day(o.start)}</td>
              <td class="mono">{clock(o.start * 1000)}</td>
              <td>{len(o.minutes)}{#if !o.complete}<br /><span class="partial">partial</span>{/if}</td>
              <td class="mono">{o.soc_start ?? '–'}→{o.soc_end ?? '–'}%</td>
              <td class="last">
                {#if !w}
                  —
                {:else if w.ok}
                  <span class="ok">✓</span>
                {:else}
                  <span class="no">✗</span> short {len(w.shortMin)}
                {/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>

    <p class="foot">
      {#if capacity}
        "Would have lasted" is an estimate: ({startSoc} − {floor})% of {capacity.toFixed(1)} kWh against what the battery
        actually gave during each outage; the shortfall is at that outage's average draw. Start SoC is the night planner's
        input above; {floor}% is the shutdown floor.
      {:else}
        Set battery_kwh (under [system] in config.toml, or in the night planner above) to see whether {startSoc}% would
        have lasted.
      {/if}
      {#if anyPartial}
        <span class="partial">partial</span> outages ran into the edge of the range or a gap in the data, so their length
        and energy are lower bounds.
      {/if}
    </p>
  {/if}
</section>

<style>
  .outages {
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
  .summary {
    margin: 0 0 12px;
    font-size: 0.875rem;
    color: var(--muted);
  }
  .summary b {
    color: var(--text);
    font-weight: 600;
  }
  .strip {
    margin: 0 0 14px;
  }
  .strip svg {
    display: block;
    width: 100%;
    height: 22px;
  }
  .ticks {
    display: flex;
    justify-content: space-between;
    font-family: var(--mono);
    font-size: 0.6875rem;
    color: var(--faint);
    margin-top: 3px;
  }
  figcaption {
    font-size: 0.75rem;
    color: var(--muted);
    margin-top: 4px;
  }
  .scroll {
    overflow-x: auto;
    max-width: 100%;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 0.8125rem;
  }
  th {
    text-align: left;
    font-weight: 500;
    color: var(--muted);
    padding: 4px 8px 6px 0;
    border-bottom: 1px solid var(--line);
    vertical-align: bottom;
  }
  th small {
    display: block;
    font-size: 0.6875rem;
    color: var(--faint);
  }
  td {
    padding: 6px 8px 6px 0;
    border-bottom: 1px solid var(--line);
    vertical-align: top;
  }
  td:not(:last-child) {
    white-space: nowrap;
  }
  tr:last-child td {
    border-bottom: 0;
  }
  .partial {
    font-size: 0.6875rem;
    padding: 1px 5px;
    border-radius: 6px;
    color: #fde68a;
    background: rgb(245 158 11 / 0.15);
  }
  .ok {
    color: var(--batt);
    font-weight: 600;
  }
  .no {
    color: var(--bad);
    font-weight: 600;
  }
  .foot {
    margin: 10px 0 0;
    font-size: 0.75rem;
    line-height: 1.45;
    color: var(--muted);
  }
</style>
