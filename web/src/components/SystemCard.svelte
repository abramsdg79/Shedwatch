<script lang="ts">
  import { batteryLine, hasDetails, inverterLine, solarLine, warrantyStatus } from '../lib/system'
  import type { SystemInfo } from '../lib/types'

  interface Props {
    system: SystemInfo | null
    now: number
  }
  let { system, now }: Props = $props()

  const kw = (w: number) => `${+(w / 1000).toFixed(2)} kW`
  const dates = (installed: string | null, warranty: string | null) => ({
    installed,
    warranty: warrantyStatus(warranty, now),
  })
</script>

{#if system && hasDetails(system)}
  <section class="system panel" aria-labelledby="system-h">
    <h2 id="system-h">System <span>{system.name}</span></h2>
    <dl>
      {#if system.inverter.length}
        <dt>Inverter</dt>
        <dd>
          {#each system.inverter as v, i (i)}
            {@const d = dates(v.installed, v.warranty_until)}
            <div class="part">
              <span>{inverterLine(v)}</span>
              {#if d.installed || d.warranty}
                <small>
                  {#if d.installed}installed {d.installed}{/if}{#if d.installed && d.warranty}{' · '}{/if}{#if d.warranty}<span
                      class="w {d.warranty.level}">warranty {d.warranty.text}</span
                    >{/if}
                </small>
              {/if}
            </div>
          {/each}
          {#if system.inverter.length > 1 || system.inverter.some((v) => v.count > 1)}
            <div class="total">{kw(system.inverter_w)} total</div>
          {/if}
        </dd>
      {/if}
      {#if system.battery.length}
        <dt>Battery</dt>
        <dd>
          {#each system.battery as b, i (i)}
            {@const d = dates(b.installed, b.warranty_until)}
            <div class="part">
              <span>{batteryLine(b)}</span>
              {#if d.installed || d.warranty}
                <small>
                  {#if d.installed}installed {d.installed}{/if}{#if d.installed && d.warranty}{' · '}{/if}{#if d.warranty}<span
                      class="w {d.warranty.level}">warranty {d.warranty.text}</span
                    >{/if}
                </small>
              {/if}
            </div>
          {/each}
          {#if system.battery_kwh}<div class="total">{+system.battery_kwh.toFixed(2)} kWh total</div>{/if}
        </dd>
      {/if}
      {#if system.solar.length}
        <dt>Solar</dt>
        <dd>
          {#each system.solar as p, i (i)}
            {@const d = dates(p.installed, p.warranty_until)}
            <div class="part">
              <span>{solarLine(p, i)}</span>
              {#if d.installed || d.warranty}
                <small>
                  {#if d.installed}installed {d.installed}{/if}{#if d.installed && d.warranty}{' · '}{/if}{#if d.warranty}<span
                      class="w {d.warranty.level}">warranty {d.warranty.text}</span
                    >{/if}
                </small>
              {/if}
            </div>
          {/each}
          {#if system.pv_kwp}<div class="total">{+system.pv_kwp.toFixed(2)} kWp total</div>{/if}
        </dd>
      {/if}
    </dl>
  </section>
{/if}

<style>
  .system {
    border-radius: 16px;
    padding: 14px 16px;
    min-width: 0;
  }
  h2 {
    margin: 0;
    font-size: 0.9375rem;
    font-weight: 600;
  }
  h2 span {
    color: var(--muted);
    font-weight: 500;
    font-size: 0.8125rem;
    margin-left: 6px;
  }
  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 10px 20px;
    margin: 10px 0 0;
    font-size: 0.875rem;
  }
  dt {
    color: var(--muted);
    font-size: 0.8125rem;
    padding-top: 1px;
  }
  dd {
    margin: 0;
    display: grid;
    gap: 6px;
    min-width: 0;
  }
  .part {
    display: grid;
    gap: 2px;
  }
  small {
    color: var(--faint);
    font-size: 0.75rem;
  }
  .total {
    color: var(--muted);
    font-size: 0.8125rem;
  }
  .w.soon {
    color: var(--pv);
  }
  .w.expired {
    color: var(--bad);
  }
  @media (max-width: 520px) {
    dl {
      grid-template-columns: 1fr;
      gap: 4px;
    }
    dd {
      margin-bottom: 8px;
    }
  }
</style>
