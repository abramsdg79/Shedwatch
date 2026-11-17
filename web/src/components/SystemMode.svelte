<script lang="ts">
  import { ago } from '../lib/format'
  import { AUX_PORT, LOAD_LIMIT, activeSlot, minutes, slotLength } from '../lib/tou'
  import type { SettingsSnapshot } from '../lib/types'

  interface Props {
    snapshot: SettingsSnapshot | null
    /** the first fetch has not finished */
    loading: boolean
    now: number
  }
  let { snapshot, loading, now }: Props = $props()

  const s = $derived(snapshot?.settings ?? null)
  const nowMin = $derived.by(() => {
    const d = new Date(now)
    return d.getHours() * 60 + d.getMinutes()
  })
  const active = $derived(s && s.use_timer ? activeSlot(s.slots, nowMin) : null)

  // The 24 h strip: each slot as one or two pieces (split at midnight).
  const pieces = $derived.by(() => {
    if (!s) return []
    return s.slots.flatMap((x, i) => {
      const a = minutes(x.start)
      const len = slotLength(x)
      const first = Math.min(len, 1440 - a)
      const out = [{ i, from: a, len: first }]
      if (len > first) out.push({ i, from: 0, len: len - first })
      return out
    })
  })
  const pct = (m: number) => `${(m / 1440) * 100}%`

  const facts = $derived(
    s
      ? [
          { k: 'Work mode', v: LOAD_LIMIT[s.load_limit] ?? `Unknown (${s.load_limit})` },
          { k: 'Solar export', v: s.solar_export ? `On, up to ${s.max_sell_w} W` : 'Off' },
          { k: 'Priority', v: s.priority_load ? 'Load first' : 'Battery first' },
          { k: 'Time of use', v: s.use_timer ? 'On (slots below apply)' : 'Off (slots below are ignored)' },
          { k: 'Battery', v: `shutdown ${s.battery_shutdown_soc}% · low ${s.battery_low_soc}% · restart ${s.battery_restart_soc}%` },
          { k: 'Grid charging', v: s.grid_charge_enabled ? `Allowed, ${s.grid_charge_current_a} A` : 'Off' },
          { k: 'AUX port', v: AUX_PORT[s.aux_port] ?? `Unknown (${s.aux_port})` },
        ]
      : [],
  )
</script>

