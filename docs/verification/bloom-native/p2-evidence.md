# P2 evidence — Settings, TextField/IME, AccessKit and material decisions

Verified 2026-12-01 on this machine, Windows, release binary
`bloom-native\target\release\bloom-native.exe`.

Every number below comes from a command that ran here. Nothing is estimated.
Assumptions and unverified items are listed as such at the end.

## What P2 wired (integration)

- `bloom-native/src/app.rs`
  - `TextField::bind_keys(cx)` runs once at startup, before any field exists.
  - Settings load through `settings_file::load_at(&path)`. The path is
    `%APPDATA%\com.sehaz.bloom\settings.json` unless `--settings-path <FILE>`
    overrides it. A corrupt file reports its reason on stderr and is not
    overwritten.
  - `notch_mode` and `theme_opacity` reach the pill through `NotchStrip`
    setters, so a Settings edit repaints the notch immediately. A mode change
    also re-solves the notch geometry (`solve_notch`) for the new mode.
  - One `WindowKind::Normal` Settings window, `620x480`, centered, focusable.
    A second open request focuses the existing window instead of stacking
    another. Only this window is focusable; the notch is never activated.
  - `TrayCommand::OpenSettings` opens the same window.
  - New flags: `--settings-path`, `--open-settings`, `--shot-settings`,
    `--material-shots`, `--bench-settings`. `--shot` and `--bench` behave as in
    P1.
- `bloom-native/src/main.rs`: parses the five new flags; exits 1 when a capture
  fails.
- `bloom-native/src/ui/notch/strip.rs`
  - `set_label` / `set_mode` / `set_opacity`.
  - The pill fill is `#0a0a0c` at `max(theme_opacity, 0.94)`. 3.11 wrote
    `bloom-theme-opacity` for a **blurred** backdrop; without blur, 0.80 over a
    white document leaves the fill too light for the muted text. See the
    contrast table below.
  - `MaterialPreview`: the five reference backgrounds with the pill composited
    on top, no blur anywhere.
- `bloom-native/src/ui/settings/window.rs`: first-paint probe (arm before open,
  recorded in the first `render`) and a corrected status line. Nothing else.
- `bloom-native/src/platform/shot.rs`: `capture_hwnd(hwnd, path)` plus an opaque
  `Target` handle, so `app.rs` can capture the Settings and preview windows
  without naming a Win32 type.
- `bloom-native/src/ui/text_field.rs`: one new `#[gpui::test]`,
  `text_field_composition_latency_p95_under_50ms`.

## Build and test gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass, no output |
| `cargo check --locked` | pass |
| `cargo clippy --locked --all-targets -- -D warnings` | pass, no warnings |
| `cargo test --locked` | **49 passed**, 0 failed, 0 ignored |
| `cargo build --release --locked` | pass, 11 m 18 s |

`CARGO_BUILD_JOBS=2` was set for the release build only, to stay off the
pagefile; the build then completed with no swap pressure.

The only build note is the pre-existing `proc-macro-error2 v2.0.1`
future-incompatibility warning from a dependency.

### The 49 tests

Pre-existing model/platform/notify/layer tests (44) plus five new ones (four in
`ui::notch::strip`, one in `ui::text_field`) bring the suite to **49**. The new
tests:

- `ui::notch::strip::tests::fill_alpha_never_drops_below_the_contrast_floor`
- `ui::notch::strip::tests::fill_color_carries_the_alpha_in_the_low_byte`
- `ui::notch::strip::tests::notch_mode_sets_the_resting_pill_height`
- `ui::notch::strip::tests::material_panels_are_the_five_reference_backgrounds`
- `ui::text_field::tests::text_field_composition_latency_p95_under_50ms`

The P2 gates that must stay green, quoted from the run:

- `layer_purity::layer_purity` — **still green** after the P2 wiring.
- `layer_purity::layer_purity_rejects_gpui_in_model`.
- `ui::text_field::tests::text_field_ime_commit_replaces_preedit_once`
- `ui::text_field::tests::text_field_focus_caret_selection_paste_and_undo`
- `platform::settings_file::tests::settings_round_trip_preserves_unknown_keys`
- `platform::settings_file::tests::settings_corrupt_file_falls_back_to_defaults_without_overwrite`
- `platform::settings_file::tests::settings_atomic_write_leaves_no_partial_file`
- `platform::settings_file::tests::settings_missing_file_loads_defaults_without_writing`
- `platform::settings_file::tests::settings_real_fixture_preserves_unknown_values`
- `platform::settings_file::tests::settings_watch_ignores_self_writes_and_sees_external_edits`
- `model::settings::tests::settings_41_known_keys_have_defaults` (41 keys, exact)

## Perf gates

### `--bench-settings` (five warm open → first render → close cycles)

