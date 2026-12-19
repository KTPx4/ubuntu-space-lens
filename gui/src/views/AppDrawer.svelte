<script lang="ts">
  import { fly, fade } from 'svelte/transition';
  import { backOut } from 'svelte/easing';
  import { get, post, enc } from '../lib/api';
  import { bytes, date, ago } from '../lib/format';
  import { ui, t, toast, errText, loadApps } from '../lib/state.svelte';
  import Icon from '../components/Icon.svelte';
  import PlanView from '../components/PlanView.svelte';

  let app = $state<any>(null);
  let err = $state<string | null>(null);
  let newTag = $state('');
  let modal = $state<'uninstall' | 'plan' | null>(null);
  let purge = $state('none');
  let plan = $state<any>(null);
  let busy = $state(false);

  async function load(id: string) {
    app = null;
    err = null;
    try {
      app = (await get(`/v1/apps/${enc(id)}`)).data;
    } catch (e) {
      err = errText(e);
    }
  }
  $effect(() => {
    if (ui.selectedId) load(ui.selectedId);
  });

  const close = () => {
    ui.selectedId = null;
    modal = null;
    plan = null;
  };
  const home = $derived(ui.boot?.home ?? '\u0000');
  const short = (p: string) => (p ?? '').replace(home, '~');
  const dur = $derived(ui.reducedMotion ? 0 : 420);

  async function action(path: string, body: unknown, okMsg?: string) {
    busy = true;
    try {
      const r = await post(`/v1/apps/${enc(app.id)}/${path}`, body);
      toast(okMsg ?? (r.path ? short(String(r.path)) : 'OK'));
      await load(app.id);
    } catch (e) {
      toast(errText(e), 'err');
    } finally {
      busy = false;
    }
  }

  async function tagOp(tag: string, action: 'add' | 'rm') {
    try {
      await post(`/v1/apps/${enc(app.id)}/tags`, { tag, action });
      newTag = '';
      await load(app.id);
      loadApps();
    } catch (e) {
      toast(errText(e), 'err');
    }
  }

  async function makePlan(kind: 'uninstall' | 'update') {
    busy = true;
    try {
      plan = await post('/v1/plans', kind === 'uninstall' ? { kind, app_ids: [app.id], purge_data: purge } : { kind, app_ids: [app.id] });
      modal = 'plan';
    } catch (e) {
      toast(errText(e), 'err');
    } finally {
      busy = false;
    }
  }
</script>

