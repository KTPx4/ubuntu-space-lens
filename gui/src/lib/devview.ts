// Dev view: filters, multi-key sort, rows and selection (pure, unit-tested).

export const DEV_SORT_KEYS = ['total', 'selected', 'name', 'modified', 'type'] as const;
export type DevSortKey = (typeof DEV_SORT_KEYS)[number];
export type Dir = 'asc' | 'desc';
export interface DevSort {
  key: DevSortKey;
  dir: Dir;
}

/** Display names of the stack ids the server uses (proper nouns, not translated). */
export const STACK_NAMES: Record<string, string> = {
  node: 'Node.js',
  nextjs: 'Next.js',
  angular: 'Angular',
  nuxt: 'Nuxt',
  'spring-boot': 'Spring Boot',
  maven: 'Maven',
  gradle: 'Gradle',
  android: 'Android',
  rust: 'Rust',
  python: 'Python',
  dotnet: '.NET',
  php: 'PHP',
  flutter: 'Flutter',
  dart: 'Dart',
  cpp: 'C/C++',
};
export const stackName = (s: string) => STACK_NAMES[s] ?? s;

export const defaultDevDir = (k: DevSortKey): Dir => (k === 'name' || k === 'type' ? 'asc' : 'desc');

/** Bytes of the folders that are checked in `sel`. */
export function selectedBytes(p: any, sel: Record<string, boolean>): number {
  return (p.artifacts ?? []).filter((a: any) => sel[a.id]).reduce((n: number, a: any) => n + (a.bytes ?? 0), 0);
}

function value(p: any, k: DevSortKey, sel: Record<string, boolean>): number | string | null {
  switch (k) {
    case 'total':
      return p.total_bytes ?? 0;
    case 'selected':
      return selectedBytes(p, sel);
    case 'name':
      return String(p.name ?? '').toLowerCase();
    case 'type':
      return String(p.project_type ?? '');
    case 'modified': {
      const t = p.last_modified ? Date.parse(p.last_modified) : NaN;
      return Number.isNaN(t) ? null : t;
    }
  }
}

/** Sort a copy by the keys in order, then by path. Unknown dates sort last. */
export function sortProjects<T>(list: T[], specs: DevSort[], sel: Record<string, boolean> = {}): T[] {
  return [...list].sort((a: any, b: any) => {
    for (const s of specs) {
      const x = value(a, s.key, sel);
      const y = value(b, s.key, sel);
      if (x === null || y === null) {
        if (x !== y) return x === null ? 1 : -1;
        continue;
      }
      const r = x < y ? -1 : x > y ? 1 : 0;
      if (r) return s.dir === 'asc' ? r : -r;
    }
    return String(a.path).localeCompare(String(b.path));
  });
}

export interface DevFilter {
  q?: string;
  type?: string;
  minSize?: number;
  hideActive?: boolean;
}

export function filterProjects<T>(list: T[], f: DevFilter): T[] {
  const needle = (f.q ?? '').trim().toLowerCase();
  return list.filter((p: any) => {
    if (needle && !String(p.path).toLowerCase().includes(needle)) return false;
    if (f.type && !(p.types ?? []).includes(f.type)) return false;
    if (f.minSize && (p.total_bytes ?? 0) < f.minSize) return false;
    if (f.hideActive && p.active) return false;
    return true;
  });
}

export type DevRow = { kind: 'project'; id: string; p: any } | { kind: 'artifact'; id: string; p: any; a: any };

/** Project rows, each followed by its folders when expanded. */
export function devRows(projects: any[], open: Record<string, boolean>): DevRow[] {
  const out: DevRow[] = [];
  for (const p of projects) {
    out.push({ kind: 'project', id: p.id, p });
    if (open[p.id]) for (const a of p.artifacts ?? []) out.push({ kind: 'artifact', id: a.id, p, a });
  }
  return out;
}

/** Selection the server suggests: deletable, high confidence, project not active. */
export function defaultSelection(projects: any[]): Record<string, boolean> {
  const sel: Record<string, boolean> = {};
  for (const p of projects) for (const a of p.artifacts ?? []) if (a.default_selected) sel[a.id] = true;
  return sel;
}

/** Tri-state of a project checkbox over its deletable folders. */
export function projectState(p: any, sel: Record<string, boolean>): 'all' | 'some' | 'none' {
  const d = (p.artifacts ?? []).filter((a: any) => a.deletable);
  const n = d.filter((a: any) => sel[a.id]).length;
  return n === 0 ? 'none' : n === d.length ? 'all' : 'some';
}

/** Click on a project checkbox: all deletable folders on, or all off when they already are. */
export function toggleProject(p: any, sel: Record<string, boolean>): Record<string, boolean> {
  const next = { ...sel };
  const on = projectState(p, sel) !== 'all';
  for (const a of p.artifacts ?? []) {
    if (!a.deletable) continue;
    if (on) next[a.id] = true;
    else delete next[a.id];
  }
  return next;
}
