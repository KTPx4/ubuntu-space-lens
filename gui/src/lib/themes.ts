// Theme engine: design tokens -> CSS variables. Mirrors
// crates/slens-core/src/theme.rs and docs/theme.schema.json.

export const COLOR_TOKENS = [
  'bg', 'bg-gradient-1', 'bg-gradient-2', 'bg-gradient-3', 'glass-bg', 'glass-bg-strong', 'glass-border',
  'glass-highlight', 'glass-shadow', 'text', 'text-muted', 'text-faint', 'accent', 'accent-contrast', 'danger',
  'warning', 'success', 'selection',
] as const;

export const NUMBER_TOKENS: Record<string, [number, number, string]> = {
  radius: [0, 40, 'px'],
  'radius-small': [0, 24, 'px'],
  blur: [0, 60, 'px'],
  saturate: [50, 250, '%'],
  noise: [0, 0.2, ''],
  'shadow-strength': [0, 1, ''],
  specular: [0, 1, ''],
};

export const MAX_THEME_BYTES = 16 * 1024;

export type TokenMap = Record<string, string | number>;
export interface Theme {
  id: string;
  name: string;
  author?: string;
  version: 1;
  appearance: 'light' | 'dark' | 'both';
  tokens: { light?: TokenMap; dark?: TokenMap };
  builtin?: boolean;
}

export const isHexColor = (s: unknown): boolean => typeof s === 'string' && /^#([0-9a-fA-F]{6}|[0-9a-fA-F]{8})$/.test(s);

/** Validate theme JSON text. Returns the theme or every problem found. */
export function validateTheme(text: string): { ok: true; theme: Theme } | { ok: false; errors: string[] } {
  const errors: string[] = [];
  if (new TextEncoder().encode(text).length > MAX_THEME_BYTES) {
    return { ok: false, errors: [`file is larger than ${MAX_THEME_BYTES} bytes`] };
  }
  let v: any;
  try {
    v = JSON.parse(text);
  } catch (e) {
    return { ok: false, errors: [`invalid JSON: ${(e as Error).message}`] };
  }
  if (typeof v !== 'object' || v === null || Array.isArray(v)) return { ok: false, errors: ['top level must be an object'] };
  for (const k of Object.keys(v)) {
    if (!['$schema', 'id', 'name', 'author', 'version', 'appearance', 'tokens'].includes(k)) errors.push(`unknown key '${k}'`);
  }
  if (typeof v.id !== 'string' || !/^[a-z0-9-]{1,40}$/.test(v.id)) errors.push("'id' must be 1-40 chars of a-z, 0-9, '-'");
  if (typeof v.name !== 'string' || !v.name.trim() || [...v.name].length > 60 || /[\u0000-\u001f\u007f]/.test(v.name)) {
    errors.push("'name' must be 1-60 printable characters");
  }
  if (v.author !== undefined && (typeof v.author !== 'string' || [...v.author].length > 80)) errors.push("'author' must be a string of at most 80 characters");
  if (v.version !== 1) errors.push("'version' must be 1");
  if (!['light', 'dark', 'both'].includes(v.appearance)) errors.push("'appearance' must be light, dark or both");
  if (typeof v.tokens !== 'object' || v.tokens === null || Array.isArray(v.tokens)) {
    errors.push("'tokens' must be an object with 'light' and/or 'dark'");
  } else {
    for (const [mode, map] of Object.entries<any>(v.tokens)) {
      if (mode !== 'light' && mode !== 'dark') {
        errors.push(`tokens: unknown mode '${mode}' (light|dark)`);
        continue;
      }
      if (typeof map !== 'object' || map === null || Array.isArray(map)) {
        errors.push(`tokens.${mode} must be an object`);
        continue;
      }
      for (const [k, val] of Object.entries(map)) {
        if ((COLOR_TOKENS as readonly string[]).includes(k)) {
          if (!isHexColor(val)) errors.push(`tokens.${mode}.${k}: expected #rrggbb or #rrggbbaa`);
        } else if (k in NUMBER_TOKENS) {
          const [lo, hi] = NUMBER_TOKENS[k];
          if (typeof val !== 'number' || !(val >= lo && val <= hi)) errors.push(`tokens.${mode}.${k}: expected a number in ${lo}..=${hi}`);
        } else {
          errors.push(`tokens.${mode}: unknown token '${k}'`);
        }
      }
    }
    const need = v.appearance === 'both' ? ['light', 'dark'] : v.appearance ? [v.appearance] : [];
    for (const m of need) if (!(m in v.tokens)) errors.push(`appearance '${v.appearance}' requires tokens.${m}`);
  }
  return errors.length ? { ok: false, errors } : { ok: true, theme: v as Theme };
}

