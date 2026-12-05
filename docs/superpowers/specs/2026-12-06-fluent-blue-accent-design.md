# Fluent Blue Accent

Date: 2026-12-06
Status: Approved direction A; awaiting spec review

## Problem

Tidemark's healthy-usage accent is sea slate `#5b717f`, while the Windows 11 taskbar icons next to it are Fluent blue: the Start mark in light blue and the Search lens in a blue-to-green gradient. The owner wants Tidemark's accents to match the Windows icons.

The owner chose a **fixed** blue, not the Windows system accent colour, so Tidemark looks the same on every machine.

## Goals

- Healthy usage, selection, and Settings accents use Windows 11 Fluent blue.
- The cream pill, the semantic amber and red bands, and every agent mark keep their current colours.
- The UI stays flat: no gradient in app chrome, no glass, no blur.
- One meaning per colour: blue means healthy or active, amber means warning, red means danger or failure.

## Non-goals

- The Search icon's blue-to-green gradient on the underline or in UI (direction B).
- Dark Fluent surfaces, acrylic depth, or a dark pill (direction C).
- Following the user's Windows accent colour at runtime.
- Recolouring agent marks. A mark's colour never implies quota health.
- Layout, typography, motion, band thresholds, or copy changes.

## Decision

Direction A: swap the accent only.

The blue-to-green gradient stays out of app UI. If it is wanted at all, it belongs inside the brand wave SVG, never on a quota gauge or the selection underline.

## Token mapping

All changes are in `tidemark-native/src/model/theme.rs`. Every UI call site reads these tokens, so no call site changes.

| Token | Current | New | Roles |
|---|---|---|---|
| `BRAND_FLUENT` | does not exist | `0x0078d4` | New. The Windows 11 blue for light surfaces. |
| `BRAND_FLUENT_LIGHT` | does not exist | `0x4cc2ff` | New. The Windows 11 light blue for the dark hero card. |
| `ACCENT` | `BRAND_SLATE` | `BRAND_FLUENT` | Healthy band in rings and light meters, and the text field's caret and selection. |
| `SELECTION` | `BRAND_SLATE` | `BRAND_FLUENT` | The pill's selection underline, and the selected popover row's wash (`alpha(SELECTION, ROW_SELECTED_ALPHA)`). |
| `SETTINGS_ACCENT` | `BRAND_SLATE` | `BRAND_FLUENT` | Settings buttons, focus, and tinted controls. |
| `SETTINGS_SWITCH_ON` | `BRAND_SLATE` | `BRAND_FLUENT` | The enabled Settings switch. |
| `DARK_OK` | `BRAND_MIST` | `BRAND_FLUENT_LIGHT` | Healthy band on the dark hero card, the dark meter fill, and the pace line's `PaceTone::Ok`. |
| `BRAND_SLATE` | `0x5b717f` | removed | Was only used by `SELECTION`, `ACCENT`, and the Settings accents. The wave keeps its sea colours inside the brand SVGs. |
| `BRAND_MIST` | `0x8ba8b6` | removed | Was only used by `DARK_OK`. |

`WARN`, `DANGER`, `TRACK`, `CARD_DARK`, `SURFACE`, and every neutral stay as they are. The `QuotaBand::Green` variant keeps its name; it names the healthy band, not a colour.

## Surface behaviour

### Taskbar pill

- A healthy mark's two ring arcs are Fluent blue. Arc length still means remaining headroom.
- The selected mark's underline is Fluent blue.
- A failed mark keeps the stone track and the 5 px red dot.
- Waiting marks keep their half opacity.
- `+N` and the hover readout keep their current text colours.

### Agent quota popover

- The hero card's ring and meter use `#4cc2ff` on ink.
- Main rows use `#0078d4` for a healthy meter.
- The pace line's OK tone becomes light blue. Amber and red tones are unchanged.
- The selected row's wash becomes blue-tinted at the same alpha.
- Percent-left text, resets, labels, and reasons keep their current colours.

### Settings and text field

- The Settings accent, enabled switch, and focus tint use `#0078d4`.
- The text field's caret and selection use `#0078d4`.

## Contrast and accessibility

Measured WCAG ratios:

| Pair | Ratio | Use |
|---|---|---|
| `#0078d4` on `#faf8f5` (cream) | 4.27:1 | Rings, meters, underline, switch: non-text UI, passes 3:1 |
| `#0078d4` on `#ffffff` (Settings card) | 4.53:1 | Settings accent |
| `#4cc2ff` on `#24272a` (ink) | 7.48:1 | Hero ring and meter |
| `#0078d4` on `#e2e0dd` (track) | 3.44:1 | Ring over its track, passes 3:1 |
| `#bb641c` on `#faf8f5` (warn, unchanged) | 4.00:1 | Warning band |
| `#dc2626` on `#faf8f5` (danger, unchanged) | 4.56:1 | Danger band and failed dot |

Rules:

- Blue is never used for body or small text. Text stays ink or muted; `#0078d4` on cream is below 4.5:1.
- Blue, amber, and red are never distinguished by hue alone. Each reading also carries its percent, label, and position.
- Green is not introduced as an accent. The Search gradient is out of app UI.

## What does not change

- The warm cream pill and its hairline.
- The 70% amber and 90% red band thresholds.
- Agent marks: Claude's published orange, Kiro's and Qoder's own pixels, and the pill ink for the rest.
- The failed state: stone track plus one red dot, never a full ring.
- Popover geometry, row layout, type, and the motion system.
- No new dependency.

## Documentation updates

- `DESIGN.md`: update the front-matter colour values for selection, usage-normal, hero-healthy, and the Settings accent; update the prose that calls healthy usage "slate water".
- `BRAND.md`: keep the sea palette for the wave mark, and add Fluent blue as the UI accent with its light variant. State that the UI accent and the mark palette are separate now.
- `AGENTS.md` Learned User Preferences: replace "Healthy usage reads slate water" and "The selection underline is slate" with the Fluent blue wording.

## Verification

- `cargo fmt --all -- --check`, `cargo check --locked --all-targets`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`, `cargo build --release --locked` in `tidemark-native`.
- Existing tests assert against `theme::ACCENT` and `theme::DARK_OK`, not literal hex, so they should pass unchanged.
- Run the app and check: a healthy mark, a selected mark, the hero card, a warning row, a failed row, the Settings switch, and the text field caret.
- No quota crate changes; `crates/tidemark-quota` does not draw UI.

## Risks

- Blue can read as "informational" or "selected" as well as "healthy". Mitigation: blue always means healthy or active in this UI, and every reading also carries a number and label.
- The pace line's OK tone becomes blue. If it reads as neutral rather than "on pace", add a dedicated pace token later; do not reuse green.
- Removing `BRAND_SLATE` and `BRAND_MIST` from `theme.rs` leaves the sea palette only in the brand SVGs. `BRAND.md` must say so, or the palette looks inconsistent.
- `#0078d4` on cream is 4.27:1. Any future use for small text must pick a darker blue instead.

## Out of scope

Gradient accents, dark Fluent surfaces, system accent following, mark recolouring, band changes, and motion changes.
