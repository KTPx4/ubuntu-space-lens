<script lang="ts">
  import { ui, t } from '../lib/state.svelte';
  import { bytes, ago, date } from '../lib/format';
  import { benchReport } from '../lib/api';
  import VirtualList from '../components/VirtualList.svelte';
  import { APP_TYPES, SORT_KEYS, appType, defaultDir, sortApps, type SortKey, type Dir } from '../lib/appsort';

  let q = $state('');
  let source = $state('');
  let tag = $state('');
  let minSize = $state(0);
  let unusedDays = $state(0);
  let appsOnly = $state(false);
  let type = $state('');
  let sort1 = $state<SortKey>('total');
  let dir1 = $state<Dir>('desc');
  let sort2 = $state<SortKey | ''>('');
  let dir2 = $state<Dir>('asc');
  let listEl = $state<HTMLDivElement>();

  const tags = $derived([...new Set(ui.apps.flatMap((a: any) => a.tags ?? []))].sort());

  const bench = $derived(ui.boot?.bench === 'scroll');
  const source5k = $derived.by(() => {
    if (!bench || ui.apps.length === 0) return ui.apps;
    const out: any[] = [];
    for (let i = 0; out.length < 5000; i++) {
      const a = ui.apps[i % ui.apps.length];
      out.push({ ...a, id: `${a.id}#${i}` });
    }
    return out;
  });

  const filtered = $derived.by(() => {
    const needle = q.trim().toLowerCase();
    const now = Date.now();
    let v = source5k.filter((a: any) => {
      if (needle && !(`${a.id} ${a.display_name} ${a.name}`.toLowerCase().includes(needle))) return false;
      if (source && a.source !== source) return false;
      if (type && appType(a) !== type) return false;
      if (tag && !(a.tags ?? []).includes(tag)) return false;
      if (minSize && a.total_bytes < minSize) return false;
      if (appsOnly && ((a.tags ?? []).includes('library') || a.kind === 'runtime' || a.kind === 'base' || (a.tags ?? []).includes('kernel'))) return false;
      if (unusedDays) {
        if (!a.last_used_at) return false;
        if (now - Date.parse(a.last_used_at) < unusedDays * 86400000) return false;
      }
      return true;
    });
    return sortApps(v, [{ key: sort1, dir: dir1 }, ...(sort2 ? [{ key: sort2, dir: dir2 }] : [])]);
  });

  const sizes = [0, 100 * 2 ** 20, 500 * 2 ** 20, 2 ** 30];
  const dayOpts = [0, 30, 90, 180, 365];
  const visibleTags = (a: any) => (a.tags ?? []).filter((x: string) => !['auto-installed'].includes(x)).slice(0, 3);

  // Scroll benchmark: --bench=scroll scrolls 5000 rows and reports frame times.
  let benchDone = false;
  $effect(() => {
    if (!bench || benchDone || !listEl || filtered.length < 5000) return;
    benchDone = true;
    const el = listEl;
    const frames: number[] = [];
    let last = 0;
    let startT = 0;
    const step = (ts: number) => {
      if (!startT) startT = ts;
      if (last) frames.push(ts - last);
      last = ts;
      el.scrollTop += 120;
      if (el.scrollTop + el.clientHeight < el.scrollHeight - 2 && ts - startT < 20000) requestAnimationFrame(step);
      else {
        const s = [...frames].sort((a, b) => a - b);
        const p = (x: number) => s[Math.min(s.length - 1, Math.floor(s.length * x))] ?? 0;
        benchReport({
          rows: filtered.length,
          frames: frames.length,
          avg_ms: +(frames.reduce((a, b) => a + b, 0) / Math.max(1, frames.length)).toFixed(2),
          p50_ms: +p(0.5).toFixed(2),
          p95_ms: +p(0.95).toFixed(2),
          max_ms: +(s[s.length - 1] ?? 0).toFixed(2),
          over_33ms: frames.filter((f) => f > 33.4).length,
          duration_ms: Math.round(ts - startT),
        });
      }
    };
    setTimeout(() => requestAnimationFrame(step), 500);
  });
</script>

