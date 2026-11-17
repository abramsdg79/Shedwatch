<script lang="ts">
  import { formatHash, TABS, type Tab } from '../lib/route'

  interface Props {
    active: Tab
  }
  let { active }: Props = $props()
</script>

<nav class="tabs" aria-label="Sections">
  {#each TABS as t (t.key)}
    <a href={formatHash({ tab: t.key, metric: 'balance' })} aria-current={active === t.key ? 'page' : undefined}>{t.label}</a>
  {/each}
</nav>

<style>
  /* same look as the Timeline's range tabs */
  .tabs {
    display: inline-flex;
    padding: 3px;
    gap: 2px;
    border-radius: 10px;
    background: var(--bg);
    border: 1px solid var(--line);
  }
  a {
    font-size: 0.8125rem;
    font-weight: 550;
    color: var(--muted);
    text-decoration: none;
    text-align: center;
    border-radius: 7px;
    padding: 5px 13px;
    transition: color 0.15s, background-color 0.15s;
  }
  a:hover {
    color: var(--text);
  }
  a:focus-visible {
    outline: 2px solid var(--grid);
    outline-offset: 1px;
  }
  a[aria-current='page'] {
    color: var(--text);
    background: var(--panel-2);
    box-shadow: inset 0 0 0 1px var(--line-strong);
  }
  @media (max-width: 719px) {
    .tabs { display: flex; width: 100%; }
    a { flex: 1; padding: 7px 0; }
  }
</style>
