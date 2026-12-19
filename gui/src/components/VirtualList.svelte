<script lang="ts" generics="T">
  import type { Snippet } from 'svelte';
  import { visibleRange } from '../lib/format';

  let {
    items,
    rowHeight = 46,
    overscan = 8,
    key,
    row,
    el = $bindable(),
  }: {
    items: T[];
    rowHeight?: number;
    overscan?: number;
    key: (item: T) => string;
    row: Snippet<[T, number]>;
    el?: HTMLDivElement;
  } = $props();

  let scrollTop = $state(0);
  let viewport = $state(600);
  const range = $derived(visibleRange(scrollTop, viewport, rowHeight, items.length, overscan));
  const slice = $derived(items.slice(range[0], range[1]));

  // Keep the scroll position valid when the list shrinks (filters).
  $effect(() => {
    if (el && scrollTop > items.length * rowHeight) {
      el.scrollTop = 0;
      scrollTop = 0;
    }
  });
</script>

<div class="vlist" bind:this={el} bind:clientHeight={viewport} onscroll={() => (scrollTop = el?.scrollTop ?? 0)} role="list">
  <div class="spacer" style="height:{items.length * rowHeight}px">
    <div class="window" style="transform: translate3d(0, {range[0] * rowHeight}px, 0)">
      {#each slice as item, i (key(item))}
        <div class="vrow" style="height:{rowHeight}px" role="listitem">
          {@render row(item, range[0] + i)}
        </div>
      {/each}
    </div>
  </div>
</div>

<style>
  .vlist {
    height: 100%;
    overflow-y: auto;
    overflow-x: hidden;
    contain: strict;
    will-change: scroll-position;
  }
  .spacer {
    position: relative;
  }
  .window {
    position: absolute;
    left: 0;
    right: 0;
    top: 0;
    will-change: transform;
  }
  .vrow {
    display: flex;
    align-items: stretch;
  }
</style>
