# Tidemark brand kit

Quota drains while agents work and comes back on a clock. That is a tide. A tidemark is the line water leaves to show how high it reached.

The product name is Tidemark. Current identifiers are `com.sehaz.tidemark`, `tidemark-quota.exe`, and `tidemark-native`; legacy installs are migrated once at boot.

## Palette

| Name | Hex | Use |
|---|---|---|
| Ink | `#24272A` | Text, the popover hero card, the wordmark. |
| Stone | `#BBB5AE` | Failed-ring track, muted chrome. |
| Sand | `#E6DFD7` | App-icon tile ground, Settings window grays. |
| Mist | `#8BA8B6` | Light crest of the wave. |
| Slate | `#5B717F` | Retired: no brand SVG uses it; formerly the UI accent. |
| Fluent | `#0078D4` | UI accent: healthy rings and bars, selection underline, Settings accent, text caret. |
| Fluent light | `#4CC2FF` | Healthy band on the dark hero card and the pace line's OK tone. |

Ink, Stone, Sand, Fluent and Fluent light are `BRAND_*` in `theme.rs`; Mist lives only in the brand SVGs, and Slate is retired from the UI. The UI accent and the mark palette are separate. Cream, amber and red unchanged.

## Mark

The mark is a two-tone wave: a light mist-blue crest riding over a darker slate swell, with a sliver of air between them. There is no ring and no flat waterline. Both variants share the same two paths on a `40 0 294 126` viewBox:

- **Light variant (`tidemark-mark.svg`):** crest `#B9CCD6` → `#8BA8B6`, swell `#6E818D` → `#3F4A53`.
- **Dark variant (`tidemark-mark-dark.svg`):** pale crest `#D3E0E7` → `#A4BCC8`, warm light swell `#F1ECE6` → `#CFC7BE`, for dark bars.

Fills are subtle linear gradients; nothing else in the brand uses gradients.

The Windows Search blue-to-green gradient is not used in app UI.

## Files

All rasters are generated from the SVGs.

- `tidemark-mark.svg`, `tidemark-mark-dark.svg`: the wave, light and dark.
- `tidemark-mark.png`: light mark raster.
- `tidemark-icon.svg`, `tidemark-icon-256.png`: sand rounded-square tile carrying the wave. The PNG feeds the About block and the Settings window icon.
- `tidemark.ico`: 16, 20, 24, 32, 40, 48, 64, 256. Embedded as resource 1 via `tidemark.rc` (`build.rs`); the tray and the Settings window use it. One sand tile on every taskbar, so there is no dark/light variant to swap.
- `tidemark-wordmark.svg`, `tidemark-wordmark.png`: "Tidemark", capital T, Inter Medium, tracked, outlined glyphs (no font needed to render).
- `tidemark-banner.png`: 1280×640 sand ground with the mark above "Tidemark" and the tracked line "AI AGENT QUOTA · ON YOUR TASKBAR". Social preview.

The per-size `tidemark-mark-{16..256}.png` and `-dark-*` exports are deleted.

## Do / don't

- Do use the wave as drawn; the crest stays above the swell with air between.
- Do keep gradients inside the brand SVGs only. App UI stays flat.
- Don't animate the tray icon, and don't make the mark a live gauge. Live levels belong to the pill and popover, where they are labeled.
- Don't put text, numbers, or a status dot in the mark.
- Don't recolor the mark outside the two variants.