{#if ui.selectedId}
  <div class="scrim" transition:fade={{ duration: dur / 2 }} onclick={close} role="presentation"></div>
  <aside class="glass overlay drawer" transition:fly={{ x: 420, duration: dur, easing: backOut, opacity: 1 }} aria-label="app details">
    <button class="btn small closer" onclick={close} aria-label={t('common.close')}><Icon name="x" /></button>
    {#if err}
      <p class="muted">{err}</p>
    {:else if !app}
      <p class="muted">{t('common.loading')}</p>
    {:else}
      <header>
        <h2>{app.display_name}</h2>
        <div class="mono faint">{app.id}</div>
        <p class="muted">{app.summary}</p>
        {#if app.protected}<div class="chip warn"><Icon name="shield" size={12} />{t('drawer.protected', { reason: app.protected_reason })}</div>{/if}
      </header>

      <div class="kv">
        <div><span>{t('drawer.total')}</span><b>{app.total_human}</b></div>
        <div><span>{t('drawer.files')}</span><b>{bytes(app.size_on_disk)}</b></div>
        <div><span>{t('drawer.data')}</span><b>{bytes(app.user_data_size)}</b></div>
        <div><span>{t('drawer.cache')}</span><b>{bytes(app.cache_size)}</b></div>
        <div><span>{t('drawer.version')}</span><b class="ellipsis">{app.version || '—'}</b></div>
        <div><span>{t('drawer.source')}</span><b>{app.source} · {app.kind}</b></div>
        <div><span>{t('drawer.installed')}</span><b>{date(app.installed_at, ui.locale)}</b><em>{app.installed_at_source ?? ''}</em></div>
        <div><span>{t('drawer.last_used')}</span><b>{app.last_used_at ? t('common.ago', { n: ago(app.last_used_at) ?? '' }) : t('common.unknown')}</b><em>{app.last_used_source ?? ''}</em></div>
      </div>
      <p class="faint note">{app.last_used_note}</p>
      {#if app.location}<div class="loc"><span class="muted">{t('drawer.location')}</span> <span class="mono">{short(app.location)}</span></div>{/if}

      <div class="actions">
        {#if app.update_available}<button class="btn primary" disabled={busy} onclick={() => makePlan('update')}><Icon name="update" />{t('drawer.update', { v: app.new_version })}</button>{/if}
        <button class="btn danger" disabled={busy || app.protected} onclick={() => (modal = 'uninstall')}><Icon name="trash" />{t('drawer.uninstall')}</button>
        <button class="btn" disabled={busy} onclick={() => action('open', {}, undefined)}><Icon name="folder" />{t('drawer.open')}</button>
        <button class="btn" disabled={busy} onclick={() => action('shortcut', { action: 'add', target: 'dock' })}><Icon name="dock" />{t('drawer.add_dock')}</button>
        <button class="btn" disabled={busy} onclick={() => action('shortcut', { action: 'remove', target: 'dock' })}>{t('drawer.rm_dock')}</button>
        <button class="btn" disabled={busy} onclick={() => action('shortcut', { action: 'add', target: 'desktop' })}><Icon name="desktop" />{t('drawer.add_desktop')}</button>
        {#if app.desktop_files?.length}<button class="btn" disabled={busy} onclick={() => action('hide', { hidden: true })}><Icon name="hide" />{t('drawer.hide')}</button>{/if}
      </div>

      <section>
        <h3>{t('drawer.tags')}</h3>
        <div class="tagline">
          {#each app.tags as tg}
            <span class="chip {app.user_tags?.includes(tg) ? 'accent' : ''}">{tg}{#if app.user_tags?.includes(tg)}<button class="x" onclick={() => tagOp(tg, 'rm')} aria-label="remove tag">×</button>{/if}</span>
          {/each}
          <form onsubmit={(e) => { e.preventDefault(); if (newTag.trim()) tagOp(newTag.trim().toLowerCase(), 'add'); }}>
            <input type="text" placeholder={t('drawer.add_tag')} bind:value={newTag} maxlength="32" />
          </form>
        </div>
      </section>

      <section>
        <h3>{t('drawer.data_paths')}</h3>
        {#if !app.data_paths?.length}<p class="faint">{t('drawer.no_data')}</p>{/if}
        {#each app.data_paths as d}
          <div class="dp panel">
            <span class="mono ellipsis" title={d.path}>{short(d.path)}</span>
            <span class="num">{bytes(d.bytes)}</span>
            <span class="chip {d.confidence === 'high' ? 'good' : d.confidence === 'medium' ? 'accent' : 'warn'}">{d.confidence}</span>
            <span class="faint small why">{d.kind} · {d.reason}</span>
          </div>
        {/each}
      </section>
    {/if}
  </aside>

  {#if modal && app}
    <div class="modal-wrap" transition:fade={{ duration: dur / 2 }}>
      <div class="glass overlay modal" transition:fly={{ y: 30, duration: dur, easing: backOut }}>
        {#if modal === 'uninstall'}
          <h2>{t('uninstall.title', { name: app.display_name })}</h2>
          <fieldset>
            <legend>{t('uninstall.data')}</legend>
            <label><input type="radio" bind:group={purge} value="none" /> {t('uninstall.keep')}</label>
            <label><input type="radio" bind:group={purge} value="backup" /> {t('uninstall.backup')}</label>
            <label><input type="radio" bind:group={purge} value="delete" /> {t('uninstall.delete')}</label>
          </fieldset>
          <div class="mfoot">
            <button class="btn" onclick={() => (modal = null)}>{t('common.cancel')}</button>
            <button class="btn primary" disabled={busy} onclick={() => makePlan('uninstall')}>{t('uninstall.preview')}</button>
          </div>
        {:else if plan}
          <PlanView {plan} onchange={(p) => { plan = p; if (p.status === 'done') loadApps(); }} />
          <div class="mfoot"><button class="btn" onclick={() => { modal = null; plan = null; }}>{t('common.close')}</button></div>
        {/if}
      </div>
    </div>
  {/if}
{/if}

<style>
  .drawer {
    position: fixed;
    top: 14px;
    right: 14px;
    bottom: 14px;
    width: min(520px, 92vw);
    z-index: 50;
    padding: 22px;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .closer {
    position: absolute;
    top: 14px;
    right: 14px;
    z-index: 3;
  }
  h2 {
    margin: 0 40px 4px 0;
    font-size: 22px;
  }
  h3 {
    margin: 6px 0 8px;
    font-size: 13px;
    text-transform: uppercase;
    letter-spacing: 0.6px;
    color: var(--text-faint);
  }
  header p {
    margin: 8px 0;
  }
  .kv {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 10px 16px;
  }
  .kv div {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .kv span {
    font-size: 11.5px;
    color: var(--text-faint);
    text-transform: uppercase;
    letter-spacing: 0.5px;
  }
  .kv em {
    font-style: normal;
    font-size: 11.5px;
    color: var(--text-faint);
  }
  .note {
    font-size: 12px;
    margin: 0;
  }
  .loc {
    font-size: 12.5px;
    word-break: break-all;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .tagline {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
  }
  .tagline input {
    padding: 4px 10px;
    width: 120px;
    font-size: 12px;
  }
  .x {
    border: 0;
    background: none;
    color: inherit;
    cursor: pointer;
    padding: 0 0 0 2px;
  }
  .dp {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 80px auto;
    gap: 4px 8px;
    padding: 8px 10px;
    margin-bottom: 6px;
    align-items: center;
  }
  .why {
    grid-column: 1 / -1;
  }
  .small {
    font-size: 11.5px;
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
  fieldset {
    border: 1px solid var(--glass-border);
    border-radius: var(--radius-small);
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px;
  }
  fieldset label {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .mfoot {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 16px;
  }
</style>
