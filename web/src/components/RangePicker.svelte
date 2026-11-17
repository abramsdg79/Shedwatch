<script lang="ts">
  import { isoDate } from '../lib/analysis'
  import { energyData } from '../lib/energyData.svelte'

  // the custom dates start from the remembered custom range, if any
  const r0 = energyData.range
  let customOpen = $state(false)
  let customFrom = $state(r0.key === 'custom' ? r0.from : isoDate(Date.now() - 13 * 86_400_000))
  let customTo = $state(r0.key === 'custom' ? r0.to : isoDate(Date.now()))
  const customOk = $derived(customFrom !== '' && customTo !== '' && customFrom <= customTo)

  function pick(key: '7d' | '30d' | 'custom') {
    if (key === 'custom') {
      customOpen = true
      return
    }
    customOpen = false
    energyData.setRange({ key })
  }
  function applyCustom(e: SubmitEvent) {
    e.preventDefault()
    if (customOk) energyData.setRange({ key: 'custom', from: customFrom, to: customTo })
  }
  const activeTab = $derived(customOpen ? 'custom' : energyData.range.key)
</script>

<div class="range">
  <div class="bar">
    <div class="tabs" role="group" aria-label="Energy range">
      {#each [['7d', '7 days'], ['30d', '30 days'], ['custom', 'Custom']] as [k, l] (k)}
        <button type="button" aria-pressed={activeTab === k} onclick={() => pick(k as '7d' | '30d' | 'custom')}>{l}</button>
      {/each}
    </div>
  </div>

  {#if customOpen}
    <form class="custom" onsubmit={applyCustom}>
      <label>From <input type="date" bind:value={customFrom} max={customTo} /></label>
      <label>To <input type="date" bind:value={customTo} min={customFrom} /></label>
      <button type="submit" disabled={!customOk}>Show</button>
    </form>
  {/if}
</div>

<style>
  .range {
    min-width: 0;
  }
  .bar {
    display: flex;
    align-items: center;
    justify-content: flex-end;
  }
  .tabs {
    display: inline-flex;
    padding: 3px;
    gap: 2px;
    border-radius: 10px;
    background: var(--bg);
    border: 1px solid var(--line);
  }
  .tabs button {
    font: inherit;
    font-size: 0.8125rem;
    font-weight: 550;
    color: var(--muted);
    background: none;
    border: 0;
    border-radius: 7px;
    padding: 5px 11px;
    cursor: pointer;
  }
  .tabs button:hover {
    color: var(--text);
  }
  .tabs button[aria-pressed='true'] {
    color: var(--text);
    background: var(--panel-2);
    box-shadow: inset 0 0 0 1px var(--line-strong);
  }
  .custom {
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: 10px 12px;
    margin-top: 10px;
    padding: 12px;
    border-radius: 12px;
    background: var(--panel-2);
    border: 1px solid var(--line);
  }
  label {
    display: grid;
    gap: 4px;
    font-size: 0.75rem;
    color: var(--muted);
  }
  input {
    font: inherit;
    font-size: 0.8125rem;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--line-strong);
    border-radius: 8px;
    padding: 6px 8px;
    min-width: 0;
  }
  .custom button {
    font: inherit;
    font-size: 0.8125rem;
    font-weight: 600;
    color: var(--bg);
    background: var(--pv);
    border: 0;
    border-radius: 8px;
    padding: 7px 14px;
    cursor: pointer;
  }
  .custom button:disabled {
    opacity: 0.4;
  }
  button:focus-visible,
  input:focus-visible {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }
</style>
