# Fluent Blue Accent Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Swap Tidemark's healthy, selection and Settings accents from sea slate/mist to a fixed Windows 11 Fluent blue.

**Architecture:** Every UI call site reads tokens from `tidemark-native/src/model/theme.rs`, so the change is two new brand constants, five re-pointed tokens, two removed constants, one pinning test, stale comment fixes, and three doc updates. No call site logic changes.

**Tech Stack:** Rust, GPUI, `cargo` (workspace in `tidemark-native`).

**Spec:** `docs/superpowers/specs/2026-12-06-fluent-blue-accent-design.md`

## Global Constraints

- Fixed colours: `BRAND_FLUENT = 0x0078d4`, `BRAND_FLUENT_LIGHT = 0x4cc2ff`. Never follow the Windows system accent at runtime.
- Unchanged tokens: `WARN 0xbb641c`, `DANGER 0xdc2626`, `TRACK`, `CARD_DARK`, `SURFACE 0xfaf8f5`, every neutral, `DARK_AMBER`, `DARK_RED`, `STRIP_*`. `QuotaBand::Green` keeps its name.
- No gradient in app UI, no glass, no blur, no dark Fluent surfaces, no green accent.
- No layout, typography, motion, copy, band-threshold (70% / 90%), agent-mark or dependency changes. No `crates/tidemark-quota` changes.
- Blue is never used for body or small text (`#0078d4` on cream is 4.27:1).
- Brand SVGs keep their sea palette; do not edit any `assets/brand/*.svg` or raster.
- Code, comments and docs follow `AGENTS.md`.

## Review Focus

1. A stray use of `BRAND_SLATE`/`BRAND_MIST` or literal `0x5b717f`/`0x8ba8b6` outside `theme.rs` → must not compile or must not exist; Task 1 Step 6 greps for it.
2. An existing test re-pinning the old hex values → none may remain; Task 1 Step 6 greps tests for the old hex.
3. Warn/danger/track tokens accidentally edited while touching the file → `theme_tokens_pin_fluent_accents` also pins `WARN`, `DANGER`, `TRACK`, `SURFACE`.
4. Dark hero card using the dark-surface blue on cream (or vice versa) → test asserts `DARK_OK == BRAND_FLUENT_LIGHT` and `ACCENT != DARK_OK`.
5. Docs still describing slate as the UI accent while code is blue → Task 2 Step 4 greps docs for `slate water` / `#5b717f`.

---

### Task 1: Fluent tokens in `theme.rs`

**Files:**
- Modify: `tidemark-native/src/model/theme.rs:1-26, 60, 81-83, 89-99`
- Modify (comments only): `tidemark-native/src/ui/taskbar/pill.rs:2, 192, 207`
- Test: `tidemark-native/src/model/theme.rs` (new `#[cfg(test)] mod tests` at file end; none exists today)

**Interfaces:**
- Consumes: nothing.
- Produces: `pub const BRAND_FLUENT: u32`, `pub const BRAND_FLUENT_LIGHT: u32`; `ACCENT`, `SELECTION`, `SETTINGS_ACCENT`, `SETTINGS_SWITCH_ON`, `DARK_OK` keep names and type `u32`. `BRAND_SLATE` and `BRAND_MIST` no longer exist.

