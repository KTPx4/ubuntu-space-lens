<script lang="ts">
  import { ui, t } from '../lib/state.svelte';
  import { bytes, ago } from '../lib/format';
  import Icon from '../components/Icon.svelte';

  const s = $derived(ui.summary?.data);
  const disk = $derived(s?.disk);
  const segs = $derived.by(() => {
    if (!s || !disk?.total_bytes) return [];
    const total = disk.total_bytes;
    const apps = s.total_app_bytes;
    const data = s.user_data_bytes;
    const cache = s.cache_bytes;
    const other = Math.max(0, disk.used_bytes - apps - data - cache);
    return [
      { k: 'overview.apps_files', v: apps, c: 'var(--accent)' },
      { k: 'overview.user_data', v: data, c: 'var(--bg-gradient-2)' },
      { k: 'overview.caches', v: cache, c: 'var(--warning)' },
      { k: 'overview.other', v: other, c: 'var(--text-faint)' },
    ].map((x) => ({ ...x, pct: (x.v / total) * 100 }));
  });
  const top = $derived((ui.snapshot?.top ?? []).slice(0, 8));
  const lru = $derived((ui.snapshot?.least_recently_used ?? []).slice(0, 8));
  const maxTop = $derived(Math.max(1, ...top.map((a: any) => a.total_bytes)));
</script>

<div class="grid ov">
  <section class="glass card disk">
    <div class="disk-head">
      <h2>{t('overview.disk')} <span class="faint mono">/</span></h2>
      {#if disk}
        <div class="muted">{t('overview.used', { used: bytes(disk.used_bytes), total: bytes(disk.total_bytes) })} · <b>{t('overview.free', { free: bytes(disk.avail_bytes) })}</b></div>
      {/if}
    </div>
    <div class="bar" role="img" aria-label="disk usage">
      {#each segs as g}<div class="seg" style="width:{g.pct}%; background:{g.c}" title="{t(g.k as any)} {bytes(g.v)}"></div>{/each}
    </div>
    <div class="legend">
      {#each segs as g}<span><i style="background:{g.c}"></i>{t(g.k as any)} <b>{bytes(g.v)}</b></span>{/each}
      {#if disk}<span><i class="free"></i>{t('overview.free', { free: bytes(disk.avail_bytes) })}</span>{/if}
    </div>
  </section>

  <div class="stats">
    <button class="glass card stat clickable" onclick={() => (ui.route = 'cleanup')}>
      <div class="l">{t('overview.reclaimable')}</div><div class="v">{bytes(s?.reclaimable_bytes)}</div>
      <div class="muted small">{t('overview.clean_now')} →</div>
    </button>
    <div class="glass card stat"><div class="l">{t('overview.orphans')}</div><div class="v">{s?.orphans ?? '—'}</div><div class="muted small">{bytes(s?.orphan_bytes)}</div></div>
    <div class="glass card stat"><div class="l">{t('overview.unused')}</div><div class="v">{s?.unused ?? '—'}</div><div class="muted small">{bytes(s?.unused_bytes)} · ≥{s?.unused_days}d</div></div>
    <div class="glass card stat"><div class="l">{t('overview.updates')}</div><div class="v">{s?.updates ?? '—'}</div><div class="muted small">{Object.entries(s?.counts ?? {}).map(([k, v]) => `${k} ${v}`).join(' · ')}</div></div>
  </div>

  <div class="two">
    <section class="glass card">
      <h2>{t('overview.top')}</h2>
      {#each top as a (a.id)}
        <button class="row-btn toprow" onclick={() => (ui.selectedId = a.id)}>
          <span class="ellipsis"><b>{a.display_name}</b> <span class="faint mono">{a.id}</span></span>
          <span class="meter"><span style="width:{(a.total_bytes / maxTop) * 100}%"></span></span>
          <span class="num">{a.total_human}</span>
        </button>
      {/each}
    </section>
    <section class="glass card">
      <h2>{t('overview.lru')}</h2>
      {#each lru as a (a.id)}
        <button class="row-btn lrurow" onclick={() => (ui.selectedId = a.id)}>
          <span class="ellipsis"><b>{a.display_name}</b> <span class="faint mono">{a.id}</span></span>
          <span class="muted small">{a.last_used_at ? t('common.ago', { n: ago(a.last_used_at) ?? '' }) : t('common.unknown')}{a.last_used_source ? ` · ${a.last_used_source}` : ''}</span>
          <span class="num">{a.total_human}</span>
        </button>
      {/each}
    </section>
  </div>
</div>

<style>
  .ov {
    grid-template-rows: auto auto 1fr;
  }
  .disk-head {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    gap: 12px;
  }
  .bar {
    display: flex;
    height: 22px;
    border-radius: 999px;
    overflow: hidden;
    background: color-mix(in srgb, var(--glass-highlight) 14%, transparent);
    box-shadow: inset 0 1px 3px color-mix(in srgb, var(--glass-shadow) 50%, transparent);
  }
  .seg {
    height: 100%;
    transition: width 700ms var(--spring);
    box-shadow: inset 0 1px 0 color-mix(in srgb, white 35%, transparent);
  }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 16px;
    margin-top: 12px;
    font-size: 12.5px;
    color: var(--text-muted);
  }
  .legend i {
    display: inline-block;
    width: 10px;
    height: 10px;
    border-radius: 3px;
    margin-right: 6px;
    vertical-align: -1px;
  }
  .legend i.free {
    background: color-mix(in srgb, var(--glass-highlight) 30%, transparent);
  }
  .stats {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 14px;
  }
  .stat {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    justify-content: flex-start;
    gap: 2px;
    text-align: left;
    font: inherit;
    color: inherit;
  }
  .clickable {
    cursor: pointer;
    transition: transform var(--dur) var(--spring);
  }
  .clickable:hover {
    transform: translateY(-2px) scale(1.01);
  }
  .small {
    font-size: 12px;
    margin-top: 4px;
  }
  .two {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 14px;
    min-height: 0;
  }
  .toprow {
    grid-template-columns: minmax(0, 1fr) 120px 80px;
    gap: 12px;
    height: 40px;
  }
  .lrurow {
    grid-template-columns: minmax(0, 1fr) auto 80px;
    gap: 12px;
    height: 40px;
  }
  .meter {
    height: 6px;
    border-radius: 99px;
    background: color-mix(in srgb, var(--glass-highlight) 15%, transparent);
    overflow: hidden;
  }
  .meter span {
    display: block;
    height: 100%;
    background: var(--accent);
    border-radius: 99px;
  }
</style>
