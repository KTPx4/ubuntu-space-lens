// All data goes through the Tauri `api` command (Unix socket or in-process).
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export interface ApiError {
  code: number;
  error: string;
  reasons?: string[];
}

export async function api<T = any>(method: 'GET' | 'POST' | 'PUT' | 'DELETE', path: string, body?: unknown): Promise<T> {
  try {
    return (await invoke('api', { method, path, body: body ?? null })) as T;
  } catch (e: any) {
    const err: ApiError = typeof e === 'object' && e && 'error' in e ? e : { code: 500, error: String(e) };
    throw err;
  }
}

export const get = <T = any>(path: string) => api<T>('GET', path);
export const post = <T = any>(path: string, body: unknown = {}) => api<T>('POST', path, body);

export const enc = (id: string) => encodeURIComponent(id);

export interface Boot {
  version: string;
  daemon: boolean;
  route: string | null;
  bench: string | null;
  home: string;
  import_theme_text: string | null;
  flags: string | null;
}

export const boot = () => invoke<Boot>('boot');
export const wallpaper = () => invoke<string | null>('wallpaper');
export const ready = (stage: string) => invoke('ready', { stage, rects: testRects() });

/** Positions of [data-testid] elements (CSS px), for UI automation tests. */
export function testRects(): Record<string, { x: number; y: number; w: number; h: number }> {
  const out: Record<string, { x: number; y: number; w: number; h: number }> = {};
  if (typeof document === 'undefined') return out;
  document.querySelectorAll<HTMLElement>('[data-testid]').forEach((el) => {
    const r = el.getBoundingClientRect();
    if (r.width > 0) out[el.dataset.testid!] = { x: r.x, y: r.y, w: r.width, h: r.height };
  });
  return out;
}
export const benchReport = (report: unknown) => invoke('bench_report', { report });
export const exportTheme = (id: string, jsonText: string) => invoke<string>('export_theme', { id, jsonText });

export const exportPrompt = (text: string) => invoke<string>('export_prompt', { text });

export function onProgress(cb: (p: any) => void) {
  return listen('scan-progress', (e) => cb(e.payload));
}

export const APP_FIELDS =
  'id,display_name,name,source,version,kind,total_bytes,size_on_disk,user_data_size,cache_size,last_used_at,last_used_source,installed_at,installed_at_source,tags,update_available,new_version,protected';

/** Load every app (paged, 500 per request). */
export async function loadAllApps(): Promise<{ apps: any[]; meta: any }> {
  let cursor: string | null = null;
  const apps: any[] = [];
  let meta: any = null;
  do {
    const q: string = `/v1/apps?limit=500&sort=total&fields=${APP_FIELDS}${cursor ? `&cursor=${enc(cursor)}` : ''}`;
    const r: any = await get(q);
    apps.push(...r.data);
    meta = r.meta;
    cursor = r.meta.next_cursor ?? null;
  } while (cursor);
  return { apps, meta };
}