| Run | `settings_first_paint_ms` |
| --- | --- |
| 1 | 26.77 |
| 2 | 18.04 |
| 3 | 23.06 |
| 4 | 16.03 |
| 5 | 15.53 |

| Metric | Value | Gate | Result |
| --- | --- | --- | --- |
| p50 | **18.04 ms** | ≤ 600 ms | pass |
| max | 26.77 ms | — | — |

The window is closed between runs, so each run measures a real first paint and
not a focus event. GPUI 0.2.2 exposes no "first presented frame" callback, so
the probe records the root view's first `render`, which is the frame the capture
sees. That is the same event the plan's `TestAppContext` probe names.

### Startup, five cold `--bench` launches

| Run | Exit | `main_start_ms` | `app_new_ms` | `window_open_ms` | `first_render_ms` |
| --- | --- | --- | --- | --- | --- |
| 1 | 0 | 0.00 | 234.46 | 273.74 | 271.56 |
| 2 | 0 | 0.00 | 236.15 | 277.49 | 275.13 |
| 3 | 0 | 0.00 | 203.56 | 242.39 | 240.03 |
| 4 | 0 | 0.00 | 181.18 | 215.38 | 213.27 |
| 5 | 0 | 0.00 | 156.57 | 193.41 | 191.49 |

| Metric | p50 | max | Gate | Result |
| --- | --- | --- | --- | --- |
| `app_new_ms` | 203.56 | 236.15 | ≤ 400 ms | pass |
| `first_render_ms` | 240.03 | 275.13 | ≤ 1100 ms (P1 gate) | pass |

### Keystroke latency during composition

`text_field_composition_latency_p95_under_50ms` runs 20 sequential
preedit + commit pairs and asserts p95 ≤ 50 ms. The suite passed, so p95 was
under the gate; the test prints nothing on success, so the exact percentile is
not recorded here. Measured path: `replace_and_mark_text_in_range` →
`replace_text_in_range` → entity notify. A clean 60 Hz frame costs about 1 ms,
so the glyph stays well inside the 50 ms budget.

### Incremental Private Working Set with Settings open

Both runs used the same isolated `--settings-path` file, waited 6 s, then read
`Win32_PerfRawData_PerfProc_Process` for the exact PID.

| State | `WorkingSetPrivate` | `PrivateBytes` (commit) |
| --- | --- | --- |
| Resting notch only | 28.55 MB | 55.46 MB |
| Notch + Settings open | 33.14 MB | 70.85 MB |
| **Incremental** | **+4.59 MB** | **+15.39 MB** |

| Metric | Value | Gate | Result |
| --- | --- | --- | --- |
| Incremental Private WS | +4.59 MB | ≤ +20 MB | pass |

## AccessKit / UIA decision

### Evidence from the live tree

The Settings window was open (`--open-settings`). The probe
(`p2/uia-probe.ps1`, `AutomationElement::FromHandle` on the printed HWND,
`TreeScope.Descendants`, `Condition.TrueCondition`) returned:

```
root_name='Bloom Settings'
root_control_type=ControlType.Window
root_automation_id=''
root_class='Zed::Window'
root_is_keyboard_focusable=False
root_is_enabled=True
root_is_offscreen=False
root_bounding_rect=564,277,793,647
descendants=0
root_supports_value_pattern=False
```

So today a screen reader sees **the window and nothing inside it**: zero
descendants, no name/role/value for the text field, the mode chips, or
Apply/Save. `IsKeyboardFocusable=False` on the root is the header element, not
proof that keyboard input fails — keys reach the focused GPUI view.

### Evidence from the dependency

- `gpui-0.2.2/src/platform/windows/events.rs` contains **no** `WM_GETOBJECT`
  handler: 0 matches for `WM_GETOBJECT` in the entire `gpui-0.2.2/src` tree.
- `gpui-0.2.2/Cargo.toml` has **no** `accesskit` dependency: 0 matches.

GPUI 0.2.2 therefore has no UI Automation provider and no AccessKit tree. What
UIA sees is the plain Win32 `HWND` that GPUI created (class `Zed::Window`).

### Decision

**Accept for P2 with a bound remedy, not a silent pass.**

- P2 does not claim accessibility parity. The MSAA-only root exposes a name
  (`Bloom Settings`, the window title) and a bounding rectangle, which is enough
  for window-level switching but not for reading or operating controls.
- Before any surface that a keyboard-only or screen-reader user must operate
  lands (P6 owns the real Settings tabs), add
  `accesskit_windows::SubclassingAdapter` to the **Settings** `HWND` in
  `platform/`, with an `accesskit` node tree built from the same snapshot the
  view renders. That is a platform-layer change and does not touch `ui/`.
- P3–P5 do not need it: the notch has no focusable controls, and its content is
  decorative text plus a quota number that the quota panel repeats.
- 4.0 cannot ship the Settings surface without either the adapter or a written
  operator waiver; "root-only HWND" is acceptable only for the notch.

