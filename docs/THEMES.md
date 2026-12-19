# Themes

The GUI's look comes from design tokens (CSS variables). Six themes are built
in; you can import your own as JSON.

| Theme | Modes | Screenshot |
|---|---|---|
| Aurora (default) | light + dark | `docs/screenshots/overview-wallpaper.png`, `docs/screenshots/overview-theme.png` |
| Graphite | light + dark | `docs/screenshots/overview-graphite-dark.png` |
| Sunset | light + dark | `docs/screenshots/overview-sunset-light.png` |
| Mint | light + dark | `docs/screenshots/overview-mint-light.png` |
| Mono Light | light only | `docs/screenshots/apps-mono-light.png` |
| Midnight | dark only | `docs/screenshots/overview-midnight.png` |

Settings → Appearance: theme, mode (auto follows the system), accent colour
override, and the background mode: **Wallpaper** (default, the blurred desktop
wallpaper) or **Theme** (the theme's own colours). The switch applies at once.
The screenshots above, except the Aurora wallpaper one, use Theme mode.

## Liquid Glass on X11

GNOME on X11 (Mutter) cannot blur what is behind a window, so SpaceLens reads
your wallpaper (`org.gnome.desktop.background picture-uri[-dark]`), shrinks it
to 640×360, blurs it once in Rust and paints it as the app background (cached
in `~/.cache/slens/`). Glass panels sit on that: translucent fill, gradient rim,
specular sheen, soft shadow, light noise, large radius, spring motion.
`prefers-reduced-motion` turns motion off. Live `backdrop-filter` blur is used
only for overlays (drawer, dialogs, toasts) to keep scrolling smooth.

## Import / export

Settings → Appearance → **Import theme JSON…** validates the file, shows a live
preview, and saves it only after you press **Keep this theme** (the server
validates it again). **Export current theme** writes
`~/Downloads/spacelens-theme-<id>.json`. CLI: `slens theme validate <file>`,
`slens theme import <file>`, `slens theme list`.

![Valid import, live preview](screenshots/theme-import-valid.png)
![Invalid import, every error listed](screenshots/theme-import-invalid.png)

## Format

Schema: `docs/theme.schema.json` (JSON Schema 2020-12). Example:
`docs/themes/example.json`. A file that fails on purpose:
`docs/themes/invalid-example.json`.

```json
{
  "id": "ocean-glass",
  "name": "Ocean Glass",
  "version": 1,
  "appearance": "both",
  "tokens": {
    "dark":  { "bg": "#04121f", "accent": "#48cae4", "radius": 24, "blur": 30 },
    "light": { "bg": "#eaf6fb", "accent": "#0077b6" }
  }
}
```

Rules (checked by the GUI and by `slens`):

- Max 16 KiB. Only the keys `$schema`, `id`, `name`, `author`, `version`,
  `appearance`, `tokens`. No CSS, no URLs, no other keys.
- `id`: 1–40 chars of `a-z0-9-`. `name`: 1–60 printable chars. `version`: `1`.
- `appearance`: `light`, `dark` or `both` (then both token sets are required).
- Colour tokens are `#rrggbb` or `#rrggbbaa`: `bg`, `bg-gradient-1`, `bg-gradient-2`,
  `bg-gradient-3`, `glass-bg`, `glass-bg-strong`, `glass-border`, `glass-highlight`,
  `glass-shadow`, `text`, `text-muted`, `text-faint`, `accent`, `accent-contrast`,
  `danger`, `warning`, `success`, `selection`.
- Number tokens with ranges: `radius` 0–40, `radius-small` 0–24, `blur` 0–60,
  `saturate` 50–250, `noise` 0–0.2, `shadow-strength` 0–1, `specular` 0–1.
- Missing tokens fall back to Aurora.

Real validation output for the invalid example:

```text
$ slens theme validate docs/themes/invalid-example.json
invalid theme:
  - unknown key 'css'
  - 'id' must be 1-40 chars of a-z, 0-9, '-'
  - 'name' must be 1-60 printable characters
  - 'version' must be 1
  - tokens.dark.accent: expected #rrggbb or #rrggbbaa
  - tokens.dark.bg: expected #rrggbb or #rrggbbaa
  - tokens.dark: unknown token 'font'
  - tokens.dark.radius: expected a number in 0..=40
$ echo $?
4
$ slens theme validate docs/themes/example.json
valid: Ocean Glass (ocean-glass)
```

Imported themes live in `~/.config/slens/themes/<id>.json`.
