<script lang="ts">
  import { api, get, post, exportTheme } from '../lib/api';
  import { ui, t, toast, errText, allThemes, currentTheme, themeApply } from '../lib/state.svelte';
  import { validateTheme, exportTheme as themeJson, resolveTokens, type Theme } from '../lib/themes';
  import Icon from '../components/Icon.svelte';
  import guide from '../../../docs/AI_GUIDE.md?raw';
  import { buildApiPrompt, DEFAULT_REST_URL } from '../lib/aiprompt';
  import { exportPrompt } from '../lib/api';
  import DevSettings from './DevSettings.svelte';

  let restUrl = $state(DEFAULT_REST_URL);
  const prompt = $derived(buildApiPrompt(guide, { restUrl, token: '' }));
  async function copyPrompt() {
    try {
      await navigator.clipboard.writeText(prompt);
      toast(t('settings.prompt_copied'));
    } catch (e) {
      toast(String(e), 'err');
    }
  }
  async function savePrompt() {
    try {
      toast(t('settings.exported', { path: await exportPrompt(prompt) }));
    } catch (e) {
      toast(String(e), 'err');
    }
  }

  let s = $state<any>(structuredClone($state.snapshot(ui.settings)));
  let importErrors = $state<string[]>([]);
  let tokens = $state<any[]>([]);
  let newToken = $state({ name: '', read: true, propose: true, execute: false });
  let createdSecret = $state<string | null>(null);
  let fileInput = $state<HTMLInputElement>();

  async function save(patch: Record<string, unknown> = {}) {
    Object.assign(s, patch);
    try {
      ui.settings = await api('PUT', '/v1/settings', s);
      ui.locale = ui.settings.language === 'vi' ? 'vi' : 'en';
      themeApply();
      toast(t('common.saved'));
    } catch (e) {
      toast(errText(e), 'err');
    }
  }

  async function loadTokens() {
    try {
      tokens = (await get('/v1/tokens')).tokens;
    } catch {
      tokens = [];
    }
  }
  loadTokens();

  async function onFile(e: Event) {
    const f = (e.target as HTMLInputElement).files?.[0];
    if (!f) return;
    importErrors = [];
    if (f.size > 16 * 1024) {
      importErrors = ['file is larger than 16 KiB'];
      return;
    }
    importText(await f.text());
    if (fileInput) fileInput.value = '';
  }

  function importText(text: string) {
    importErrors = [];
    const r = validateTheme(text);
    if (!r.ok) {
      importErrors = r.errors;
      toast(t('settings.import_bad'), 'err');
      return;
    }
    // Live preview first; keep it only after the server validates and stores it.
    ui.previewTheme = r.theme;
    themeApply();
    toast(t('settings.preview', { name: r.theme.name }));
  }
  if (ui.boot?.import_theme_text) importText(ui.boot.import_theme_text);

  async function keepPreview() {
    const th = ui.previewTheme;
    if (!th) return;
    try {
      await post('/v1/themes', JSON.stringify(th));
      ui.importedThemes = (await get('/v1/themes')).themes;
      ui.previewTheme = null;
      await save({ theme: th.id });
      toast(t('settings.import_ok', { name: th.name }));
    } catch (e) {
      importErrors = (e as any).reasons ?? [errText(e)];
    }
  }

  function cancelPreview() {
    ui.previewTheme = null;
    themeApply();
  }

  async function doExport() {
    const th = currentTheme();
    try {
      const path = await exportTheme(th.id, themeJson(th));
      toast(t('settings.exported', { path }));
    } catch (e) {
      toast(String(e), 'err');
    }
  }

  async function createToken() {
    const scopes = ['read', 'propose', 'execute'].filter((k) => (newToken as any)[k]);
    try {
      const r = await post('/v1/tokens', { name: newToken.name, scopes, days: 90 });
      createdSecret = r.token;
      newToken.name = '';
      loadTokens();
    } catch (e) {
      toast(errText(e), 'err');
    }
  }
  async function revoke(name: string) {
    try {
      await api('DELETE', `/v1/tokens/${encodeURIComponent(name)}`);
      loadTokens();
    } catch (e) {
      toast(errText(e), 'err');
    }
  }
  const swatch = (th: Theme) => {
    const tk = resolveTokens(th, ui.prefersDark ? 'dark' : 'light');
    return `background: radial-gradient(circle at 30% 30%, ${tk['bg-gradient-1']}, transparent 60%), radial-gradient(circle at 70% 70%, ${tk['bg-gradient-2']}, transparent 60%), ${tk.bg}; border-color: ${tk.accent}`;
  };
