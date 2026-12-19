<script lang="ts">
  import { onMount } from 'svelte';
  import { fade, fly } from 'svelte/transition';
  import { backOut } from 'svelte/easing';
  import { get, post, enc, onProgress } from '../lib/api';
  import { bytes, ago } from '../lib/format';
  import { ui, t, toast, errText, loadPlans } from '../lib/state.svelte';
  import Icon from '../components/Icon.svelte';
  import VirtualList from '../components/VirtualList.svelte';
  import PlanView from '../components/PlanView.svelte';
  import {
    DEV_SORT_KEYS,
    defaultDevDir,
    defaultSelection,
    devRows,
    filterProjects,
    projectState,
    selectedBytes,
    sortProjects,
    stackName,
    toggleProject,
    type DevRow,
    type DevSortKey,
    type Dir,
  } from '../lib/devview';

  let list = $state<any>(null);
  let meta = $state<any>(null);
  let err = $state<string | null>(null);
  let scanning = $state(false);
  let autoScanned = false;
  let sel = $state<Record<string, boolean>>({});
  let open = $state<Record<string, boolean>>({});
  let q = $state('');
  let type = $state('');
  let minSize = $state(0);
  let hideActive = $state(false);
  let sort1 = $state<DevSortKey>('total');
  let dir1 = $state<Dir>('desc');
  let sort2 = $state<DevSortKey | ''>('');
  let dir2 = $state<Dir>('desc');
  let plan = $state<any>(null);
  let busy = $state(false);

  const projects = $derived<any[]>(list?.projects ?? []);
  const types = $derived([...new Set(projects.flatMap((p) => p.types ?? []))].sort());
  const shown = $derived(
    sortProjects(filterProjects(projects, { q, type, minSize, hideActive }), [{ key: sort1, dir: dir1 }, ...(sort2 ? [{ key: sort2, dir: dir2 }] : [])], sel),
  );
  const rows = $derived(devRows(shown, open));
  const picked = $derived(projects.flatMap((p) => (p.artifacts ?? []).filter((a: any) => sel[a.id])));
  const pickedBytes = $derived(picked.reduce((n, a) => n + (a.bytes ?? 0), 0));
  const home = $derived(ui.boot?.home ?? '\u0000');
  const short = (p: string) => (p ?? '').replace(home, '~');
  const dur = $derived(ui.reducedMotion ? 0 : 420);
  const sizes = [0, 100 * 2 ** 20, 500 * 2 ** 20, 2 ** 30];

  async function load(resetSel = true) {
    try {
      const r = await get('/v1/dev/projects');
      list = r.data;
      meta = r.meta;
      err = null;
      if (resetSel) sel = defaultSelection(r.data.projects);
      if (!r.meta.as_of && !r.meta.scanning && !autoScanned) {
        autoScanned = true;
        scan();
      }
    } catch (e) {
      err = errText(e);
    }
  }

  async function scan() {
    scanning = true;
    try {
      // With the daemon the scan runs in its child process and ends with an `idle` event;
      // without it the call waits for the in-process scan.
      const r = await post('/v1/refresh', { scope: 'dev', wait: !ui.boot?.daemon });
      if (r.finished || !ui.boot?.daemon) {
        scanning = false;
        await load();
      }
    } catch (e) {
      scanning = false;
      toast(errText(e), 'err');
    }
  }

  onMount(() => {
    load();
    const un = onProgress((p) => {
      if (p?.phase === 'dev') scanning = true;
      if (p?.phase === 'idle') {
        scanning = false;
        load();
      }
    });
    return () => {
      un.then((f) => f());
    };
  });

  async function openFolder(id: string) {
    try {
      const r = await post(`/v1/dev/projects/${enc(id)}/open`, {});
      toast(short(String(r.path)));
    } catch (e) {
      toast(errText(e), 'err');
    }
  }

  async function makePlan() {
    busy = true;
    try {
      plan = await post('/v1/plans', { kind: 'dev_clean', artifact_ids: picked.map((a) => a.id) });
    } catch (e) {
      toast(errText(e), 'err');
    } finally {
      busy = false;
    }
  }

  function planChanged(p: any) {
    plan = p;
    if (p.status === 'done' || p.status === 'partial' || p.status === 'failed') {
      loadPlans();
      load();
    }
  }

  const flip = (id: string) => (sel = { ...sel, [id]: !sel[id] });
  const blockedKey = (a: any) => `dev.blocked.${a.blocked ?? 'tracked'}` as any;
  const activeTitle = (p: any) => (p.in_use_by?.length ? t('dev.active_open', { who: p.in_use_by.join(', ') }) : t('dev.active_recent'));
</script>

