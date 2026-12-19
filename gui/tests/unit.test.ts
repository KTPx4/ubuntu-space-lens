import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { BUILTIN_THEMES, COLOR_TOKENS, NUMBER_TOKENS, validateTheme, resolveTokens, effectiveMode, toCssVars, exportTheme } from '../src/lib/themes';
import { en, vi, translate } from '../src/lib/i18n';
import { bytes, ago, visibleRange } from '../src/lib/format';

const docs = new URL('../../docs/', import.meta.url);

describe('themes', () => {
  it('ships at least 6 valid built-in themes', () => {
    expect(BUILTIN_THEMES.map((t) => t.name)).toEqual(['Aurora', 'Graphite', 'Sunset', 'Mint', 'Mono Light', 'Midnight']);
    for (const t of BUILTIN_THEMES) {
      const r = validateTheme(exportTheme(t));
      expect(r.ok, JSON.stringify(r)).toBe(true);
    }
  });

  it('accepts the documented example', () => {
    const r = validateTheme(readFileSync(new URL('themes/example.json', docs), 'utf8'));
    expect(r.ok).toBe(true);
  });

  it('rejects the invalid example with every error listed', () => {
    const r = validateTheme(readFileSync(new URL('themes/invalid-example.json', docs), 'utf8'));
    expect(r.ok).toBe(false);
    if (!r.ok) {
      const text = r.errors.join('\n');
      for (const needle of ["unknown key 'css'", "'id'", "'name'", "'version'", 'tokens.dark.bg', 'tokens.dark.accent', 'tokens.dark.radius', "unknown token 'font'"]) {
        expect(text).toContain(needle);
      }
    }
  });

  it('rejects non-JSON, oversized and CSS injection', () => {
    expect(validateTheme('not json').ok).toBe(false);
    expect(validateTheme('{"id":"a","x":"' + 'y'.repeat(20000) + '"}').ok).toBe(false);
    const inj = { id: 'x', name: 'X', version: 1, appearance: 'dark', tokens: { dark: { bg: '#000000;} body{display:none' } } };
    expect(validateTheme(JSON.stringify(inj)).ok).toBe(false);
  });

  it('matches docs/theme.schema.json token list', () => {
    const schema = JSON.parse(readFileSync(new URL('theme.schema.json', docs), 'utf8'));
    const props = Object.keys(schema.$defs.tokenMap.properties).sort();
    expect(props).toEqual([...COLOR_TOKENS, ...Object.keys(NUMBER_TOKENS)].sort());
  });

  it('resolves modes and css vars', () => {
    const mono = BUILTIN_THEMES.find((t) => t.id === 'mono-light')!;
    expect(effectiveMode(mono, 'dark', true)).toBe('light');
    const aurora = BUILTIN_THEMES[0];
    expect(effectiveMode(aurora, 'auto', false)).toBe('light');
    expect(effectiveMode(aurora, 'auto', true)).toBe('dark');
    const vars = toCssVars(resolveTokens(aurora, 'dark'), '#ff0000');
    expect(vars['--accent']).toBe('#ff0000');
    expect(vars['--radius']).toBe('22px');
    expect(vars['--saturate']).toBe('170%');
  });
});

describe('i18n', () => {
  it('vi has every en key and no extra keys', () => {
    expect(Object.keys(vi).sort()).toEqual(Object.keys(en).sort());
    for (const [k, v] of Object.entries(vi)) expect(v, k).not.toBe('');
  });
  it('fills params', () => {
    expect(translate('vi', 'apps.days', { n: 90 })).toBe('không dùng ≥ 90 ngày');
    expect(translate('en', 'plans.frees', { bytes: '2 GiB' })).toBe('Frees about 2 GiB');
  });
});

describe('format', () => {
  it('bytes', () => {
    expect(bytes(0)).toBe('0 B');
    expect(bytes(1536)).toBe('1.5 KiB');
    expect(bytes(5 * 2 ** 30)).toBe('5.0 GiB');
    expect(bytes(null)).toBe('—');
  });
  it('ago', () => {
    const now = Date.parse('2026-12-19T00:00:00Z');
    expect(ago('2026-12-18T01:00:00Z', now)).toBe('23h');
    expect(ago('2026-12-09T00:00:00Z', now)).toBe('10d');
    expect(ago(null, now)).toBeNull();
  });
  it('virtual range renders only the window', () => {
    expect(visibleRange(0, 460, 46, 5000, 8)).toEqual([0, 18]);
    expect(visibleRange(46 * 1000, 460, 46, 5000, 8)).toEqual([992, 1018]);
    expect(visibleRange(46 * 4995, 460, 46, 5000, 8)).toEqual([4987, 5000]);
  });
});
