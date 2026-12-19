import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { DEFAULT_SORT, appType, clickSort, effectiveSort, formatSorts, parseSorts, removeSort, sortApps } from '../src/lib/appsort';
import { buildApiPrompt, firstTable, section } from '../src/lib/aiprompt';

const guide = readFileSync(new URL('../../docs/AI_GUIDE.md', import.meta.url), 'utf8');

describe('apps type + multi-key sort', () => {
  it('maps kind and tags to a type', () => {
    expect(appType({ kind: 'app', tags: [] })).toBe('app');
    expect(appType({ kind: 'runtime', tags: ['library'] })).toBe('runtime');
    expect(appType({ kind: 'package', tags: ['kernel'] })).toBe('kernel');
    expect(appType({ kind: 'package', tags: ['service'] })).toBe('service');
    expect(appType({ kind: 'package' })).toBe('package');
  });

  const apps = [
    { display_name: 'b', source: 'apt', total_bytes: 10, last_used_at: null },
    { display_name: 'a', source: 'snap', total_bytes: 10, last_used_at: '2026-01-01T00:00:00Z' },
    { display_name: 'c', source: 'apt', total_bytes: 50, last_used_at: '2026-06-01T00:00:00Z' },
  ];
  const names = (v: any[]) => v.map((a) => a.display_name).join('');

  it('sorts by a primary then a secondary key', () => {
    expect(names(sortApps(apps, [{ key: 'total', dir: 'desc' }, { key: 'name', dir: 'desc' }]))).toBe('cba');
    expect(names(sortApps(apps, [{ key: 'source', dir: 'asc' }, { key: 'total', dir: 'desc' }]))).toBe('cba');
  });

  it('puts unknown dates last in both directions', () => {
    expect(names(sortApps(apps, [{ key: 'last_used', dir: 'asc' }]))).toBe('acb');
    expect(names(sortApps(apps, [{ key: 'last_used', dir: 'desc' }]))).toBe('cab');
  });

  it('stacks header clicks in click order (D-41)', () => {
    // First click replaces the implicit default: that column is the primary key.
    let s = clickSort([], 'name');
    expect(s).toEqual([{ key: 'name', dir: 'asc' }]);
    // A new header appends a level with its default direction.
    s = clickSort(s, 'size');
    expect(s).toEqual([{ key: 'name', dir: 'asc' }, { key: 'size', dir: 'desc' }]);
    // The same header flips its direction in place.
    s = clickSort(s, 'name');
    expect(s).toEqual([{ key: 'name', dir: 'desc' }, { key: 'size', dir: 'desc' }]);
    expect(removeSort(s, 0)).toEqual([{ key: 'size', dir: 'desc' }]);
    // Clicking the default key on an empty stack flips it instead of doing nothing.
    expect(clickSort([], 'total')).toEqual([{ key: 'total', dir: 'asc' }]);
    expect(effectiveSort([])).toEqual(DEFAULT_SORT);
  });

  it('reads and writes the saved apps_sort setting', () => {
    expect(parseSorts(['name:asc', 'bogus:desc', 'name:desc', 'size:sideways', 'total:desc'])).toEqual([
      { key: 'name', dir: 'asc' },
      { key: 'total', dir: 'desc' },
    ]);
    expect(parseSorts(undefined)).toEqual([]);
    expect(formatSorts([{ key: 'last_used', dir: 'desc' }])).toEqual(['last_used:desc']);
  });
});

describe('API prompt', () => {
  const p = buildApiPrompt(guide, { restUrl: 'http://127.0.0.1:7878/', token: '' });

  it('contains every tool of the guide table', () => {
    const tools = [...firstTable(section(guide, 4)).matchAll(/^\| `([a-z_]+)`/gm)].map((m) => m[1]);
    expect(tools.length).toBeGreaterThan(10);
    for (const tool of tools) expect(p).toContain(`\`${tool}\``);
  });

  it('has rules, workflow, connection and the REST URL with a token placeholder', () => {
    expect(p).toContain('Read the cache first. Do not scan.');
    expect(p).toContain('execute_plan');
    expect(p).toContain('slens mcp');
    expect(p).toContain('Base URL: http://127.0.0.1:7878\n');
    expect(p).toContain('Bearer <TOKEN>');
  });

  it('leaves out the long real-output sections', () => {
    expect(p).not.toContain('Real session');
    expect(p).not.toContain('pl_026882b5e56c');
  });
});
