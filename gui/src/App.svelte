<script lang="ts">
  import { onMount } from 'svelte';
  import { fly } from 'svelte/transition';
  import { backOut } from 'svelte/easing';
  import { boot, wallpaper, ready, onProgress, post } from './lib/api';
  import { ui, t, toast, errText, themeApply, loadSettings, loadStatus, loadSummary, loadSnapshot, loadReclaim, loadPlans, loadApps, reloadAll, type Route } from './lib/state.svelte';
  import { ago } from './lib/format';
  import Icon from './components/Icon.svelte';
  import Overview from './views/Overview.svelte';
  import Apps from './views/Apps.svelte';
  import Dev from './views/Dev.svelte';
  import Ram from './views/Ram.svelte';
  import Cleanup from './views/Cleanup.svelte';
  import Settings from './views/Settings.svelte';
  import AppDrawer from './views/AppDrawer.svelte';
  import Titlebar from './components/Titlebar.svelte';

  const nav: { id: Route; icon: string }[] = [
    { id: 'overview', icon: 'overview' },
    { id: 'apps', icon: 'apps' },
    { id: 'dev', icon: 'dev' },
    { id: 'ram', icon: 'ram' },
    { id: 'cleanup', icon: 'cleanup' },
    { id: 'settings', icon: 'settings' },
  ];
  let started = performance.now();
  let error = $state<string | null>(null);

  onMount(() => {
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const rm = window.matchMedia('(prefers-reduced-motion: reduce)');
    ui.prefersDark = mq.matches;
    ui.reducedMotion = rm.matches;
    mq.addEventListener('change', (e) => {
      ui.prefersDark = e.matches;
      themeApply();
    });
    rm.addEventListener('change', (e) => (ui.reducedMotion = e.matches));
    themeApply();
    (async () => {
      try {
        ui.boot = await boot();
        for (const f of (ui.boot.flags ?? '').split(/\s+/).filter((x) => /^[a-z-]{1,24}$/.test(x))) {
          document.documentElement.classList.add(`f-${f}`);
        }
        const r = ui.boot.route ?? '';
        if (r.startsWith('drawer:')) {
          ui.route = 'apps';
          ui.selectedId = r.slice(7);
        } else if (['overview', 'apps', 'dev', 'ram', 'cleanup', 'settings'].includes(r)) ui.route = r as Route;
        await loadSettings();
        themeApply();
        // First paint from cache: summary + snapshot are tiny.
        await Promise.allSettled([loadStatus(), loadSummary(), loadSnapshot()]);
        requestAnimationFrame(() => ready(`first-paint ${Math.round(performance.now() - started)}ms-in-webview`));
        await Promise.allSettled([loadApps(), loadReclaim(), loadPlans()]);
        requestAnimationFrame(() => ready('all-data'));
        if (ui.settings?.wallpaper_background) {
          ui.wallpaper = await wallpaper().catch(() => null);
          requestAnimationFrame(() => ready(ui.wallpaper ? 'wallpaper' : 'no-wallpaper'));
        }
      } catch (e) {
        error = errText(e);
      }
    })();
    const un = onProgress((p) => {
      ui.progress = p;
      if (p?.phase === 'idle') {
        ui.progress = null;
        reloadAll();
      }
    });
    const poll = setInterval(() => loadStatus().catch(() => {}), 15000);
    return () => {
      un.then((f) => f());
      clearInterval(poll);
    };
  });

  $effect(() => {
    if (ui.settings && !ui.settings.wallpaper_background) ui.wallpaper = null;
    else if (ui.settings?.wallpaper_background && !ui.wallpaper) wallpaper().then((w) => (ui.wallpaper = w)).catch(() => {});
  });
  $effect(() => {
    document.documentElement.classList.toggle('reduced', ui.reducedMotion);
    document.documentElement.lang = ui.locale;
  });

  async function refresh() {
    try {
      const r = await post('/v1/refresh', { scope: 'all', wait: false });
      ui.progress = { phase: 'metadata', done: 0, total: 1, message: t('common.scanning') };
      if (r.finished || !ui.boot?.daemon) {
        await post('/v1/refresh', { scope: 'apps', wait: true }).catch(() => {});
        ui.progress = null;
        await reloadAll();
      }
    } catch (e) {
      toast(errText(e), 'err');
    }
  }

  const meta = $derived(ui.status?.meta);
  const pct = $derived(ui.progress?.total ? Math.round((ui.progress.done / ui.progress.total) * 100) : 0);
</script>

<div class="backdrop {ui.wallpaper ? 'wall' : ''}" style={ui.wallpaper ? `background-image: url("${ui.wallpaper}")` : ''}></div>
<div class="backdrop-tint"></div>
<div class="noise"></div>

<Titlebar />

<div class="shell">
  <nav class="glass sidebar">
    <div class="brand"><img src="/icon.svg" alt="" /> SpaceLens</div>
    {#each nav as n}
      <button class="nav-btn {ui.route === n.id ? 'active' : ''}" onclick={() => (ui.route = n.id)} data-testid="nav-{n.id}">
        <Icon name={n.icon} />{t(`nav.${n.id}` as any)}
      </button>
    {/each}
    <div class="side-foot">
      {#if ui.progress}
        <div class="small">{t('common.scanning')} {ui.progress.phase}</div>
        <div class="progress"><div style="width:{pct}%"></div></div>
      {:else if meta}
        <div class="small {meta.stale ? 'warn' : 'muted'}">{meta.stale ? t('common.stale') : t('common.fresh')}</div>
        <div class="faint small">{meta.as_of ? t('common.ago', { n: ago(meta.as_of) ?? '' }) : ''}</div>
      {/if}
      {#if ui.boot && !ui.boot.daemon}<div class="faint tiny">{t('common.daemon_off')}</div>{/if}
      <div class="faint tiny">v{ui.boot?.version ?? ''}</div>
    </div>
  </nav>

  <main class="main">
    <header class="glass topbar">
      <h1>{t(`nav.${ui.route}` as any)}</h1>
      <button class="btn small" onclick={refresh} disabled={!!ui.progress}><Icon name="refresh" />{t('common.refresh')}</button>
    </header>
    <div class="view">
      {#if error}
        <div class="glass card"><b>{t('common.error')}</b><p class="muted">{error}</p></div>
      {:else if ui.route === 'overview'}
        <Overview />
      {:else if ui.route === 'apps'}
        <Apps />
      {:else if ui.route === 'dev'}
        <Dev />
      {:else if ui.route === 'ram'}
        <Ram />
      {:else if ui.route === 'cleanup'}
        <Cleanup />
      {:else if ui.settings}
        <Settings />
      {/if}
    </div>
  </main>
</div>

<AppDrawer />

<div class="toasts">
  {#each ui.toasts as tt (tt.id)}
    <div class="glass overlay toast {tt.kind}" transition:fly={{ y: 20, duration: ui.reducedMotion ? 0 : 300, easing: backOut }}>{tt.text}</div>
  {/each}
</div>

<style>
  .side-foot {
    margin-top: auto;
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px;
  }
  .small {
    font-size: 12.5px;
  }
  .tiny {
    font-size: 11px;
  }
  .warn {
    color: var(--warning);
  }
</style>
