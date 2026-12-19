<script lang="ts">
  import { ui, t, toast, errText } from '../lib/state.svelte';
  import { bytes, ago, date } from '../lib/format';
  import { api, benchReport } from '../lib/api';
  import VirtualList from '../components/VirtualList.svelte';
  import {
    APP_TYPES,
    SORT_KEYS,
    appType,
    clickSort,
    effectiveSort,
    formatSorts,
    parseSorts,
    removeSort,
    sortApps,
    type SortKey,
    type SortSpec,
  } from '../lib/appsort';

  let q = $state('');
  let source = $state('');
  let tag = $state('');
  let minSize = $state(0);
  let unusedDays = $state(0);
  let appsOnly = $state(false);
  let type = $state('');
  let listEl = $state<HTMLDivElement>();

  // Sort levels live in the settings (`apps_sort`) so they survive a restart; a local copy is
  // used only until the settings have loaded.
  let localSorts = $state<SortSpec[]>([]);
  const sorts = $derived(ui.settings ? parseSorts(ui.settings.apps_sort) : localSorts);
  const eff = $derived(effectiveSort(sorts));
  let saveTimer: ReturnType<typeof setTimeout> | undefined;
  function setSorts(next: SortSpec[]) {
    if (!ui.settings) {
      localSorts = next;
      return;
    }
    ui.settings.apps_sort = formatSorts(next);
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => api('PUT', '/v1/settings', $state.snapshot(ui.settings)).catch((e) => toast(errText(e), 'err')), 600);
  }
  const sortName = (k: SortKey) => t(`sort.${k}` as any);
  const arrow = (s: SortSpec) => (s.dir === 'asc' ? '↑' : '↓');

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
    return sortApps(v, eff);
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
    <label class="chk"><input type="checkbox" bind:checked={appsOnly} /> {t('apps.apps_only')}</label>
    <span class="faint small">{t('apps.count', { n: filtered.length, total: source5k.length })}</span>
  </div>

  <div class="sortchips" data-testid="apps-sort" role="group" aria-label={t('apps.sort')}>
    <span class="faint small">{t('apps.sort')}:</span>
    {#each eff as s, i (s.key)}
      {#if i}<span class="faint">·</span>{/if}
      <span class="chip sortchip" data-testid="sort-chip-{s.key}">
        {i + 1} {sortName(s.key)} {arrow(s)}
        {#if sorts.length}
          <button class="x" onclick={() => setSorts(removeSort(sorts, i))} aria-label={t('apps.sort_remove', { name: sortName(s.key) })} title={t('apps.sort_remove', { name: sortName(s.key) })}>×</button>
        {/if}
      </span>
    {/each}
    {#if !sorts.length}<span class="faint small">({t('apps.sort_default')})</span>{/if}
    <select
      class="small"
      aria-label={t('apps.sort_add')}
      value=""
      onchange={(e) => {
        const k = e.currentTarget.value as SortKey;
        e.currentTarget.value = '';
        if (k) setSorts(clickSort(sorts, k));
      }}
    >
      <option value="">{t('apps.sort_add')}</option>
      {#each SORT_KEYS.filter((k) => !eff.some((s) => s.key === k)) as k}<option value={k}>{sortName(k)}</option>{/each}
    </select>
    {#if sorts.length}<button class="btn small" onclick={() => setSorts([])} data-testid="sort-clear">{t('apps.sort_clear')}</button>{/if}
  </div>

  {#snippet th(key: SortKey | null, label: string, num = false)}
    {#if key}
      {@const rank = eff.findIndex((s) => s.key === key)}
      <span role="columnheader" class:num aria-sort={rank === 0 ? (eff[0].dir === 'asc' ? 'ascending' : 'descending') : 'none'}>
        <button class="th-btn {rank >= 0 ? 'on' : ''}" onclick={() => setSorts(clickSort(sorts, key))} title={t('apps.sort_hint')} data-testid="th-{key}">
          {label}{#if rank >= 0}<span class="arrow" aria-hidden="true">{arrow(eff[rank])}{eff.length > 1 ? rank + 1 : ''}</span>{/if}
        </button>
      </span>
    {:else}
      <span role="columnheader">{label}</span>
    {/if}
  {/snippet}

  <div class="glass flat table" role="table" aria-label={t('apps.title')}>
    <div class="thead cols" role="row">
      {@render th('name', t('apps.col.name'))}{@render th(null, t('apps.col.tags'))}{@render th('total', t('apps.col.total'), true)}
      {@render th('size', t('apps.col.size'), true)}{@render th('data', t('apps.col.data'), true)}{@render th('installed', t('apps.col.installed'))}
      {@render th('last_used', t('apps.col.last_used'))}{@render th(null, t('apps.col.update'))}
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
              <span class="num">{bytes(a.total_bytes)}</span>
              <span class="num muted">{bytes(a.size_on_disk)}</span>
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
  .sortchips {
    display: flex;
    gap: 6px;
    align-items: center;
    flex-wrap: wrap;
    margin: -6px 4px 0;
  }
  .sortchips select {
    padding: 2px 8px;
    font-size: 12px;
  }
  .sortchip {
    display: inline-flex;
    gap: 4px;
    align-items: center;
  }
  .sortchip .x {
    border: 0;
    background: none;
    color: inherit;
    cursor: pointer;
    padding: 0 2px;
    font-size: 14px;
    line-height: 1;
  }
  .th-btn {
    all: unset;
    cursor: pointer;
    display: inline-flex;
    gap: 3px;
    align-items: baseline;
    border-radius: 4px;
  }
  .th-btn:hover,
  .th-btn.on {
    color: var(--text);
  }
  .th-btn:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .arrow {
    font-size: 11px;
    letter-spacing: 0;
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
    grid-template-columns: minmax(220px, 2.2fr) minmax(120px, 1.2fr) 84px 84px 84px 110px 140px 100px;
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