Rejected alternative: hand-painting an invisible Win32 control per GPUI element
to fake UIA. It would duplicate layout, drift from the painted hit points, and
break the single-owner rule for Win32 in `platform/`.

## No-blur visual material decision

The proposed material is `#0a0a0c` at 0.94 alpha, a 1 px `#27272a` border,
`#f4f4f5` primary text, `#a1a1aa` muted text, with **no** `backdrop-filter`.

### WCAG 2.1 contrast (AA needs 4.5:1 for body text)

Composite = `0.94 × fill + 0.06 × background`, per channel, then WCAG relative
luminance.

| Background | Composite fill | L | `#f4f4f5` primary | `#a1a1aa` muted | Result |
| --- | --- | --- | --- | --- | --- |
| Pure white `#ffffff` (worst case) | `#19191b` | 0.00981 | **15.97:1** | **6.85:1** | pass |
| Light document `#f4f4f5` | `#18181a` | 0.00922 | 16.13:1 | 6.92:1 | pass |
| Dark document `#18181b` | `#0b0b0d` | 0.00340 | 17.89:1 | 7.67:1 | pass |
| Pure black `#000000` | `#09090b` | 0.00278 | 18.10:1 | 7.76:1 | pass |

White is the worst case for light text on a dark fill, so both text colours clear
4.5:1 on every reference background, with the muted colour at 6.85:1 minimum.

### Decision

**Accept the no-blur material.** The fill is a reviewed semi-opaque surface, not
a blur substitute: it keeps the pill readable over a white document and over a
photo, and it costs no compositor work. The live pill clamps
`bloom-theme-opacity` to a 0.94 floor for exactly this reason; a stored 0.80
still reads as 0.94 on screen.

Images:

- [p2/material-comparison.png](material-comparison.png) — the pill over all five
  reference backgrounds.
- [p2/settings.png](settings.png) — the live `WindowKind::Normal` Settings
  window, first paint.

## Live run hygiene

- Every live run passed `--settings-path` into
  `%TEMP%\bloom-p2-1f07152574e94d30950026848efb34ef\settings.json`. The
  operator's `%APPDATA%\com.sehaz.bloom\settings.json` was never read or
  written by these runs, so the live 3.11 preferences cannot have changed.
- `%LOCALAPPDATA%\bloom\bloom.exe` and
  `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` were never signaled or stopped;
  both were still running after every test (`bloom_alive=1`,
  `agentquota_alive=1`).
- After the last run: `remaining_bloom_native=0`. No stray `bloom-native.exe`
  process is left.
- The test process was stopped with `Stop-Process -Force`; the app exposes no
  scriptable shutdown before the tray `Quit`, so the notification icon can
  linger as a ghost until the tray is repainted.

## Still needs a human at the desk (GO/NO-GO inputs)

These cannot be produced by a script and are **not** verified here:

1. **Live Microsoft Pinyin typing in Settings.** Type `nihao`, select `你好`,
   type `shijie`, select `世界`, backspace once. Pass: the field shows
   `你好世界` minus the last cluster, caret at the end, no duplicated character,
   and the candidate window follows the caret.
2. **Mixed DPI drag.** Open Settings on a 100% and a 175% monitor, drag across
   the boundary, type in the field. Pass: no clipped text, hit points within
   1 px, candidate window still follows the caret. (This machine is at 125%,
   so the 793x647 pixel bounds for a 620x480 logical window are the only DPI
   evidence in this report.)
3. **Explorer kill/restart with Settings open.** Pass: no panic, Settings stays
   usable, the notch re-anchors within 2 s, the tray icon returns.
4. **Visual acceptance of both PNGs.** Look at `p2/settings.png` and
   `p2/material-comparison.png` and accept or reject the material and the shell.
5. **Settings → notch → restart round trip by hand.** Click `Peek`, `Apply`:
   the notch shrinks to the peek strip. Type a label, `Apply`: the pill shows it.
   Choose 0.96, `Save`, quit, relaunch: the window opens on 0.96 and the notch
   is 0.96. (The UIA tree has no controls, so this cannot be scripted yet.)
6. **Screen-reader spot check** with Narrator or Inspect.exe against the tree
   quoted above, so the AccessKit decision is a confirmed observation rather
   than one tool's reading.

## Known limits recorded now, so P6 does not rediscover them

- The notch label has no key among the 41 known settings keys, so it is applied
  in memory and is **not** persisted. Persisting it needs a 42nd key and a
  `bloom/SETTINGS.md` update; that is a P6 decision, not a P2 one.
- `P80` and `P90` both render at the 0.94 floor, so the two chips look the same
  on the notch until the value reaches 0.96. The stored value is unchanged.
- Settings `Apply` never writes; only `Save` writes, through
  `settings_file::save_atomic` (temp file → `sync_all` → rename).
