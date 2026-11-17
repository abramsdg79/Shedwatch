<script lang="ts">
  import type { Snippet } from 'svelte'
  import { hms, type Comms } from '../lib/outage'

  interface Props {
    name: string
    /** null while there is no reading to say either way */
    gridConnected: boolean | null
    /** server ms the current outage began, when the grid is down */
    downSince: number | null
    comms: Comms
    stale: boolean
    now: number
    /** navigation shown at the end of the bar (its own row on narrow screens) */
    nav?: Snippet
  }
  let { name, gridConnected, downSince, comms, stale, now, nav }: Props = $props()

  // Announced only when it changes, not every second.
  const announce = $derived(
    stale
      ? 'Data stale'
      : gridConnected === true
        ? 'Grid connected'
        : gridConnected === false
          ? 'Grid down'
          : 'Grid status unknown',
  )
</script>

<header class="bar">
  <div class="brand">
    <svg class="mark" viewBox="0 0 32 32" aria-hidden="true">
      <circle cx="16" cy="16" r="6.5" />
      <path d="M16 2.5v3M16 26.5v3M2.5 16h3M26.5 16h3M6.5 6.5l2.1 2.1M23.4 23.4l2.1 2.1M6.5 25.5l2.1-2.1M23.4 8.6l2.1-2.1" />
    </svg>
    <h1>{name}</h1>
  </div>

  <div class="state">
    {#if gridConnected === true}
      <span class="pill ok"><span class="dot"></span>Grid connected</span>
    {:else if gridConnected === false}
      <span class="pill down">
        <span class="dot"></span>Grid DOWN
        {#if downSince !== null}<span class="sep" aria-hidden="true">·</span><span class="mono timer" aria-hidden="true">{hms(now - downSince)}</span>{/if}
      </span>
    {:else}
      <span class="pill unknown"><span class="dot"></span>Grid status unknown</span>
    {/if}
    {#if comms.state === 'stale'}
      <span class="pill warn">
        <svg class="warn-icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M8 1.8 15 14H1z" /><path d="M8 6.2v3.6M8 11.6v.1" /></svg>
        <span class="mono">{comms.text}</span>
      </span>
    {:else if comms.state === 'live'}
      <span class="live" title={comms.title}><span class="live-dot"></span>{comms.text}</span>
    {:else}
      <span class="live waiting">{comms.text}</span>
    {/if}
  </div>
  {#if nav}<div class="nav">{@render nav()}</div>{/if}
  <span class="sr-only" role="status">{announce}</span>
</header>

<style>
  .bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 12px 16px;
    padding: 4px 0 20px;
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .mark {
    width: 26px;
    height: 26px;
    fill: none;
    stroke: var(--pv);
    stroke-width: 2.6;
    stroke-linecap: round;
  }
  h1 {
    margin: 0;
    font-size: 1.125rem;
    font-weight: 650;
    letter-spacing: -0.01em;
  }
  .nav {
    margin-left: auto;
  }
  @media (max-width: 719px) {
    .nav {
      flex-basis: 100%;
      margin-left: 0;
    }
  }
  .state {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px 14px;
  }
  .pill {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    height: 30px;
    padding: 0 12px;
    border-radius: 999px;
    font-size: 0.8125rem;
    font-weight: 550;
    border: 1px solid;
  }
  .dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: currentColor;
  }
  .ok {
    color: var(--batt);
    background: rgb(34 197 94 / 0.1);
    border-color: rgb(34 197 94 / 0.3);
  }
  .down {
    color: #fca5a5;
    background: rgb(239 68 68 / 0.16);
    border-color: rgb(239 68 68 / 0.55);
  }
  .down .dot {
    background: var(--bad);
    box-shadow: 0 0 0 0 rgb(239 68 68 / 0.6);
    animation: beacon 1.6s ease-out infinite;
  }
  .sep {
    margin: 0 -2px;
    opacity: 0.7;
  }
  .timer {
    color: var(--text);
    font-weight: 700;
  }
  .unknown {
    color: var(--muted);
    border-color: var(--line);
  }
  .live {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 0.75rem;
    color: var(--muted);
  }
  .live.waiting {
    color: var(--faint);
  }
  .live-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--batt);
    box-shadow: 0 0 0 0 rgb(34 197 94 / 0.5);
    animation: live 2s ease-out infinite;
  }
  @keyframes live {
    to { box-shadow: 0 0 0 5px rgb(34 197 94 / 0); }
  }
  .warn {
    color: #fcd34d;
    background: rgb(245 158 11 / 0.12);
    border-color: rgb(245 158 11 / 0.45);
    font-size: 0.75rem;
  }
  .warn-icon {
    width: 14px;
    height: 14px;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.6;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  @keyframes beacon {
    to { box-shadow: 0 0 0 7px rgb(239 68 68 / 0); }
  }
  @media (prefers-reduced-motion: reduce) {
    .down .dot,
    .live-dot { animation: none; }
  }
</style>
