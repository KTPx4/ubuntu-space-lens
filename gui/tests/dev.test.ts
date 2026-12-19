import { describe, expect, it } from 'vitest';
import { defaultSelection, devRows, filterProjects, projectState, selectedBytes, sortProjects, stackName, toggleProject } from '../src/lib/devview';
import { en, vi } from '../src/lib/i18n';

const art = (id: string, bytes: number, extra: any = {}) => ({ id, name: id, bytes, deletable: true, default_selected: true, ...extra });
const projects = [
  { id: 'p1', name: 'web', path: '/h/code/web', types: ['nextjs', 'node'], project_type: 'nextjs', total_bytes: 300, active: false, last_modified: '2026-01-01T00:00:00Z',
    artifacts: [art('a1', 200), art('a2', 100, { default_selected: false, confidence: 'medium' })] },
  { id: 'p2', name: 'api', path: '/h/code/api', types: ['rust'], project_type: 'rust', total_bytes: 500, active: true, last_modified: '2026-06-01T00:00:00Z',
    artifacts: [art('b1', 500, { default_selected: false })] },
  { id: 'p3', name: 'lib', path: '/h/code/lib', types: ['python'], project_type: 'python', total_bytes: 50, active: false, last_modified: null,
    artifacts: [art('c1', 50, { deletable: false, default_selected: false, blocked: 'tracked' })] },
];
const ids = (v: any[]) => v.map((p) => p.id).join(',');

describe('dev view', () => {
  it('filters by text, type, size and activity', () => {
    expect(ids(filterProjects(projects, { q: 'WEB' }))).toBe('p1');
    expect(ids(filterProjects(projects, { type: 'node' }))).toBe('p1');
    expect(ids(filterProjects(projects, { minSize: 100 }))).toBe('p1,p2');
    expect(ids(filterProjects(projects, { hideActive: true }))).toBe('p1,p3');
  });

  it('sorts by several keys; unknown dates last', () => {
    expect(ids(sortProjects(projects, [{ key: 'total', dir: 'desc' }]))).toBe('p2,p1,p3');
    expect(ids(sortProjects(projects, [{ key: 'name', dir: 'asc' }]))).toBe('p2,p3,p1');
    expect(ids(sortProjects(projects, [{ key: 'modified', dir: 'asc' }]))).toBe('p1,p2,p3');
    expect(ids(sortProjects(projects, [{ key: 'modified', dir: 'desc' }]))).toBe('p2,p1,p3');
    const sel = defaultSelection(projects);
    expect(ids(sortProjects(projects, [{ key: 'selected', dir: 'desc' }, { key: 'total', dir: 'asc' }], sel))).toBe('p1,p3,p2');
  });

  it('starts from the server default selection and toggles whole projects', () => {
    const sel = defaultSelection(projects);
    expect(Object.keys(sel)).toEqual(['a1']);
    expect(selectedBytes(projects[0], sel)).toBe(200);
    expect(projectState(projects[0], sel)).toBe('some');
    const all = toggleProject(projects[0], sel);
    expect(projectState(projects[0], all)).toBe('all');
    expect(projectState(projects[0], toggleProject(projects[0], all))).toBe('none');
    // Folders that are not deletable never get selected.
    expect(toggleProject(projects[2], {})).toEqual({});
  });

  it('expands project rows into folder rows', () => {
    const rows = devRows(projects, { p1: true });
    expect(rows.map((r) => r.id)).toEqual(['p1', 'a1', 'a2', 'p2', 'p3']);
    expect(rows[1].kind).toBe('artifact');
  });

  it('names stacks and translates every dev key', () => {
    expect(stackName('spring-boot')).toBe('Spring Boot');
    expect(stackName('zig')).toBe('zig');
    const keys = Object.keys(en).filter((k) => k.startsWith('dev.'));
    expect(keys.length).toBeGreaterThan(40);
    for (const k of keys) expect((vi as any)[k], k).toBeTruthy();
  });
});