<section class="mode panel" aria-labelledby="mode-h">
  <header>
    <h2 id="mode-h">System mode <span>read-only{snapshot ? ` · read from the inverter ${ago(now - snapshot.ts_ms)}` : ''}</span></h2>
  </header>

  {#if !s}
    <p class="empty">{loading ? 'Loading…' : 'Not read from the inverter yet. Settings are read once a minute while it is answering.'}</p>
  {:else}
    <dl class="facts">
      {#each facts as f (f.k)}
        <div><dt>{f.k}</dt><dd>{f.v}</dd></div>
      {/each}
    </dl>

    <div class="strip" class:off={!s.use_timer} role="img" aria-label="Time of use over 24 hours">
      {#each pieces as p, k (k)}
        {@const x = s.slots[p.i]}
        <div
          class="piece"
          class:now={active === p.i}
          style:left={pct(p.from)}
          style:width={pct(p.len)}
          style:--fill="{x.soc}%"
          title="Slot {p.i + 1}: {x.start}–{x.end}, SoC {x.soc}%{x.grid_charge ? ', grid charge' : ''}{x.gen_charge ? ', gen charge' : ''}"
        >
          <span class="lvl"></span>
          <span class="txt mono">{x.soc}%{#if x.grid_charge}<i class="g">G</i>{/if}{#if x.gen_charge}<i class="n">Gen</i>{/if}</span>
        </div>
      {/each}
      <div class="marker" style:left={pct(nowMin)} aria-hidden="true"></div>
    </div>
    <div class="hours" aria-hidden="true">
      {#each [0, 3, 6, 9, 12, 15, 18, 21, 24] as h (h)}<span style:left={pct(h * 60)}>{String(h).padStart(2, '0')}</span>{/each}
    </div>

    <div class="table-wrap">
      <table>
        <thead>
          <tr><th>Slot</th><th>Time</th><th>Power</th><th>Battery SoC</th><th>Grid charge</th><th>Gen charge</th></tr>
        </thead>
        <tbody>
          {#each s.slots as x, i (i)}
            <tr class:now={active === i}>
              <td>{i + 1}{#if active === i}<span class="badge">now</span>{/if}</td>
              <td class="mono">{x.start} – {x.end}</td>
              <td class="mono">{x.power_w} W</td>
              <td class="mono">{x.soc}%</td>
              <td>{x.grid_charge ? 'Yes' : '–'}</td>
              <td>{x.gen_charge ? 'Yes' : '–'}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    <p class="note">
      In each slot the battery is not discharged below its SoC; where grid or gen charge is ticked it is charged back up to it.
      To change these, use the inverter's screen or app; this page only reads them.
    </p>

    <details>
      <summary>Raw registers 217–280</summary>
      <p class="mono raw">{s.raw.map((v, i) => `${217 + i}=${v}`).join('  ')}</p>
    </details>
  {/if}
</section>

<style>
  .mode {
    border-radius: 16px;
    padding: 16px;
    min-width: 0;
  }
  h2 {
    margin: 0;
    font-size: 0.9375rem;
    font-weight: 600;
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: 4px 10px;
  }
  h2 span {
    font-weight: 400;
    font-size: 0.8125rem;
    color: var(--muted);
  }
  .empty {
    margin: 12px 0 0;
    font-size: 0.875rem;
    color: var(--muted);
  }
  .facts {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
    gap: 8px 16px;
    margin: 14px 0 16px;
  }
  .facts div {
    display: grid;
    gap: 2px;
  }
  dt {
    font-size: 0.75rem;
    color: var(--muted);
  }
  dd {
    margin: 0;
    font-size: 0.8125rem;
  }

  .strip {
    position: relative;
    height: 44px;
    border-radius: 10px;
    background: var(--bg);
    border: 1px solid var(--line);
    overflow: hidden;
  }
  .strip.off {
    opacity: 0.45;
  }
  .piece {
    position: absolute;
    top: 0;
    bottom: 0;
    border-right: 1px solid var(--line-strong);
    overflow: hidden;
  }
  .lvl {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    height: var(--fill);
    background: rgb(34 197 94 / 0.22);
    border-top: 2px solid rgb(34 197 94 / 0.7);
  }
  .piece.now .lvl {
    background: rgb(34 197 94 / 0.38);
  }
  .txt {
    position: absolute;
    left: 6px;
    top: 5px;
    font-size: 0.6875rem;
    white-space: nowrap;
    color: var(--text);
  }
  .txt i {
    font-style: normal;
    font-weight: 700;
    margin-left: 4px;
    padding: 0 3px;
    border-radius: 3px;
  }
  .g {
    color: var(--bg);
    background: var(--grid);
  }
  .n {
    color: var(--bg);
    background: #f59e0b;
  }
  .marker {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 2px;
    margin-left: -1px;
    background: var(--text);
  }
  .hours {
    position: relative;
    height: 18px;
    margin: 2px 0 10px;
    font-size: 0.6875rem;
    color: var(--faint);
  }
  .hours span {
    position: absolute;
    transform: translateX(-50%);
    top: 2px;
  }
  .hours span:first-child {
    transform: none;
  }
  .hours span:last-child {
    transform: translateX(-100%);
  }

  .table-wrap {
    overflow-x: auto;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 0.8125rem;
  }
  th {
    text-align: left;
    font-weight: 500;
    font-size: 0.75rem;
    color: var(--muted);
    padding: 6px 8px;
    border-bottom: 1px solid var(--line);
    white-space: nowrap;
  }
  td {
    padding: 6px 8px;
    border-bottom: 1px solid var(--line);
    white-space: nowrap;
  }
  tr.now td {
    background: var(--panel-2);
  }
  .badge {
    margin-left: 6px;
    font-size: 0.6875rem;
    font-weight: 600;
    color: var(--batt);
    border: 1px solid var(--batt);
    border-radius: 999px;
    padding: 0 6px;
  }
  .note {
    margin: 10px 0 0;
    font-size: 0.75rem;
    line-height: 1.5;
    color: var(--muted);
  }
  details {
    margin-top: 10px;
    font-size: 0.75rem;
    color: var(--faint);
  }
  summary {
    cursor: pointer;
  }
  .raw {
    word-break: break-word;
    line-height: 1.6;
  }
</style>
