<script lang="ts">
  import { dataQuality, ENOUGH_DAYS, usableNights } from '../lib/analysis'
  import { energyData } from '../lib/energyData.svelte'

  // The state of the shared energy analysis, for the panels built on it:
  // a note while there is too little data to be accurate, and the loading
  // and failed (with retry) states. Panels show their content once
  // `energyData.data` is set; it is null while the data loaded is for another
  // range (a range change still loading or failed), so stale figures never sit
  // under the new range's label. A failed refresh of the same range keeps the
  // figures but still shows the banner.
  const data = $derived(energyData.data)
  // Taken when the data arrives (each load or refresh), not ticking: the day
  // in progress is left out of the count.
  const quality = $derived(dataQuality(data?.days ?? [], Date.now() / 1000))
  const nights = $derived(usableNights(data?.nights ?? []).length)
</script>

{#if data && !quality.enough}
  <p class="warn" role="note">
    <strong>Not enough data to be accurate yet.</strong>
    {quality.full} full day{quality.full === 1 ? '' : 's'} recorded{quality.withData > quality.full ? ` (plus ${quality.withData - quality.full} part day${quality.withData - quality.full === 1 ? '' : 's'})` : ''}
    and {nights} complete night{nights === 1 ? '' : 's'}. The figures and suggestions below will settle as more data comes in; give it at least {ENOUGH_DAYS} full days, ideally a few weeks with some grid outages.
  </p>
{/if}

{#if energyData.failed}
  <p class="empty bad" role="alert">
    {data ? 'Could not refresh the energy analysis; showing the last figures loaded.' : 'Could not load the energy analysis.'}
    <button type="button" class="link" onclick={energyData.refresh}>Retry</button>
  </p>
{:else if !data}
  <p class="empty">Loading…</p>
{/if}

<style>
  .warn {
    margin: 14px 0 0;
    padding: 10px 12px;
    border-radius: 10px;
    font-size: 0.8125rem;
    line-height: 1.45;
    color: #fde68a;
    background: rgb(245 158 11 / 0.1);
    border: 1px solid rgb(245 158 11 / 0.4);
  }
  .empty {
    margin: 14px 0 0;
    font-size: 0.875rem;
    color: var(--muted);
  }
  .empty.bad {
    color: #fca5a5;
  }
  .link {
    font: inherit;
    color: var(--text);
    background: none;
    border: 0;
    text-decoration: underline;
    cursor: pointer;
  }
  .link:focus-visible {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }
</style>
