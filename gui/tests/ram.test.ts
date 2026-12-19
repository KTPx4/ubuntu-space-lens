import { describe, expect, it } from 'vitest';
import { ramRows, ramSig, cpuText, pressureClass } from '../src/lib/ram';
import { en, vi } from '../src/lib/i18n';

const sample = {
  groups: [
    { id: 'app:apt:firefox', name: 'Firefox', app_id: 'apt:firefox', processes: 14, rss_bytes: 2e9, cpu_percent: 3.2, protected: false, protected_reason: null, stop_via: 'unit', units: ['app-gnome-firefox-1.scope'] },
    { id: 'unit:org.gnome.Shell@x11', name: 'org.gnome.Shell@x11', app_id: null, processes: 2, rss_bytes: 3e8, cpu_percent: null, protected: true, protected_reason: 'gnome-shell is protected', stop_via: null, units: ['org.gnome.Shell@x11.service'] },
  ],
  processes: [{ pid: 42, starttime: 777, name: 'sleep', exe: '/usr/bin/sleep', group: 'proc:sleep', rss_bytes: 1e6, cpu_percent: 0, protected: false, protected_reason: null }],
  units: [{ name: 'app-gnome-google\\x2dchrome-9.scope', label: 'google-chrome', manager: 'user', processes: 12, memory_bytes: 5e8, protected: false, protected_reason: null }],
};

describe('ram view rows', () => {
  it('maps each tab with stable keys and stop targets', () => {
    const g = ramRows(sample, 'groups');
    expect(g.map((r) => [r.key, r.count, r.via, r.protected])).toEqual([
      ['app:apt:firefox', 14, 'unit', false],
      ['unit:org.gnome.Shell@x11', 2, null, true],
    ]);
    const p = ramRows(sample, 'processes');
    expect(p[0]).toMatchObject({ key: '42:777', pid: 42, sub: '/usr/bin/sleep', bytes: 1e6 });
    const u = ramRows(sample, 'units');
    expect(u[0]).toMatchObject({ key: 'user:app-gnome-google\\x2dchrome-9.scope', id: 'app-gnome-google\\x2dchrome-9.scope', name: 'google-chrome' });
  });

  it('filters by name, id, exe and pid; empty before the first sample', () => {
    expect(ramRows(sample, 'groups', 'FIRE').map((r) => r.key)).toEqual(['app:apt:firefox']);
    expect(ramRows(sample, 'processes', '42')).toHaveLength(1);
    expect(ramRows(sample, 'processes', 'nope')).toHaveLength(0);
    expect(ramRows(null, 'groups')).toEqual([]);
  });

  it('signature changes only when something on screen changes', () => {
    const fmt = (n: number) => `${Math.round(n / 1e6)}M`;
    const a = ramSig(sample, 'groups', fmt);
    const b = structuredClone(sample);
    b.groups[0].rss_bytes += 1000; // below display precision
    b.groups[0].cpu_percent = 3.4; // still "3%"
    expect(ramSig(b, 'groups', fmt)).toBe(a);
    b.groups[0].rss_bytes += 5e6;
    expect(ramSig(b, 'groups', fmt)).not.toBe(a);
    expect([cpuText(null), cpuText(0.2), cpuText(3.6)]).toEqual(['—', '0%', '4%']);
  });

  it('colours pressure levels and has every label in both languages', () => {
    expect(['none', 'low', 'medium', 'high'].map(pressureClass)).toEqual(['good', 'accent', 'warn', 'bad']);
    const keys = Object.keys(en).filter((k) => k.startsWith('ram.') || k === 'nav.ram');
    expect(keys.length).toBeGreaterThan(30);
    for (const k of keys) expect((vi as Record<string, string>)[k], k).toBeTruthy();
  });
});
