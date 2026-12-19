// Formatting helpers (pure, unit-tested).

export function bytes(n: number | null | undefined): string {
  if (n === null || n === undefined || Number.isNaN(n)) return '—';
  const u = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let v = Math.abs(n);
  let i = 0;
  while (v >= 1024 && i < u.length - 1) {
    v /= 1024;
    i++;
  }
  const s = i === 0 ? String(Math.round(v)) : v >= 100 ? v.toFixed(0) : v.toFixed(1);
  return `${n < 0 ? '-' : ''}${s} ${u[i]}`;
}

export function parseTs(s: string | null | undefined): number | null {
  if (!s) return null;
  const t = Date.parse(s);
  return Number.isNaN(t) ? null : t;
}

/** Short relative time: 5m, 3h, 12d, 2y. */
export function ago(s: string | null | undefined, now = Date.now()): string | null {
  const t = parseTs(s);
  if (t === null) return null;
  const d = Math.max(0, (now - t) / 1000);
  if (d < 3600) return `${Math.floor(d / 60)}m`;
  if (d < 86400) return `${Math.floor(d / 3600)}h`;
  if (d < 86400 * 365) return `${Math.floor(d / 86400)}d`;
  return `${(d / (86400 * 365)).toFixed(1)}y`;
}

export function date(s: string | null | undefined, locale = 'en'): string {
  const t = parseTs(s);
  if (t === null) return '—';
  return new Date(t).toLocaleDateString(locale === 'vi' ? 'vi-VN' : 'en-GB', { year: 'numeric', month: 'short', day: 'numeric' });
}

/** Rows to render for a virtual list window. */
export function visibleRange(scrollTop: number, viewport: number, rowHeight: number, count: number, overscan = 6): [number, number] {
  const start = Math.max(0, Math.floor(scrollTop / rowHeight) - overscan);
  const end = Math.min(count, Math.ceil((scrollTop + viewport) / rowHeight) + overscan);
  return [start, Math.max(start, end)];
}