- [ ] **Step 1: Write the failing test** at the end of `theme.rs`

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_tokens_pin_fluent_accents() {
        assert_eq!(BRAND_FLUENT, 0x0078d4);
        assert_eq!(BRAND_FLUENT_LIGHT, 0x4cc2ff);
        assert_eq!(ACCENT, BRAND_FLUENT);
        assert_eq!(SELECTION, BRAND_FLUENT);
        assert_eq!(SETTINGS_ACCENT, BRAND_FLUENT);
        assert_eq!(SETTINGS_SWITCH_ON, BRAND_FLUENT);
        assert_eq!(DARK_OK, BRAND_FLUENT_LIGHT);
        assert_ne!(ACCENT, DARK_OK);
        assert_eq!(WARN, 0xbb641c);
        assert_eq!(DANGER, 0xdc2626);
        assert_eq!(TRACK, 0xe2e0dd);
        assert_eq!(SURFACE, 0xfaf8f5);
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run (in `tidemark-native`): `cargo test --locked theme_tokens_pin_fluent_accents`
Expected: compile FAIL, "cannot find value `BRAND_FLUENT`".

- [ ] **Step 3: Implement tokens**

- Replace lines 11-12 (`BRAND_MIST`, `BRAND_SLATE`) with a comment-led pair: `pub const BRAND_FLUENT: u32 = 0x0078d4;` (Windows 11 blue, light surfaces) and `pub const BRAND_FLUENT_LIGHT: u32 = 0x4cc2ff;` (Windows 11 light blue, dark hero card).
- `SELECTION`, `ACCENT`, `SETTINGS_ACCENT`, `SETTINGS_SWITCH_ON` = `BRAND_FLUENT`; `DARK_OK` = `BRAND_FLUENT_LIGHT`.
- Rewrite stale comments: module doc (lines 3-5: brand palette is ink, stone, sand; UI accent is fixed Fluent blue; sea blues live only in brand SVGs), line 20, line 25, line 60 (`slate` → `Fluent blue`), lines 81-82, lines 89-91 (Fluent blue as the accent).
- In `pill.rs` lines 2, 192, 207: `slate` → `blue` in comments only.

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test --locked theme_tokens_pin_fluent_accents`
Expected: PASS.

- [ ] **Step 5: Full gate** (in `tidemark-native`)

Run each; all must exit 0:
- `cargo fmt --all -- --check`
- `cargo check --locked --all-targets` (no unresolved `BRAND_SLATE`/`BRAND_MIST`)
- `cargo clippy --locked --all-targets -- -D warnings`
- `cargo test --locked` (existing tests assert `theme::ACCENT`/`theme::DARK_OK` symbolically and pass unchanged)
- PowerShell: `$env:CARGO_BUILD_JOBS=1; cargo build --release --locked`

- [ ] **Step 6: Check no stale references**

Run from repo root: `rg -n "BRAND_SLATE|BRAND_MIST|5b717f|8ba8b6" tidemark-native/src crates -i`
Expected: no output. (`assets/brand/*.svg` sea colours are intentional and outside this search.)

- [ ] **Step 7: Commit**

```bash
git add tidemark-native/src/model/theme.rs tidemark-native/src/ui/taskbar/pill.rs
git commit -m "feat(theme): use fixed Fluent blue for healthy, selection and Settings accents"
```

### Task 2: Documentation

**Files:**
- Modify: `DESIGN.md:9, 13, 17, 57, 66, 70, 79, 82, 84, 115, 121, 147` (+ add `settings-accent` to front matter)
- Modify: `tidemark-native/assets/brand/BRAND.md:7-26`
- Modify: `AGENTS.md:109`

**Interfaces:**
- Consumes: Task 1 token names `BRAND_FLUENT`, `BRAND_FLUENT_LIGHT`, `theme::ACCENT`, `theme::DARK_OK`.
- Produces: nothing code-facing.

- [ ] **Step 1: `DESIGN.md`**

- Front matter: `selection: "#0078d4"`, `usage-normal: "#0078d4"`, `hero-healthy: "#4cc2ff"`; add `settings-accent: "#0078d4"` after `hero-healthy` (the key does not exist today).
- Prose: every "slate water"/"slate" for healthy usage or underline → "Fluent blue" (lines 57, 66, 70, 84, 115, 121, 147). Line 79: `Fluent blue #0078d4 underline`. Line 82: `with light blue #4cc2ff for healthy usage`. Line 84 Usage Colour Rule: "Blue, amber and red". Add one line near 84: blue is never body or small text; the UI stays flat with no gradient.

- [ ] **Step 2: `BRAND.md`**

- Palette table: keep Ink, Stone, Sand. Change Mist and Slate rows' Use to wave-only ("Light crest of the wave" / "Dark swell of the wave"), and add rows `Fluent | #0078D4 | UI accent: healthy rings and bars, selection underline, Settings accent, text caret.` and `Fluent light | #4CC2FF | Healthy band on the dark hero card and the pace line's OK tone.`
- Replace line 17 with: Ink, Stone, Sand, Fluent and Fluent light are `BRAND_*` in `theme.rs`; Mist and Slate live only in the brand SVGs. The UI accent and the mark palette are separate. Cream, amber and red unchanged.
- Line 26 stays; add: the Windows Search blue-to-green gradient is not used in app UI.

- [ ] **Step 3: `AGENTS.md` line 109**

Replace the first two sentences with: `Healthy usage reads fixed Windows 11 Fluent blue (theme::ACCENT #0078d4; theme::DARK_OK #4cc2ff on the dark hero card), never the system accent; warn and danger unchanged. The selection underline is Fluent blue.` Keep the rest of the line verbatim.

- [ ] **Step 4: Check docs**

Run: `rg -n -i "slate water|#5b717f|#8ba8b6|underline is slate" DESIGN.md AGENTS.md`
Expected: no output. `rg -n "8BA8B6|5B717F" tidemark-native/assets/brand/BRAND.md` shows only the Mist/Slate wave rows.

- [ ] **Step 5: Commit**

```bash
git add DESIGN.md AGENTS.md tidemark-native/assets/brand/BRAND.md
git commit -m "docs: record Fluent blue UI accent separate from wave palette"
```

### Task 3: Visual check

**Files:** none.

- [ ] **Step 1: Run the release build** from Task 1 Step 5 and launch it.
- [ ] **Step 2: Confirm on screen:** healthy mark arcs blue `#0078d4`; selected mark underline blue; hero card ring and meter `#4cc2ff` on ink; pace line OK tone light blue; a warning row still amber; a failed row still stone track + 5 px red dot; selected popover row wash blue-tinted; Settings switch on and focus tint blue; text field caret and selection blue; waiting marks half opacity; agent marks unchanged. Any mismatch → fix in Task 1 tokens, not call sites.

---

## Self-review

- Spec coverage: token table → Task 1; surface behaviour → Task 1 tokens + Task 3; docs (DESIGN, BRAND, AGENTS) → Task 2; verification commands → Task 1 Step 5; "no quota crate changes" → Global Constraints; risk "BRAND.md must say sea palette is SVG-only" → Task 2 Step 2.
- Gaps found vs spec: (1) `theme.rs` has no test module; Task 1 adds one. (2) `DESIGN.md` front matter has no Settings-accent key; Task 2 adds `settings-accent`. (3) `pill.rs` comments say "slate"; spec does not list them; Task 1 fixes comments only. (4) No existing test pins old hex (grep confirmed only `theme.rs` and docs hold `5b717f`/`8ba8b6`).
- Type consistency: all tokens remain `u32`; names match spec table.
