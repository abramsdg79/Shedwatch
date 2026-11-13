<script lang="ts">
  // 24×24 line icons, drawn centred on (x, y).
  let { kind, x, y }: { kind: 'pv' | 'battery' | 'grid' | 'load'; x: number; y: number } = $props()

  const paths = {
    pv: 'M12 7.5a4.5 4.5 0 1 0 0 9a4.5 4.5 0 1 0 0-9M12 2v2.2M12 19.8V22M2 12h2.2M19.8 12H22M4.9 4.9l1.6 1.6M17.5 17.5l1.6 1.6M4.9 19.1l1.6-1.6M17.5 6.5l1.6-1.6',
    battery: 'M9 5.5h6a2 2 0 0 1 2 2V20a2 2 0 0 1-2 2H9a2 2 0 0 1-2-2V7.5a2 2 0 0 1 2-2ZM10 3h4M10 12.5l2.2-3v2.5H14l-2.2 3',
    grid: 'M8 22 12 3l4 19M5 7.5h14M6.5 12.5h11M9.6 13 15 18M14.4 13 9 18',
    load: 'M3.5 10.5 12 3.5l8.5 7M5.5 9v11.5h13V9M10 20.5v-5.5h4v5.5',
  }
</script>

<path d={paths[kind]} transform="translate({x - 12} {y - 12})" class="icon" />

<style>
  .icon {
    fill: none;
    stroke: currentColor;
    stroke-width: 1.7;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
</style>
