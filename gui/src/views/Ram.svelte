<script lang="ts">
  import { untrack } from 'svelte';
  import { fade, fly } from 'svelte/transition';
  import { backOut } from 'svelte/easing';
  import { get, post, ready, benchReport } from '../lib/api';
  import { bytes } from '../lib/format';
  import { ui, t, toast, errText } from '../lib/state.svelte';
  import { cpuText, pressureClass, ramRows, ramSig, type RamTab } from '../lib/ram';
  import VirtualList from '../components/VirtualList.svelte';
  import PlanView from '../components/PlanView.svelte';
  import Icon from '../components/Icon.svelte';

  // Live data, polled only while this view is mounted and the window is visible:
  // totals every second, the list every two seconds (one request carries both).
  let tab = $state<RamTab>('groups');
  let q = $state('');
  let totals = $state<any>(null);
  let data = $state<any>(null);
  let err = $state<string | null>(null);
  let plan = $state<any>(null);
  let lastReq = $state<any>(null);
  let busy = $state(false);
  let inflight = false;
  let sig = '';
  let tsig = '';

  const view = $derived(tab === 'groups' ? 'groups' : tab);
  async function poll(withList: boolean) {
    if (inflight || document.visibilityState !== 'visible') return;
    inflight = true;
    try {
      const v = view;
      const r = await get(`/v1/ram?view=${withList ? v : 'totals'}&limit=100`);
      // Assign only what changed on screen: an unchanged poll touches no DOM.
      const tt = r.data.totals;
      const ts = `${bytes(tt.used_bytes)}|${bytes(tt.available_bytes)}|${bytes(tt.cached_bytes)}|${bytes(tt.swap_used_bytes)}|${Math.round((tt.used_bytes / tt.total_bytes) * 100)}|${tt.pressure?.level}|${tt.pressure?.some_avg10?.toFixed(1)}`;
      if (ts !== tsig) {
        tsig = ts;
        totals = tt;
      }
      // A list answer for a tab that is no longer shown is dropped.
      if (withList && v === view) {
        const ls = `${v}\n${ramSig(r.data, tab, bytes)}`;
        if (ls !== sig) {
          sig = ls;
          data = r.data;
        }
      }
      if (err) err = null;
    } catch (e) {
      err = errText(e);
    } finally {
      inflight = false;
    }
  }

  $effect(() => {
    void view; // re-run (and reload the list) when the tab changes
    untrack(() => {
      data = null;
      sig = '';
    });
    let n = 0;
    untrack(() => poll(true)).then(() => requestAnimationFrame(() => ready('ram').catch(() => {})));
    const id = setInterval(() => poll(++n % 2 === 0), 1000);
    const vis = () => document.visibilityState === 'visible' && poll(true);
    document.addEventListener('visibilitychange', vis);
    return () => {
      clearInterval(id);
      document.removeEventListener('visibilitychange', vis);
    };
  });

  const rows = $derived(ramRows(data, tab, q));
  const other = $derived(data?.[tab === 'groups' ? 'groups_other' : `${tab}_other`]);
  const usedPct = $derived(totals?.total_bytes ? Math.round((totals.used_bytes / totals.total_bytes) * 100) : 0);
  const swapPct = $derived(totals?.swap_total_bytes ? Math.round((totals.swap_used_bytes / totals.swap_total_bytes) * 100) : 0);
  const level = $derived(totals?.pressure?.level ?? 'none');

  async function stop(req: any) {
    busy = true;
    try {
      lastReq = req;
      plan = await post('/v1/ram/stop', req);
    } catch (e) {
      toast(errText(e), 'err');
    } finally {
      busy = false;
    }
  }
  const targetOf = (r: any) => (tab === 'groups' ? { groups: [r.id] } : tab === 'processes' ? { pids: [r.pid] } : { units: [r.id] });
  const canForce = $derived(
    !!plan && ['failed', 'partial'].includes(plan.status) && (plan.steps ?? []).some((s: any) => ['stop_processes', 'stop_user_units'].includes(s.action)) && !lastReq?.force,
  );
  function closePlan() {
    plan = null;
    poll(true);
  }
  const dur = $derived(ui.reducedMotion ? 0 : 260);

  // Benchmark hook (SPACELENS_BENCH=ram): frame gaps while the view polls, for 30 s.
  $effect(() => {
    if (ui.boot?.bench !== 'ram') return;
    const frames: number[] = [];
    let last = 0;
    let start = 0;
    let raf = 0;
    const step = (ts: number) => {
      if (!start) start = ts;
      if (last) frames.push(ts - last);
      last = ts;
      if (ts - start < 30000) raf = requestAnimationFrame(step);
      else {
        const s = [...frames].sort((a, b) => a - b);
        const p = (x: number) => +(s[Math.min(s.length - 1, Math.floor(s.length * x))] ?? 0).toFixed(2);
        benchReport({ view: 'ram', frames: frames.length, p50_ms: p(0.5), p95_ms: p(0.95), max_ms: p(1), over_33ms: frames.filter((f) => f > 33.4).length, duration_ms: Math.round(ts - start) });
      }
    };
    const t0 = setTimeout(() => (raf = requestAnimationFrame(step)), 2000);
    return () => {
      clearTimeout(t0);
      cancelAnimationFrame(raf);
    };
  });
