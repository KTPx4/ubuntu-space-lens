<script lang="ts">
  import { onMount } from 'svelte';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { t } from '../lib/state.svelte';
  import Icon from './Icon.svelte';

  let maximized = $state(false);
  // Outside Tauri (vitest, plain browser) there is no window: every call is a no-op.
  const win = (() => {
    try {
      return getCurrentWindow();
    } catch {
      return null;
    }
  })();

  async function sync() {
    maximized = (await win?.isMaximized().catch(() => false)) ?? false;
  }
  onMount(() => {
    sync();
    const un = win?.onResized(sync);
    return () => {
      un?.then((f) => f());
    };
  });

  // Drag starts on the first mouse move, not on mouse down. Starting the window manager's move
  // grab on press swallows the second press of a double click, so maximize never fired (D-37).
  let armed = false;
  let px = 0;
  let py = 0;
  function down(e: MouseEvent) {
    if (e.button !== 0 || (e.target as HTMLElement).closest('button')) return;
    if (e.detail === 2) {
      armed = false;
      win?.toggleMaximize();
      return;
    }
    armed = true;
    px = e.screenX;
    py = e.screenY;
  }
  function move(e: MouseEvent) {
    if (!armed) return;
    if (e.buttons !== 1) armed = false;
    else if (Math.abs(e.screenX - px) + Math.abs(e.screenY - py) > 3) {
      armed = false;
      win?.startDragging().catch(() => {});
    }
  }

  type Dir = 'North' | 'South' | 'East' | 'West' | 'NorthEast' | 'NorthWest' | 'SouthEast' | 'SouthWest';
  const edges: Dir[] = ['North', 'South', 'East', 'West', 'NorthEast', 'NorthWest', 'SouthEast', 'SouthWest'];
  const resize = (d: Dir) => (e: MouseEvent) => {
    if (e.button === 0) win?.startResizeDragging(d).catch(() => {});
  };
</script>

<div class="titlebar" role="presentation" onmousedown={down} onmousemove={move} onmouseup={() => (armed = false)} onmouseleave={() => (armed = false)}>
  <span class="ttl" data-testid="tb-drag">SpaceLens</span>
  <div class="ctl">
    <button data-testid="tb-min" onclick={() => win?.minimize()} aria-label={t('win.minimize')} title={t('win.minimize')}><Icon name="minimize" size={14} /></button>
    <button data-testid="tb-max" onclick={() => win?.toggleMaximize()} aria-label={maximized ? t('win.restore') : t('win.maximize')} title={maximized ? t('win.restore') : t('win.maximize')}>
      <Icon name={maximized ? 'restore' : 'maximize'} size={14} />
    </button>
    <button class="close" data-testid="tb-close" onclick={() => win?.close()} aria-label={t('win.close')} title={t('win.close')}><Icon name="x" size={14} /></button>
  </div>
</div>
{#if !maximized}
  {#each edges as d}<div class="edge {d}" data-testid="edge-{d}" role="presentation" onmousedown={resize(d)}></div>{/each}
{/if}

<style>
  .titlebar {
    flex: none;
    height: 36px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 6px 0 14px;
    background: color-mix(in srgb, var(--bg) 70%, transparent);
    border-bottom: 1px solid var(--glass-border);
    color: var(--text);
    user-select: none;
    position: relative;
    z-index: 100;
  }
  .ttl {
    font-size: 12.5px;
    font-weight: 600;
    color: var(--text-muted);
    flex: 1;
  }
  .ctl {
    display: flex;
    gap: 2px;
  }
  .ctl button {
    width: 36px;
    height: 28px;
    display: grid;
    place-items: center;
    border: 0;
    border-radius: var(--radius-small);
    background: transparent;
    color: var(--text-muted);
    cursor: pointer;
  }
  .ctl button:hover {
    background: color-mix(in srgb, var(--glass-highlight) 25%, transparent);
    color: var(--text);
  }
  .ctl .close:hover {
    background: var(--danger);
    color: #fff;
  }
  .edge {
    position: fixed;
    z-index: 200;
  }
  .North, .South { left: 8px; right: 8px; height: 4px; }
  .East, .West { top: 8px; bottom: 8px; width: 4px; }
  .North { top: 0; cursor: n-resize; }
  .South { bottom: 0; cursor: s-resize; }
  .East { right: 0; cursor: e-resize; }
  .West { left: 0; cursor: w-resize; }
  .NorthEast, .NorthWest, .SouthEast, .SouthWest { width: 8px; height: 8px; }
  .NorthEast { top: 0; right: 0; cursor: ne-resize; }
  .NorthWest { top: 0; left: 0; cursor: nw-resize; }
  .SouthEast { bottom: 0; right: 0; cursor: se-resize; }
  .SouthWest { bottom: 0; left: 0; cursor: sw-resize; }
</style>
