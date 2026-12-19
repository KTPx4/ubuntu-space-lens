// Pure helpers for the RAM view (unit-tested).

export type RamTab = 'groups' | 'processes' | 'units';

export interface RamRow {
  key: string;
  name: string;
  sub: string;
  count?: number;
  bytes: number;
  cpu?: number | null;
  pid?: number;
  group?: string;
  manager?: string;
  protected: boolean;
  reason?: string | null;
  via?: string | null;
  id?: string;
}

/** Rows of one tab from a `GET /v1/ram` sample, filtered by a search text. */
export function ramRows(data: any, tab: RamTab, q = ''): RamRow[] {
  if (!data) return [];
  const needle = q.trim().toLowerCase();
  let rows: RamRow[];
  if (tab === 'groups') {
    rows = (data.groups ?? []).map((g: any) => ({
      key: g.id,
      id: g.id,
      name: g.name,
      sub: g.app_id ?? g.units?.[0] ?? '',
      count: g.processes,
      bytes: g.rss_bytes,
      cpu: g.cpu_percent,
      protected: g.protected,
      reason: g.protected_reason,
      via: g.stop_via,
    }));
  } else if (tab === 'processes') {
    rows = (data.processes ?? []).map((p: any) => ({
      key: `${p.pid}:${p.starttime}`,
      pid: p.pid,
      name: p.name,
      sub: p.exe ?? '',
      group: p.group,
      bytes: p.rss_bytes,
      cpu: p.cpu_percent,
      protected: p.protected,
      reason: p.protected_reason,
    }));
  } else {
    rows = (data.units ?? []).map((u: any) => ({
      key: `${u.manager}:${u.name}`,
      id: u.name,
      name: u.label,
      sub: u.name,
      count: u.processes,
      bytes: u.memory_bytes,
      manager: u.manager,
      protected: u.protected,
      reason: u.protected_reason,
    }));
  }
  if (!needle) return rows;
  return rows.filter((r) => `${r.name} ${r.sub} ${r.group ?? ''} ${r.pid ?? ''}`.toLowerCase().includes(needle));
}

/** Chip colour for the PSI pressure level. */
export function pressureClass(level: string): string {
  return level === 'high' ? 'bad' : level === 'medium' ? 'warn' : level === 'low' ? 'accent' : 'good';
}

/** CPU column text in whole percent (finer steps would repaint the list on every poll). */
export function cpuText(c: number | null | undefined): string {
  if (c === null || c === undefined) return '—';
  return `${Math.round(c)}%`;
}

/**
 * What the list shows, as one string. The view keeps the previous sample while
 * this is unchanged, so a poll that changes nothing visible touches no DOM and
 * paints no frame.
 */
export function ramSig(data: any, tab: RamTab, fmt: (n: number) => string): string {
  if (!data) return '';
  const o = data[tab === 'groups' ? 'groups_other' : `${tab}_other`];
  const head = `${data.counts?.processes}|${data.counts?.groups}|${o ? `${o.count}|${fmt(o.bytes)}` : ''}|${(data.suggestions ?? []).map((s: any) => s.group).join(',')}`;
  return [head, ...ramRows(data, tab).map((r) => `${r.key}|${r.name}|${fmt(r.bytes)}|${cpuText(r.cpu)}|${r.count ?? ''}|${r.protected}`)].join('\n');
}