</script>

<div class="st">
  <section class="glass card">
    <h2>{t('settings.appearance')}</h2>
    {#if ui.previewTheme}
      <div class="preview panel">
        <span>{t('settings.preview', { name: ui.previewTheme.name })}</span>
        <button class="btn small primary" onclick={keepPreview}><Icon name="check" />{t('settings.keep')}</button>
        <button class="btn small" onclick={cancelPreview}>{t('common.cancel')}</button>
      </div>
    {/if}
    <div class="themes">
      {#each allThemes() as th (th.id)}
        <button class="theme {s.theme === th.id && !ui.previewTheme ? 'on' : ''}" onclick={() => save({ theme: th.id })} data-testid="theme-{th.id}">
          <span class="sw" style={swatch(th)}></span>
          <span>{th.name}</span>
          <span class="faint small">{th.builtin ? th.appearance : 'imported'}</span>
        </button>
      {/each}
    </div>
    <div class="rowf">
      <label>{t('settings.mode')}
        <select bind:value={s.appearance} onchange={() => save()}>
          <option value="auto">{t('settings.mode.auto')}</option><option value="light">{t('settings.mode.light')}</option><option value="dark">{t('settings.mode.dark')}</option>
        </select>
      </label>
      <label>{t('settings.accent')}
        <input type="color" value={s.accent || '#5ee6d0'} onchange={(e) => save({ accent: (e.target as HTMLInputElement).value })} />
        <button class="btn small" onclick={() => save({ accent: '' })}>{t('settings.accent_reset')}</button>
      </label>
      <label>{t('settings.language')}
        <select bind:value={s.language} onchange={() => save()}>
          <option value="en">English</option><option value="vi">Tiếng Việt</option>
        </select>
      </label>
    </div>
    <fieldset class="bgmode" data-testid="bg-mode">
      <legend>{t('settings.bg')}</legend>
      <label class="chk"><input type="radio" name="bg" checked={!!s.wallpaper_background} onchange={() => save({ wallpaper_background: true })} /> {t('settings.bg_wallpaper')}</label>
      <label class="chk"><input type="radio" name="bg" checked={!s.wallpaper_background} onchange={() => save({ wallpaper_background: false })} /> {t('settings.bg_theme')}</label>
    </fieldset>
    <p class="faint small">{t('settings.wallpaper_note')}</p>
    <div class="rowf">
      <input bind:this={fileInput} type="file" accept="application/json,.json" onchange={onFile} hidden />
      <button class="btn" onclick={() => fileInput?.click()}>{t('settings.import')}</button>
      <button class="btn" onclick={doExport}>{t('settings.export')}</button>
    </div>
    {#if importErrors.length}
      <ul class="errs" data-testid="theme-errors">{#each importErrors as e}<li>{e}</li>{/each}</ul>
    {/if}
  </section>

  <section class="glass card">
    <h2>{t('settings.tracking')}</h2>
    <label class="chk"><input type="checkbox" bind:checked={s.tracker_enabled} onchange={() => save()} /> {t('settings.tracker')}</label>
    <p class="faint small">{t('settings.restart_note')}</p>
    <div class="nums">
      <label>{t('settings.unused_days')}<input type="number" min="1" max="3650" bind:value={s.unused_days} onchange={() => save()} /></label>
      <label>{t('settings.large_mb')}<input type="number" min="1" bind:value={s.large_threshold_mb} onchange={() => save()} /></label>
      <label>{t('settings.stale_hours')}<input type="number" min="1" bind:value={s.stale_hours} onchange={() => save()} /></label>
      <label>{t('settings.max_cascade')}<input type="number" min="0" bind:value={s.max_cascade} onchange={() => save()} /></label>
    </div>
    <label class="chk"><input type="checkbox" bind:checked={s.check_updates_network} onchange={() => save()} /> {t('settings.network')}</label>
  </section>

  <DevSettings {save} />

  <section class="glass card">
    <h2>{t('settings.tokens')}</h2>
    {#each tokens as tk}
      <div class="tok panel"><b>{tk.name}</b><span class="muted small">{tk.scopes.join(', ')} · {tk.expires_at ?? '∞'}</span><button class="btn small" onclick={() => revoke(tk.name)}>{t('settings.revoke')}</button></div>
    {/each}
    <div class="rowf">
      <input type="text" placeholder={t('settings.token_name')} bind:value={newToken.name} />
      {#each ['read', 'propose', 'execute'] as k}<label class="chk"><input type="checkbox" bind:checked={(newToken as any)[k]} /> {k}</label>{/each}
      <button class="btn" disabled={!newToken.name} onclick={createToken}>{t('settings.token_create')}</button>
    </div>
    {#if createdSecret}<p class="small">{t('settings.token_created')} <code class="mono">{createdSecret}</code></p>{/if}
  </section>

  <section class="glass card" data-testid="api-prompt">
    <h2>{t('settings.prompt')}</h2>
    <p class="faint small">{t('settings.prompt_note')}</p>
    <label class="rowf">{t('settings.prompt_url')} <input type="text" bind:value={restUrl} /></label>
    <textarea class="mono promptbox" readonly rows="8" value={prompt}></textarea>
    <div class="rowf">
      <button class="btn" onclick={copyPrompt} data-testid="prompt-copy"><Icon name="copy" />{t('settings.prompt_copy')}</button>
      <button class="btn" onclick={savePrompt} data-testid="prompt-export">{t('settings.prompt_export')}</button>
    </div>
    <p class="faint small">{t('settings.prompt_token')}</p>
  </section>
</div>

<style>
  .bgmode {
    border: 1px solid var(--glass-border);
    border-radius: var(--radius-small);
    margin: 8px 0;
  }
  .promptbox {
    width: 100%;
    font-size: 11.5px;
    resize: vertical;
  }
  .st {
    display: grid;
    gap: 14px;
    grid-template-columns: 1fr 1fr;
    align-items: start;
  }
  .st > section:first-child {
    grid-row: span 2;
  }
  .themes {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 10px;
    margin-bottom: 14px;
  }
  .theme {
    display: flex;
    flex-direction: column;
    gap: 6px;
    align-items: flex-start;
    padding: 10px;
    border-radius: var(--radius-small);
    border: 1px solid var(--glass-border);
    background: color-mix(in srgb, var(--glass-highlight) 8%, transparent);
    color: inherit;
    font: inherit;
    cursor: pointer;
    transition: transform var(--dur) var(--spring);
  }
  .theme:hover {
    transform: translateY(-2px);
  }
  .theme.on {
    outline: 2px solid var(--accent);
  }
  .sw {
    width: 100%;
    height: 54px;
    border-radius: 10px;
    border: 2px solid;
  }
  .rowf {
    display: flex;
    gap: 12px;
    flex-wrap: wrap;
    align-items: center;
    margin: 10px 0;
  }
  .rowf label,
  .nums label {
    display: flex;
    gap: 8px;
    align-items: center;
    font-size: 13px;
  }
  .nums {
    display: grid;
    grid-template-columns: 1fr;
    gap: 8px;
  }
  .nums input {
    width: 110px;
    margin-left: auto;
  }
  .chk {
    display: flex;
    gap: 8px;
    align-items: center;
    margin: 8px 0;
  }
  .small {
    font-size: 12px;
  }
  .errs {
    color: var(--danger);
    font-size: 12.5px;
  }
  .preview {
    display: flex;
    gap: 8px;
    align-items: center;
    padding: 8px 12px;
    margin-bottom: 12px;
  }
  .preview span {
    flex: 1;
  }
  .tok {
    display: flex;
    gap: 10px;
    align-items: center;
    padding: 8px 10px;
    margin-bottom: 6px;
  }
  .tok span {
    flex: 1;
  }
  input[type='color'] {
    width: 40px;
    height: 30px;
    border: 0;
    background: none;
  }
</style>
