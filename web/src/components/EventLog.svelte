<script lang="ts">
  import { clock, eventDetail, eventStyle, eventText, groupByDay } from '../lib/eventlog'
  import type { Event } from '../lib/types'

  interface Props {
    events: Event[]
    /** heading text for the range, e.g. "Last 7 days" */
    label: string
    /** nothing fetched yet for this range */
    loading: boolean
    failed: boolean
    now: number
  }
  let { events, label, loading, failed, now }: Props = $props()

  // Day groups only change with the events (and at midnight), not every second.
  const day = $derived(new Date(now).toDateString())
  const groups = $derived.by(() => {
    void day
    return groupByDay(events, Date.now())
  })
</script>

<section class="log panel" aria-labelledby="log-h">
  <h2 id="log-h">Events <span>{label}</span></h2>

  {#if loading}
    <p class="empty">Loading…</p>
  {:else if failed && !events.length}
    <p class="empty bad">Could not load events.</p>
  {:else if !events.length}
    <p class="empty">Nothing logged in this range.</p>
  {:else}
    <div class="body"><div class="scroll">
      {#each groups as g (g.key)}
        <h3>{g.label}</h3>
        <ol>
          {#each g.items as e (e.id ?? `${e.ts_ms}-${e.kind}`)}
            {@const st = eventStyle(e.kind)}
            {@const detail = eventDetail(e)}
            <li class={[st.tone, detail && 'tall']}>
              <time class="mono" datetime={new Date(e.ts_ms).toISOString()}>{clock(e.ts_ms)}</time>
              <span class="icon" aria-hidden="true">
                <svg viewBox="0 0 24 24">
                  {#if st.icon === 'grid'}
                    <path d="M13 3 5.5 13.5H11L10 21l7.5-10.5H12z" />
                  {:else if st.icon === 'battery'}
                    <rect x="3" y="7" width="16" height="10" rx="2" /><path d="M22 10.5v3" />
                    <path class="level" d="M6.5 10v4" />
                  {:else if st.icon === 'fault'}
                    <path d="M12 4 2.8 19.5h18.4z" /><path d="M12 10v4.5M12 17v.01" />
                  {:else if st.icon === 'summary'}
                    <rect x="4" y="5" width="16" height="15" rx="2" /><path d="M4 10h16M8 3v4M16 3v4" />
                  {:else if st.icon === 'meter'}
                    <rect x="5" y="3" width="14" height="18" rx="2" /><path d="M8 8h8M9 13h.01M12 13h.01M15 13h.01M9 17h.01M12 17h.01M15 17h.01" />
                  {:else}
                    <path d="M12 13v8M8.5 9.5a5 5 0 0 1 7 0M5.5 6.5a9.2 9.2 0 0 1 13 0" /><circle cx="12" cy="13" r="1" />
                  {/if}
                </svg>
              </span>
              <span class="msg">
                {eventText(e.message)}
                {#if detail}<span class="detail">{detail}</span>{/if}
              </span>
            </li>
          {/each}
        </ol>
      {/each}
    </div></div>
  {/if}
</section>

<style>
  .log {
    border-radius: 16px;
    padding: 16px 6px 8px 16px;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }
  h2 {
    margin: 0 10px 8px 0;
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
  .body {
    position: relative;
    flex: 1;
  }
  .scroll {
    max-height: 420px;
    overflow-y: auto;
    padding-right: 10px;
    scrollbar-width: thin;
    scrollbar-color: var(--line-strong) transparent;
  }
  /* Beside the chart, fill its height and scroll rather than set the row height. */
  @media (min-width: 1100px) {
    .log { align-self: stretch; }
    .body { min-height: 200px; }
    .scroll {
      position: absolute;
      inset: 0;
      max-height: none;
    }
  }
  h3 {
    position: sticky;
    top: 0;
    z-index: 1;
    margin: 0;
    padding: 10px 0 6px;
    font-size: 0.75rem;
    font-weight: 600;
    color: var(--muted);
    background: var(--panel);
  }
  ol {
    list-style: none;
    margin: 0;
    padding: 0;
    position: relative;
  }
  /* a thin rail joining the icons, like a timeline */
  ol::before {
    content: '';
    position: absolute;
    left: calc(5ch + 12px + 11px);
    top: 14px;
    bottom: 14px;
    width: 1px;
    background: var(--line);
  }
  li {
    position: relative;
    display: grid;
    grid-template-columns: 5ch 22px minmax(0, 1fr);
    align-items: center;
    gap: 12px;
    padding: 6px 0;
    font-size: 0.875rem;
  }
  /* With a detail block, line the time and icon up with the title, not the middle. */
  li.tall {
    align-items: start;
  }
  li.tall time {
    padding-top: 2px;
  }
  li.tall .msg {
    padding-top: 1px;
  }
  time {
    font-size: 0.8125rem;
    color: var(--muted);
  }
  .icon {
    display: grid;
    place-items: center;
    width: 22px;
    height: 22px;
    border-radius: 50%;
    color: var(--c);
    background: color-mix(in srgb, var(--c) 16%, var(--panel));
    box-shadow: 0 0 0 1px color-mix(in srgb, var(--c) 40%, transparent);
  }
  svg {
    width: 13px;
    height: 13px;
    fill: none;
    stroke: currentColor;
    stroke-width: 2.2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .level {
    stroke-width: 3;
  }
  .bad { --c: var(--bad); }
  .good { --c: var(--batt); }
  .warn { --c: var(--pv); }
  .bad .msg {
    color: #fecaca;
  }
  .msg {
    line-height: 1.35;
    min-width: 0;
  }
  /* data.text: muted, under the title; keeps the summary's line breaks */
  .detail {
    display: block;
    margin-top: 2px;
    font-size: 0.8125rem;
    line-height: 1.4;
    color: var(--muted);
    white-space: pre-line;
    overflow-wrap: anywhere;
  }
  .empty {
    margin: 8px 10px 16px 0;
    font-size: 0.875rem;
    color: var(--muted);
  }
  .empty.bad {
    color: #fca5a5;
  }
</style>