const glassDark = (bg: string, a: string, b: string, c: string, accent: string): TokenMap => ({
  bg, 'bg-gradient-1': a, 'bg-gradient-2': b, 'bg-gradient-3': c,
  'glass-bg': '#ffffff14', 'glass-bg-strong': '#ffffff1f', 'glass-border': '#ffffff26', 'glass-highlight': '#ffffff40',
  'glass-shadow': '#00000080', text: '#f4f6fb', 'text-muted': '#c3c9d6', 'text-faint': '#8d95a8', accent,
  'accent-contrast': '#0b0d12', danger: '#ff6b6b', warning: '#ffc857', success: '#5be3a4', selection: accent + '40',
  radius: 22, 'radius-small': 12, blur: 28, saturate: 170, noise: 0.05, 'shadow-strength': 0.45, specular: 0.55,
});
const glassLight = (bg: string, a: string, b: string, c: string, accent: string): TokenMap => ({
  bg, 'bg-gradient-1': a, 'bg-gradient-2': b, 'bg-gradient-3': c,
  'glass-bg': '#ffffff73', 'glass-bg-strong': '#ffffffa6', 'glass-border': '#ffffffb3', 'glass-highlight': '#ffffffe6',
  'glass-shadow': '#1a203030', text: '#141824', 'text-muted': '#4a5265', 'text-faint': '#7b8396', accent,
  'accent-contrast': '#ffffff', danger: '#d93f3f', warning: '#b7791f', success: '#178a5b', selection: accent + '33',
  radius: 22, 'radius-small': 12, blur: 26, saturate: 180, noise: 0.035, 'shadow-strength': 0.22, specular: 0.8,
});

export const BUILTIN_THEMES: Theme[] = [
  { id: 'aurora', name: 'Aurora', version: 1, appearance: 'both', builtin: true,
    tokens: { dark: glassDark('#0b1020', '#1fb6a6', '#6b5cff', '#ff5ca8', '#5ee6d0'), light: glassLight('#eef3fb', '#7fe3d6', '#a99cff', '#ffb3d6', '#0f9d8f') } },
  { id: 'graphite', name: 'Graphite', version: 1, appearance: 'both', builtin: true,
    tokens: { dark: glassDark('#121316', '#3a3d45', '#55585f', '#2a2c31', '#9fb4d9'), light: glassLight('#e9eaee', '#c9ccd4', '#dfe1e6', '#b8bcc6', '#3d5a8a') } },
  { id: 'sunset', name: 'Sunset', version: 1, appearance: 'both', builtin: true,
    tokens: { dark: glassDark('#1a0d16', '#ff7a45', '#e0457b', '#7b3fe4', '#ffb36b'), light: glassLight('#fff1ea', '#ffb08a', '#ff9cc2', '#c6a7ff', '#d9480f') } },
  { id: 'mint', name: 'Mint', version: 1, appearance: 'both', builtin: true,
    tokens: { dark: glassDark('#07140f', '#20c997', '#12b886', '#4dabf7', '#7cf2c2'), light: glassLight('#ecfbf4', '#96f2d7', '#b2f2bb', '#a5d8ff', '#0c8a62') } },
  { id: 'mono-light', name: 'Mono Light', version: 1, appearance: 'light', builtin: true,
    tokens: { light: { ...glassLight('#f5f5f5', '#e6e6e6', '#ffffff', '#dcdcdc', '#222222'), 'glass-bg': '#ffffff99', 'accent-contrast': '#ffffff', saturate: 100, noise: 0.02 } } },
  { id: 'midnight', name: 'Midnight', version: 1, appearance: 'dark', builtin: true,
    tokens: { dark: { ...glassDark('#050816', '#1e3a8a', '#312e81', '#0f766e', '#8ab4ff'), 'glass-bg': '#ffffff0f', blur: 32 } } },
];

/** Pick the token map for a theme and the requested mode (theme may force one). */
export function resolveTokens(theme: Theme, mode: 'light' | 'dark'): TokenMap {
  const t = theme.tokens;
  if (theme.appearance === 'light') return { ...(t.light ?? {}) };
  if (theme.appearance === 'dark') return { ...(t.dark ?? {}) };
  return { ...((mode === 'dark' ? t.dark : t.light) ?? t.dark ?? t.light ?? {}) };
}

/** Effective mode of a theme for the given appearance setting. */
export function effectiveMode(theme: Theme, appearance: string, prefersDark: boolean): 'light' | 'dark' {
  if (theme.appearance === 'light') return 'light';
  if (theme.appearance === 'dark') return 'dark';
  if (appearance === 'light' || appearance === 'dark') return appearance;
  return prefersDark ? 'dark' : 'light';
}

export function toCssVars(tokens: TokenMap, accent?: string): Record<string, string> {
  const base = resolveDefaults(tokens);
  if (accent && isHexColor(accent)) base['accent'] = accent;
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(base)) {
    const unit = NUMBER_TOKENS[k]?.[2] ?? '';
    out[`--${k}`] = typeof v === 'number' ? `${v}${unit}` : String(v);
  }
  return out;
}

function resolveDefaults(tokens: TokenMap): TokenMap {
  // Imported themes may omit tokens; fall back to Aurora dark/light values.
  const isLight = typeof tokens.text === 'string' && luminance(String(tokens.text)) < 0.4;
  const fallback = resolveTokens(BUILTIN_THEMES[0], isLight ? 'light' : 'dark');
  return { ...fallback, ...tokens };
}

export function luminance(hex: string): number {
  const h = hex.replace('#', '');
  const [r, g, b] = [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16) / 255);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function applyTheme(el: HTMLElement, theme: Theme, mode: 'light' | 'dark', accent?: string) {
  const vars = toCssVars(resolveTokens(theme, mode), accent);
  for (const [k, v] of Object.entries(vars)) el.style.setProperty(k, v);
  el.dataset.mode = mode;
  el.dataset.theme = theme.id;
}

export function exportTheme(theme: Theme): string {
  const { builtin: _b, ...rest } = theme;
  return JSON.stringify({ $schema: 'https://spacelens.invalid/theme.schema.json', ...rest }, null, 2);
}