<div class="apps">
  <div class="glass toolbar">
    <input type="search" placeholder={t('apps.search')} bind:value={q} style="flex:1; min-width:180px" />
    <select bind:value={source}>
      <option value="">{t('apps.all_sources')}</option>
      {#each ['apt', 'flatpak', 'snap', 'appimage', 'manual'] as s}<option value={s}>{s}</option>{/each}
    </select>
    <select bind:value={tag}>
      <option value="">{t('apps.any_tag')}</option>
      {#each tags as tg}<option value={tg}>{tg}</option>{/each}
    </select>
    <select bind:value={minSize}>
      {#each sizes as s}<option value={s}>{s ? `≥ ${bytes(s)}` : t('apps.min_size')}</option>{/each}
    </select>
    <select bind:value={unusedDays}>
      {#each dayOpts as d}<option value={d}>{d ? t('apps.days', { n: d }) : t('apps.unused_for')}</option>{/each}
    </select>
    <select bind:value={type} aria-label={t('apps.type')} data-testid="apps-type">
      <option value="">{t('apps.any_type')}</option>
      {#each APP_TYPES as ty}<option value={ty}>{t(`type.${ty}` as any)}</option>{/each}
    </select>
    <span class="sortbox" data-testid="apps-sort">
      <select bind:value={sort1} aria-label={t('apps.sort')} onchange={() => (dir1 = defaultDir(sort1))}>
        {#each SORT_KEYS as s}<option value={s}>{t(`sort.${s}` as any)}</option>{/each}
      </select>
      <button class="btn small" onclick={() => (dir1 = dir1 === 'asc' ? 'desc' : 'asc')} aria-label={t('apps.dir')} title={t('apps.dir')}>{dir1 === 'asc' ? '↑' : '↓'}</button>
      <select bind:value={sort2} aria-label={t('apps.then')} onchange={() => sort2 && (dir2 = defaultDir(sort2))}>
        <option value="">{t('apps.then')}…</option>
        {#each SORT_KEYS.filter((k) => k !== sort1) as s}<option value={s}>{t('apps.then')} {t(`sort.${s}` as any)}</option>{/each}
      </select>
      {#if sort2}<button class="btn small" onclick={() => (dir2 = dir2 === 'asc' ? 'desc' : 'asc')} aria-label={t('apps.dir')} title={t('apps.dir')}>{dir2 === 'asc' ? '↑' : '↓'}</button>{/if}
    </span>
    <label class="chk"><input type="checkbox" bind:checked={appsOnly} /> {t('apps.apps_only')}</label>
    <span class="faint small">{t('apps.count', { n: filtered.length, total: source5k.length })}</span>
  </div>

  <div class="glass flat table">
    <div class="thead cols">
      <span>{t('apps.col.name')}</span><span>{t('apps.col.tags')}</span><span class="num">{t('apps.col.size')}</span>
      <span class="num">{t('apps.col.data')}</span><span>{t('apps.col.installed')}</span><span>{t('apps.col.last_used')}</span><span>{t('apps.col.update')}</span>
    </div>
    <div class="tbody">
      {#if ui.apps.length === 0}
        <div class="empty muted">{t('common.loading')}</div>
      {:else}
        <VirtualList items={filtered} key={(a: any) => a.id} rowHeight={46} bind:el={listEl}>
          {#snippet row(a: any)}
            <button class="row-btn cols {ui.selectedId === a.id ? 'sel' : ''}" onclick={() => (ui.selectedId = a.id.split('#')[0])}>
              <span class="name ellipsis"><b>{a.display_name}</b><span class="faint mono"> {a.id}</span></span>
              <span class="tags">{#each visibleTags(a) as tg}<span class="chip {tg === 'unused' ? 'warn' : tg === 'orphan' ? 'bad' : tg === 'large' ? 'accent' : ''}">{tg}</span>{/each}</span>
              <span class="num">{bytes(a.size_on_disk)}</span>
              <span class="num muted">{bytes((a.user_data_size ?? 0) + (a.cache_size ?? 0))}</span>
              <span class="muted small" title={a.installed_at_source ?? ''}>{date(a.installed_at, ui.locale)}</span>
              <span class="small {a.last_used_at ? '' : 'faint'}" title={a.last_used_source ?? ''}>{a.last_used_at ? `${ago(a.last_used_at)} · ${a.last_used_source}` : t('common.unknown')}</span>
              <span class="small">{#if a.update_available}<span class="chip good">{a.new_version}</span>{/if}</span>
            </button>
          {/snippet}
        </VirtualList>
      {/if}
    </div>
  </div>
</div>

<style>
  .apps {
    height: 100%;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .toolbar {
    display: flex;
    gap: 8px;
    align-items: center;
    padding: 10px 12px;
    flex-wrap: wrap;
  }
  .sortbox {
    display: flex;
    gap: 4px;
    align-items: center;
  }
  .chk {
    display: flex;
    gap: 6px;
    align-items: center;
    font-size: 13px;
  }
  .table {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    padding: 8px;
  }
  .cols {
    display: grid;
    grid-template-columns: minmax(220px, 2.2fr) minmax(140px, 1.3fr) 90px 90px 110px 140px 100px;
    gap: 10px;
    align-items: center;
  }
  .thead {
    padding: 6px 12px 10px;
    font-size: 11.5px;
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.6px;
    color: var(--text-faint);
    border-bottom: 1px solid var(--glass-border);
  }
  .tbody {
    flex: 1;
    min-height: 0;
  }
  .tags {
    display: flex;
    gap: 4px;
    overflow: hidden;
  }
  .small {
    font-size: 12px;
  }
  .empty {
    padding: 40px;
    text-align: center;
  }
</style>
