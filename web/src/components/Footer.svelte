<script lang="ts">
  import { infoStore } from '../lib/info.svelte'

  const REPO = 'https://github.com/abramsdg79/Shedwatch'
  const version = $derived(infoStore.info?.version)
</script>

<footer>
  <p>
    <span>Shedwatch{#if version}&nbsp;{version}{/if}</span>
    <span class="sep" aria-hidden="true">·</span>
    <span>Created by <a href="https://github.com/abramsdg79" target="_blank" rel="noopener noreferrer">abramsdg79</a></span>
    <span class="sep" aria-hidden="true">·</span>
    <a href={REPO} target="_blank" rel="noopener noreferrer">Source on GitHub</a>
    <span class="sep" aria-hidden="true">·</span>
    <a href="{REPO}/blob/main/LICENSE" target="_blank" rel="noopener noreferrer">MIT licence</a>
  </p>
  <p class="small">Independent project, not affiliated with Sunsynk or Deye. Figures are estimates; see the <a
      href="{REPO}#disclaimer"
      target="_blank"
      rel="noopener noreferrer">disclaimer</a
    >.</p>
</footer>

<style>
  footer {
    margin-top: 28px;
    padding-top: 14px;
    border-top: 1px solid var(--line);
    text-align: center;
    color: var(--faint);
    font-size: 0.75rem;
  }
  p {
    margin: 0;
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 2px 8px;
  }
  .small {
    display: block;
    margin-top: 6px;
    font-size: 0.6875rem;
  }
  a {
    color: var(--muted);
    text-decoration: none;
    border-bottom: 1px solid var(--line-strong);
  }
  a:hover {
    color: var(--text);
  }
  a:focus-visible {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }
</style>