</script>

<div class="ram">
  <div class="cards">
    <section class="glass card stat" data-testid="ram-used">
      <div class="l">{t('ram.used')}</div>
      <div class="v">{bytes(totals?.used_bytes)}</div>
      <div class="meter" role="img" aria-label={t('ram.used_of', { used: bytes(totals?.used_bytes), total: bytes(totals?.total_bytes) })}>
        <span style="width:{usedPct}%"></span>
      </div>
      <div class="muted small">{t('ram.used_of', { used: `${usedPct}%`, total: bytes(totals?.total_bytes) })}</div>
    </section>
    <section class="glass card stat">
      <div class="l">{t('ram.available')}</div>
      <div class="v">{bytes(totals?.available_bytes)}</div>
      <div class="muted small">{t('ram.cached', { bytes: bytes(totals?.cached_bytes) })}</div>
    </section>
    <section class="glass card stat">
      <div class="l">{t('ram.swap')}</div>
      <div class="v">{bytes(totals?.swap_used_bytes)}</div>
      <div class="meter"><span style="width:{swapPct}%"></span></div>
      <div class="muted small">{t('ram.of_total', { total: bytes(totals?.swap_total_bytes) })}</div>
    </section>
    <section class="glass card stat">
      <div class="l">{t('ram.pressure')}</div>
      <div class="v"><span class="chip {pressureClass(level)}">{t(`ram.pressure.${level}` as any)}</span></div>
      <div class="muted small" title={t('ram.pressure_help')}>{totals?.pressure ? t('ram.pressure_avg', { n: totals.pressure.some_avg10.toFixed(1) }) : t('ram.no_psi')}</div>
    </section>
  </div>

  {#if data?.suggestions?.length && tab === 'groups'}
    <div class="glass card hints" data-testid="ram-suggestions">
      <b>{t('ram.suggest_title')}</b>
      {#each data.suggestions as s (s.group)}
        <div class="hint">
          <span>{t('ram.suggest', { name: s.name, bytes: bytes(s.rss_bytes), min: Math.floor(s.idle_seconds / 60) })}</span>
          <button class="btn small" disabled={busy} onclick={() => stop({ groups: [s.group] })}>{t('ram.stop')}</button>
        </div>
      {/each}
    </div>
  {/if}

  <div class="glass toolbar">
    <div class="seg" role="tablist">
      {#each [['groups', 'ram.tab.apps'], ['processes', 'ram.tab.processes'], ['units', 'ram.tab.services']] as [id, key]}
        <button role="tab" aria-selected={tab === id} class="btn small {tab === id ? 'primary' : ''}" data-testid="ram-tab-{id}" onclick={() => (tab = id as RamTab)}>{t(key as any)}</button>
      {/each}
    </div>
    <input type="search" placeholder={t('ram.search')} bind:value={q} style="flex:1; min-width:160px" />
    <span class="faint small">{data ? t('ram.counts', { p: data.counts.processes, g: data.counts.groups }) : ''}</span>
  </div>

  <div class="glass flat table">
    <div class="thead cols {tab}">
      {#if tab === 'processes'}<span class="num">PID</span>{/if}
      <span>{t('ram.col.name')}</span>
      {#if tab !== 'processes'}<span class="num">{t('ram.col.procs')}</span>{:else}<span>{t('ram.col.group')}</span>{/if}
      <span class="num" title={t('ram.approx_note')}>{tab === 'units' ? t('ram.col.memory') : t('ram.col.rss')}</span>
      {#if tab !== 'units'}<span class="num">CPU</span>{:else}<span>{t('ram.col.manager')}</span>{/if}
      <span></span>
    </div>
    <div class="tbody">
      {#if err && !data}
        <div class="empty muted">{err}</div>
      {:else if !data}
        <div class="empty muted">{t('common.loading')}</div>
      {:else}
        <VirtualList items={rows} key={(r: any) => r.key} rowHeight={44}>
          {#snippet row(r: any)}
            <div class="cols {tab} line">
              {#if tab === 'processes'}<span class="num mono faint">{r.pid}</span>{/if}
              <span class="ellipsis" title={r.sub}><b>{r.name}</b> <span class="faint mono">{r.sub}</span></span>
              {#if tab !== 'processes'}<span class="num">{r.count}</span>{:else}<span class="ellipsis faint small">{r.group}</span>{/if}
              <span class="num">{bytes(r.bytes)}</span>
              {#if tab !== 'units'}<span class="num muted">{cpuText(r.cpu)}</span>{:else}<span><span class="chip">{t(`ram.manager.${r.manager}` as any)}</span></span>{/if}
              <span class="act">
                {#if r.protected}
                  <span class="chip" title={r.reason ?? ''}><Icon name="shield" size={12} />{t('ram.protected')}</span>
                {:else}
                  <button class="btn small" disabled={busy} data-testid="ram-stop-{r.key}" onclick={() => stop(targetOf(r))} title={r.via ? t(`ram.via.${r.via}` as any) : ''}>{t('ram.stop')}</button>
                {/if}
              </span>
            </div>
          {/snippet}
        </VirtualList>
      {/if}
    </div>
    <div class="foot faint small">
      {#if other}<span>{t('ram.more', { n: other.count, bytes: bytes(other.bytes) })}</span>{/if}
      <span>{tab === 'units' ? t('ram.unit_note') : t('ram.approx_note')}</span>
    </div>
  </div>
</div>

{#if plan}
  <div class="modal-wrap" transition:fade={{ duration: dur / 2 }}>
    <div class="glass overlay modal" transition:fly={{ y: 30, duration: dur, easing: backOut }}>
      <PlanView {plan} onchange={(p) => (plan = p)} />
      <div class="mfoot">
        {#if canForce}
          <button class="btn danger" data-testid="ram-force" disabled={busy} onclick={() => stop({ ...lastReq, force: true })}><Icon name="x" />{t('ram.force_stop')}</button>
        {/if}
        <button class="btn" onclick={closePlan}>{t('common.close')}</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .ram {
    height: 100%;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .cards {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 12px;
  }
  .stat .l {
    font-size: 12px;
    color: var(--text-faint);
    text-transform: uppercase;
    letter-spacing: 0.5px;
  }
  .stat .v {
    font-size: 22px;
    font-weight: 750;
    margin: 4px 0 6px;
  }
  .meter {
    height: 6px;
    border-radius: 3px;
    background: color-mix(in srgb, var(--text-faint) 25%, transparent);
    overflow: hidden;
    margin-bottom: 6px;
  }
  .meter span {
    display: block;
    height: 100%;
    background: var(--accent);
  }
  .hints {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .hint {
    display: flex;
    justify-content: space-between;
    gap: 10px;
    align-items: center;
    font-size: 13px;
  }
  .toolbar {
    display: flex;
    gap: 8px;
    align-items: center;
    padding: 10px 12px;
    flex-wrap: wrap;
  }
  .seg {
    display: flex;
    gap: 4px;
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
    grid-template-columns: minmax(220px, 3fr) 70px 100px 80px 120px;
    gap: 10px;
    align-items: center;
  }
  .cols.processes {
    grid-template-columns: 70px minmax(180px, 2fr) minmax(120px, 1.4fr) 100px 80px 120px;
  }
  .cols.units {
    grid-template-columns: minmax(220px, 3fr) 70px 100px 90px 120px;
  }
  .line {
    width: 100%;
    padding: 0 12px;
    border-bottom: 1px solid color-mix(in srgb, var(--glass-border) 50%, transparent);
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
  .act {
    display: flex;
    justify-content: flex-end;
  }
  .foot {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    padding: 8px 12px 2px;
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
  .mfoot {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 16px;
  }
</style>
