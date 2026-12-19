// Global UI state (Svelte 5 runes).
import { get, loadAllApps, type Boot } from './api';
import { translate, type Key, type Locale } from './i18n';
import { BUILTIN_THEMES, applyTheme, effectiveMode, type Theme } from './themes';

export type Route = 'overview' | 'apps' | 'dev' | 'ram' | 'cleanup' | 'settings';

export const ui = $state({
  route: 'overview' as Route,
  boot: null as Boot | null,
  locale: 'en' as Locale,
  status: null as any,
  summary: null as any,
  snapshot: null as any,
  apps: [] as any[],
  appsMeta: null as any,
  appsLoading: false,
  reclaim: null as any,
  plans: [] as any[],
  settings: null as any,
  importedThemes: [] as Theme[],
  previewTheme: null as Theme | null,
  selectedId: null as string | null,
  progress: null as any,
  wallpaper: null as string | null,
  toasts: [] as { id: number; text: string; kind: 'ok' | 'err' }[],
  prefersDark: true,
  reducedMotion: false,
});

export function t(key: Key, params?: Record<string, string | number>): string {
  return translate(ui.locale, key, params);
}

let toastId = 0;
export function toast(text: string, kind: 'ok' | 'err' = 'ok') {
  const id = ++toastId;
  ui.toasts.push({ id, text, kind });
  setTimeout(() => {
    const i = ui.toasts.findIndex((x) => x.id === id);
    if (i >= 0) ui.toasts.splice(i, 1);
  }, kind === 'err' ? 7000 : 3500);
}

export function errText(e: any): string {
  if (!e) return t('common.error');
  const reasons = Array.isArray(e.reasons) && e.reasons.length ? `: ${e.reasons.join('; ')}` : '';
  return `${e.error ?? String(e)}${reasons}`;
}

export function allThemes(): Theme[] {
  return [...BUILTIN_THEMES, ...ui.importedThemes.filter((t) => !BUILTIN_THEMES.some((b) => b.id === t.id))];
}

export function currentTheme(): Theme {
  if (ui.previewTheme) return ui.previewTheme;
  const id = ui.settings?.theme ?? 'aurora';
  return allThemes().find((t) => t.id === id) ?? BUILTIN_THEMES[0];
}

export function themeApply() {
  const th = currentTheme();
  const mode = effectiveMode(th, ui.settings?.appearance ?? 'auto', ui.prefersDark);
  applyTheme(document.documentElement, th, mode, ui.previewTheme ? undefined : ui.settings?.accent || undefined);
}

export async function loadStatus() {
  ui.status = await get('/v1/status');
}

export async function loadSummary() {
  ui.summary = await get('/v1/summary');
}

export async function loadSnapshot() {
  ui.snapshot = (await get('/v1/overview?format=json')).data;
}

export async function loadApps() {
  ui.appsLoading = true;
  try {
    const r = await loadAllApps();
    ui.apps = r.apps;
    ui.appsMeta = r.meta;
  } finally {
    ui.appsLoading = false;
  }
}

export async function loadReclaim() {
  ui.reclaim = (await get('/v1/reclaimable')).data;
}

export async function loadPlans() {
  ui.plans = (await get('/v1/plans?limit=50')).plans;
}

export async function loadSettings() {
  ui.settings = await get('/v1/settings');
  ui.locale = ui.settings.language === 'vi' ? 'vi' : 'en';
  const th = await get('/v1/themes');
  ui.importedThemes = th.themes ?? [];
}

export async function reloadAll() {
  await Promise.allSettled([loadStatus(), loadSummary(), loadSnapshot(), loadReclaim(), loadPlans()]);
  await loadApps().catch(() => {});
}
