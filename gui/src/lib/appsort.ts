// Apps view: type classification and multi-key sort (pure, unit-tested).

export const SORT_KEYS = ['total', 'size', 'data', 'name', 'last_used', 'installed', 'source'] as const;
export type SortKey = (typeof SORT_KEYS)[number];
export type Dir = 'asc' | 'desc';
export interface SortSpec {
  key: SortKey;
  dir: Dir;
}

export const APP_TYPES = ['app', 'service', 'cli', 'library', 'kernel', 'runtime', 'base', 'package'] as const;
export type AppType = (typeof APP_TYPES)[number];

/** Map the model's `kind` (app, package, runtime, base) and static tags to one type. */
export function appType(a: { kind?: string; tags?: string[] }): AppType {
  const tags = a.tags ?? [];
  if (a.kind === 'runtime') return 'runtime';
  if (a.kind === 'base') return 'base';
  for (const t of ['kernel', 'library', 'service', 'cli'] as const) if (tags.includes(t)) return t;
  return a.kind === 'app' ? 'app' : 'package';
}

/** Default direction when the user picks a key: big/new first, names A-Z. */
export const defaultDir = (k: SortKey): Dir => (k === 'name' || k === 'source' ? 'asc' : 'desc');

/** Order used while the user has chosen none (an empty stack). */
export const DEFAULT_SORT: SortSpec[] = [{ key: 'total', dir: 'desc' }];

export const effectiveSort = (stack: SortSpec[]): SortSpec[] => (stack.length ? stack : DEFAULT_SORT);

/**
 * Header click (D-41): a key already sorted on flips its direction in place; a new key is
 * appended as the next level. The first click on an empty stack replaces the implicit default,
 * so the first column clicked is the primary key.
 */
export function clickSort(stack: SortSpec[], key: SortKey): SortSpec[] {
  const eff = effectiveSort(stack);
  if (eff.some((s) => s.key === key)) return eff.map((s) => (s.key === key ? { key, dir: s.dir === 'asc' ? 'desc' : 'asc' } : s));
  return [...stack, { key, dir: defaultDir(key) }];
}

export const removeSort = (stack: SortSpec[], i: number): SortSpec[] => stack.filter((_, j) => j !== i);

/** Read the saved `apps_sort` setting (`["name:asc", …]`); unknown keys and repeats are dropped. */
export function parseSorts(v: unknown): SortSpec[] {
  const out: SortSpec[] = [];
  for (const s of Array.isArray(v) ? v : []) {
    const [key, dir] = String(s).split(':');
    if ((SORT_KEYS as readonly string[]).includes(key) && (dir === 'asc' || dir === 'desc') && !out.some((o) => o.key === key))
      out.push({ key: key as SortKey, dir });
  }
  return out;
}

export const formatSorts = (stack: SortSpec[]): string[] => stack.map((s) => `${s.key}:${s.dir}`);

const time = (s: string | null | undefined): number | null => {
  if (!s) return null;
  const n = Date.parse(s);
  return Number.isNaN(n) ? null : n;
};

function value(a: any, k: SortKey): number | string | null {
  switch (k) {
    case 'total':
      return a.total_bytes ?? 0;
    case 'size':
      return a.size_on_disk ?? 0;
    case 'data':
      return (a.user_data_size ?? 0) + (a.cache_size ?? 0);
    case 'name':
      return String(a.display_name ?? '').toLowerCase();
    case 'source':
      return String(a.source ?? '');
    case 'last_used':
      return time(a.last_used_at);
    case 'installed':
      return time(a.installed_at);
  }
}

function cmp(a: any, b: any, s: SortSpec): number {
  const x = value(a, s.key);
  const y = value(b, s.key);
  // Unknown values (no date) sort last in both directions.
  if (x === null || y === null) return x === y ? 0 : x === null ? 1 : -1;
  const r = x < y ? -1 : x > y ? 1 : 0;
  return s.dir === 'asc' ? r : -r;
}

/** Sort a copy by the keys in order; ties fall through to the next key, then to name. */
export function sortApps<T>(apps: T[], specs: SortSpec[]): T[] {
  const all: SortSpec[] = [...specs, { key: 'name', dir: 'asc' }];
  return [...apps].sort((a, b) => {
    for (const s of all) {
      const r = cmp(a, b, s);
      if (r) return r;
    }
    return 0;
  });
}