<div class="dev">
  <div class="glass toolbar">
    <input type="search" placeholder={t('dev.search')} bind:value={q} style="flex:1; min-width:180px" data-testid="dev-search" />
    <select bind:value={type} aria-label={t('dev.type')} data-testid="dev-type">
      <option value="">{t('dev.any_type')}</option>
      {#each types as ty}<option value={ty}>{stackName(ty)}</option>{/each}
    </select>
    <select bind:value={minSize} aria-label={t('dev.min_size')}>
      {#each sizes as s}<option value={s}>{s ? `≥ ${bytes(s)}` : t('dev.min_size')}</option>{/each}
    </select>
    <span class="sortbox" data-testid="dev-sort">
      <select bind:value={sort1} aria-label={t('dev.sort')} onchange={() => (dir1 = defaultDevDir(sort1))}>
        {#each DEV_SORT_KEYS as s}<option value={s}>{t(`dev.sort.${s}` as any)}</option>{/each}
      </select>
      <button class="btn small" onclick={() => (dir1 = dir1 === 'asc' ? 'desc' : 'asc')} aria-label={t('dev.dir')} title={t('dev.dir')}>{dir1 === 'asc' ? '↑' : '↓'}</button>
      <select bind:value={sort2} aria-label={t('dev.then')} onchange={() => sort2 && (dir2 = defaultDevDir(sort2))}>
        <option value="">{t('dev.then')}…</option>
        {#each DEV_SORT_KEYS.filter((k) => k !== sort1) as s}<option value={s}>{t('dev.then')} {t(`dev.sort.${s}` as any)}</option>{/each}
      </select>
      {#if sort2}<button class="btn small" onclick={() => (dir2 = dir2 === 'asc' ? 'desc' : 'asc')} aria-label={t('dev.dir')} title={t('dev.dir')}>{dir2 === 'asc' ? '↑' : '↓'}</button>{/if}
    </span>
    <label class="chk"><input type="checkbox" bind:checked={hideActive} /> {t('dev.hide_active')}</label>
    <button class="btn small" onclick={scan} disabled={scanning} data-testid="dev-scan"><Icon name="refresh" />{scanning ? t('common.scanning') : t('dev.scan')}</button>
  </div>

  <div class="glass summary">
    {#if list}
      <span><b>{bytes(list.total_bytes)}</b> {t('dev.total')}</span>
      <span class="muted small">{t('dev.count', { n: shown.length, total: list.projects_total })}</span>
      {#if meta?.as_of}<span class="faint small">{t('dev.scanned', { ago: ago(meta.as_of) ?? '', ms: list.scan_ms ?? 0 })}</span>{/if}
      {#if meta?.stale && meta?.as_of}<span class="chip warn small">{t('common.stale')}</span>{/if}
      <span class="faint small grow">{t('dev.global_note')}</span>
    {/if}
  </div>

  <div class="glass flat table">
    <div class="thead cols">
      <span></span><span>{t('dev.col.project')}</span><span>{t('dev.col.type')}</span><span class="num">{t('dev.col.total')}</span>
      <span class="num">{t('dev.col.selected')}</span><span>{t('dev.col.modified')}</span><span></span>
    </div>
    <div class="tbody">
      {#if err}
        <div class="empty muted">{err}</div>
      {:else if !list}
        <div class="empty muted">{t('common.loading')}</div>
      {:else if !meta?.as_of}
        <div class="empty muted">{scanning ? t('common.scanning') : t('dev.never')}</div>
      {:else if !projects.length}
        <div class="empty muted">{t('dev.empty', { roots: (list.roots ?? []).map(short).join(', ') })}</div>
      {:else}
        <VirtualList items={rows} key={(r: DevRow) => r.id} rowHeight={46}>
          {#snippet row(r: DevRow)}
            {#if r.kind === 'project'}
              {@const st = projectState(r.p, sel)}
              <div class="cols prow {open[r.p.id] ? 'open' : ''}" data-testid="dev-project">
                <input type="checkbox" checked={st === 'all'} indeterminate={st === 'some'} disabled={!r.p.artifacts.some((a: any) => a.deletable)} onchange={() => (sel = toggleProject(r.p, sel))} aria-label={r.p.name} />
                <button class="row-btn name" onclick={() => (open = { ...open, [r.p.id]: !open[r.p.id] })} aria-expanded={!!open[r.p.id]}>
                  <span class="caret">{open[r.p.id] ? '▾' : '▸'}</span>
                  <span class="ellipsis"><b>{r.p.name}</b> <span class="faint mono">{short(r.p.path)}</span></span>
                </button>
                <span class="tags">
                  {#each (r.p.types ?? []).slice(0, 2) as ty}<span class="chip">{stackName(ty)}</span>{/each}
                  {#if r.p.active}<span class="chip warn" title={activeTitle(r.p)}>{t('dev.active')}</span>{/if}
                </span>
                <span class="num">{bytes(r.p.total_bytes)}</span>
                <span class="num muted">{bytes(selectedBytes(r.p, sel))}</span>
                <span class="small muted">{r.p.last_modified ? t('common.ago', { n: ago(r.p.last_modified) ?? '' }) : t('common.unknown')}</span>
                <button class="btn small icon" onclick={() => openFolder(r.p.id)} title={t('dev.open')} aria-label={t('dev.open')}><Icon name="folder" size={15} /></button>
              </div>
            {:else}
              <div class="cols arow {r.a.deletable ? '' : 'off'}" data-testid="dev-artifact">
                <span></span>
                <label class="name sub">
                  <input type="checkbox" checked={!!sel[r.a.id]} disabled={!r.a.deletable} onchange={() => flip(r.a.id)} data-testid="dev-pick-{r.a.name}" />
                  <span class="mono ellipsis" title={r.a.path}>{r.a.name}{r.a.path_count > 1 ? ` · ${t('dev.paths', { n: r.a.path_count })}` : ''}</span>
                </label>
                <span class="tags">
                  <span class="chip">{t(`dev.kind.${r.a.kind}` as any)}</span>
                  {#if r.a.confidence !== 'high'}<span class="chip" title={r.a.reason}>{t('dev.medium')}</span>{/if}
                  {#if !r.a.deletable}<span class="chip bad" title={r.a.blocked_detail ?? ''}>{t(blockedKey(r.a))}</span>{/if}
                </span>
                <span class="num">{bytes(r.a.bytes)}</span>
                <span></span>
                <span class="small faint ellipsis" title={r.a.regen}>{t('dev.regen', { cmd: r.a.regen })}</span>
                {#if r.a.path_count === 1}<button class="btn small icon" onclick={() => openFolder(r.a.id)} title={t('dev.open')} aria-label={t('dev.open')}><Icon name="folder" size={15} /></button>{:else}<span></span>{/if}
              </div>
            {/if}
          {/snippet}
        </VirtualList>
      {/if}
    </div>
  </div>

  <div class="glass footer">
    <span>{t('dev.selected', { n: picked.length, bytes: bytes(pickedBytes) })}</span>
    <button class="btn danger" disabled={busy || !picked.length} onclick={makePlan} data-testid="dev-remove"><Icon name="trash" />{t('dev.remove')}</button>
  </div>
</div>

{#if plan}
  <div class="modal-wrap" transition:fade={{ duration: dur / 2 }}>
    <div class="glass overlay modal" transition:fly={{ y: 30, duration: dur, easing: backOut }}>
      <h2>{t('dev.plan_title')}</h2>
      <PlanView {plan} onchange={planChanged} />
      <div class="mfoot"><button class="btn" onclick={() => (plan = null)}>{t('common.close')}</button></div>
    </div>
  </div>
{/if}

<style>
  .dev {
    height: 100%;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .toolbar,
  .summary,
  .footer {
    display: flex;
    gap: 8px;
    align-items: center;
    padding: 10px 12px;
    flex-wrap: wrap;
  }
  .summary {
    gap: 14px;
  }
  .footer {
    justify-content: space-between;
  }
  .grow {
    flex: 1;
    text-align: right;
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
    grid-template-columns: 26px minmax(240px, 2.6fr) minmax(150px, 1.2fr) 90px 90px minmax(110px, 1fr) 36px;
    gap: 10px;
    align-items: center;
    width: 100%;
    padding: 0 8px;
  }
  .thead {
    padding: 6px 8px 10px;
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
  .prow {
    border-radius: var(--radius-small);
  }
  .prow.open {
    background: color-mix(in srgb, var(--glass-highlight) 8%, transparent);
  }
  .arow.off {
    opacity: 0.7;
  }
  .name {
    display: flex;
    gap: 6px;
    align-items: center;
    min-width: 0;
    text-align: left;
  }
  .sub {
    padding-left: 22px;
  }
  .caret {
    width: 12px;
    color: var(--text-faint);
  }
  .tags {
    display: flex;
    gap: 4px;
    overflow: hidden;
  }
  .icon {
    padding: 4px 6px;
  }
  .small {
    font-size: 12px;
  }
  .empty {
    padding: 40px;
    text-align: center;
  }
  .modal-wrap {
    position: fixed;
    inset: 0;
    z-index: 60;
    display: grid;
    place-items: center;
    background: color-mix(in srgb, var(--bg) 40%, transparent);
  }
  .modal {
    width: min(720px, 92vw);
    max-height: 86vh;
    overflow-y: auto;
    padding: 24px;
  }
  .modal h2 {
    margin: 0 0 12px;
    font-size: 20px;
  }
  .mfoot {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 16px;
  }
</style>
