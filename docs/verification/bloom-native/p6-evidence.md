# P6 evidence — on-demand HUD, top-only rounding, and the five Settings tabs

Verified 2026-12-01/02 on this machine, Windows, release binary
`bloom-native\target\release\bloom-native.exe`.

Every number below came from a command that ran here. Nothing is estimated.
Items that still need a person at the desk are listed at the end.

## What P6 wired

- `bloom-native/src/ui/hud/mod.rs`
  - `HudState` is `#[derive(Default)]` with `#[default] Destroyed`, which clears
    the `clippy::derivable_impls` lint.
  - Added the `arm_hud_paint` / `take_hud_paint_ms` first-render probe used by
    `--bench-hud`.
- `bloom-native/src/ui/notch/strip.rs`
  - `NotchStrip` now carries `corners_enabled` (default `true`) and `scale`
    (default `1.0`) with setters, plus `set_quota` for the live quota summary.
  - `TopRoundingPlan::solve(mode, scale, corners_enabled)` feeds
    `radii.apply(...)`, so the pill paints rounded top corners and square bottom
    corners in one element. No second layered window is involved.
  - `data_complete_ms` is marked on the first paint that shows a real quota
    value, not the `--` placeholder.
- `bloom-native/src/ui/settings/window.rs`
  - Added `on_change` and `on_tab_change` typed hooks and a public
    `switch_tab`, used for AccessKit refresh and `--bench-tabs`.
  - Added the one-shot `arm_tab_paint` / `take_tab_paint_ms` probe recorded by
    the next `render`.
- `bloom-native/src/app.rs`
  - `Settings` lives in one `Arc<Mutex<Settings>>`; reopen and every typed
    Apply/Save read and write it.
  - Settings opens through `SettingsWindow::with_settings` with
    `on_apply_settings`, `on_save_settings`, `on_change`, and `on_tab_change`.
    Save uses `settings_file::save_atomic`, which keeps all 41 known keys and
    `extras`.
  - `SettingsA11yHost` installs on the Settings HWND immediately after
    `open_window` and is updated from the hooks on every edit and tab switch.
    It is dropped when Settings closes.
  - The HUD is a `WindowKind::PopUp` with `focus: false`, adopted with
    `AdoptOptions::default()` (`WS_EX_NOACTIVATE`), raised through
    `ZOrderStack::raise_hud`, and owned by `HudLifecycle`. The 100 ms action
    loop ticks the lifecycle, destroys the HWND after 60 s idle, and destroys
    it immediately when `sysinfo::is_foreground_fullscreen()` is true.
  - Quota startup reads `--quota-fixture` when given, otherwise
    `%APPDATA%\agent-quota\quota-snapshot.json`, then sets the strip summary.
- `bloom-native/src/main.rs`
  - New flags: `--shot-all DIR`, `--bench-hud`, `--bench-tabs`,
    `--quota-fixture PATH`, `--settings-roundtrip PATH`.
- **Window-region fix found during P6 visual work.** A rectangular
  `SetWindowRgn` makes DWM paint the pill's rounded top corners square, because
  the region is the window's authoritative opaque surface. `app.rs` now builds
  `notch_hit`, which approximates the top corner arcs in 1 px bands and keeps
  the bottom full width, and publishes that as the region. With the region
  disabled the corners rounded but the window became click-through; with the
  new arc region both the rounding and the click surface are correct. Rows
  below show the measured silhouette.

`layer_purity` is still green: `ui/` does not name `platform/` or `services/`,
and `model/` does not name `gpui` or `windows`.

## Build and test gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass, no output |
| `cargo check --locked` | pass |
| `cargo clippy --locked --all-targets -- -D warnings` | pass, no warnings |
| `cargo test --locked` | **117 passed**, 0 failed, 0 ignored |
| `cargo build --release --locked` | pass (first build 7 m 04 s; later increments ~1 m) |

The only build note is the pre-existing `proc-macro-error2 v2.0.1`
future-incompatibility warning from a dependency.

P6 tests that must stay green and did:

- `ui::hud::tests::hud_destroy_deadline_is_60s_and_resets_on_input`
- `ui::hud::tests::hud_z_order_keeps_notch_below_and_never_foregrounds`
- `ui::hud::tests::per_app_mixer_maps_sessions_to_rows_without_duplicates`
- `ui::notch::rounding::tests::top_only_rounding_geometry_matches_all_modes`
- `ui::notch::strip::tests::top_rounding_plan_sets_only_the_top_style_corners`
- `ui::settings::tabs::tests::settings_tabs_bind_every_control_to_a_known_key`
- `ui::settings::tabs::tests::settings_tabs_reject_values_the_model_would_not_store`
- `ui::settings::tabs::tests::settings_tabs_cover_the_documented_control_keys`
- `model::settings::tests::settings_41_known_keys_have_defaults`
- `platform::settings_file::tests::settings_round_trip_preserves_unknown_keys`
- `layer_purity::layer_purity`

## AccessKit / UI Automation (P2 hard-gate follow-up)

P2 recorded `descendants=0`. P6 launches the release binary with
`--open-settings`, takes the printed `settings_hwnd`, and runs
`p6/uia-values.ps1` (the same `AutomationElement::FromHandle` +
`TreeScope.Descendants` walk, plus each control's value/state).

```
root_name='Bloom Settings'
root_control_type=ControlType.Window
root_class='Zed::Window'
descendants=25
```

Sample descendants, exactly as UIA reported them:

```
desc[0]  ControlType.Tab        name='Settings sections'
desc[1]  ControlType.TabItem    name='General'        selected=True
desc[2]  ControlType.TabItem    name='Appearance'     selected=False
desc[3]  ControlType.TabItem    name='Notch'          selected=False
desc[4]  ControlType.TabItem    name='Overlays'       selected=False
desc[5]  ControlType.TabItem    name='About'          selected=False
desc[6]  ControlType.ComboBox   name='Notch mode'     value='fixed'
desc[7]  ControlType.ComboBox   name='Theme mode'     value='dark'
desc[8]  ControlType.Slider     name='Theme opacity'  range=80.0000011920929
desc[9]  ControlType.Slider     name='UI and font scale' range=100
desc[10] ControlType.Slider     name='Low battery threshold' range=20
desc[11] ControlType.CheckBox   name='24-hour time'   toggle=Off
desc[12] ControlType.CheckBox   name='Volume HUD'     toggle=On
desc[13] ControlType.CheckBox   name='Brightness HUD' toggle=On
desc[14] ControlType.CheckBox   name='Rounded screen corners' toggle=On
desc[15] ControlType.CheckBox   name='Music mode'     toggle=On
desc[16] ControlType.CheckBox   name='Keep shelf items' toggle=Off
desc[17] ControlType.Button     name='Apply'
desc[18] ControlType.Button     name='Save'
desc[19..23] ControlType.Button  Export settings, Import settings, Restart Bloom,
                                 Reset to defaults, Quit Bloom
desc[24] ControlType.Edit       name='Notch label'    value=''
```

So UIA moved from **0** descendants to **25** named descendants with role and
state, which clears the “`>= 10` descendants” bar. The tree is published, not
actionable: AccessKit actions are acknowledged and dropped, so assistive
technologies can read the surface but not drive it.

## HUD latency, footprint, and non-activation

`p6/hud-probe.ps1` wraps `--bench-hud`: three warm cycles, then 10 measured
open → first paint → destroy cycles, then one HUD held open for the foreground
check. Counters are sampled at the binary's stdout markers because `app.rs`
must not name Win32.

| Run | `hud_show_ms` |
| --- | --- |
| 1 | 12.26 |
| 2 | 18.68 |
| 3 | 12.82 |
| 4 | 12.95 |
| 5 | 13.15 |
| 6 | 15.90 |
| 7 | 16.49 |
| 8 | 15.41 |
| 9 | 15.05 |
| 10 | 20.71 |

| Metric | Value | Gate | Result |
| --- | --- | --- | --- |
| p50 | **15.41 ms** | — | — |
| p95 | **20.71 ms** | ≤ 50 ms | pass |
| max | 20.71 ms | — | — |

Footprint and handles, sampled before the measured runs and after the tenth
destroy (Private Working Set from `Win32_PerfRawData_PerfProc_Process`):

| Point | Private WS | Handles |
| --- | --- | --- |
| Before | 38.54 MB | 396 |
| After 10 destroys | 38.50 MB | 394 |
| **Delta** | **−0.04 MB** | **−2** |

| Metric | Value | Gate | Result |
| --- | --- | --- | --- |
| Post-destroy Private WS | −0.04 MB | ≤ +2 MB | pass |
| Post-destroy handles | −2 | ≤ +5 | pass |
| Foreground HWND changed | no (`hud_foreground_unchanged=True`) | must not change | pass |
| Fullscreen suppression | `fullscreen_suppressed=true` | must suppress | pass |

`fullscreen_suppressed=true` is the binary's own check that
`HudZOrderDecision::rule().should_show(true) == false`; the same condition
destroys the HUD in `show_hud`. The action loop also destroys a visible HUD as
soon as `sysinfo::is_foreground_fullscreen()` reports true.

## Settings tab-switch paint

`--bench-tabs` opens Settings once, then switches
Appearance → Notch → Overlays → About → General twice, measuring the next
render after each switch.

| Run | `tab_switch_ms` |
| --- | --- |
| 1 | 6.37 |
| 2 | 12.25 |
| 3 | 1.75 |
| 4 | 4.88 |
| 5 | 7.88 |
| 6 | 10.54 |
| 7 | 0.08 |
| 8 | 4.46 |
| 9 | 12.61 |
| 10 | 12.58 |

| Metric | Value | Gate | Result |
| --- | --- | --- | --- |
| p50 | **7.88 ms** | — | — |
| p95 | **12.61 ms** | ≤ 100 ms | pass |

## Five-tab persistence round trip

`--settings-roundtrip PATH` loads a settings file, applies one edit from each
tab that has an editable control, writes through
`settings_file::save_atomic`, reloads from disk, and compares the whole JSON
document. Run against a copy of `tests/fixtures/settings/unknown_keys.json`:

```
settings_roundtrip_tab=General key=bloom-time-format-24h
settings_roundtrip_tab=Appearance key=bloom-theme-mode
settings_roundtrip_tab=Notch key=bloom-notch-mode
settings_roundtrip_tab=Overlays key=bloom-volume-overlay-enabled
settings_roundtrip_tabs=4
settings_roundtrip_keys=44
settings_roundtrip_extras=3
settings_roundtrip_equal=true
```

44 keys = all 41 known `bloom-` keys plus the three unknown extras
(`bloom-custom-label`, `bloom-weather-cached-temp`, `bloom-extension-config`).
The saved document equals the reloaded document, so the atomic write preserved
everything. About has no editable setting (version readout only), which is why
four tabs produced an edit.

Startup with the quota fixture also shows the data-complete mark on the first
paint that has a real reading:

```
app_new_ms=238.64
first_render_ms=302.13
data_complete_ms=302.15
window_open_ms=304.60
```

## Screenshots

All four are under `docs/verification/bloom-native/p6/`, captured by
`--shot-all` with `--settings-path` pointing at an isolated temp file that has
`bloom-corners-enabled=true`, and with
`--quota-fixture tests/fixtures/quota/all_11.json`.

| File | Size | Non-black pixels | Content |
| --- | --- | --- | --- |
| `pill-100.png` | 450×60 | 68.55% | Top-only rounded notch, `BLOOM`, live quota `91%` |
| `hud.png` | 323×185 | 32.05% | Live Volume HUD at 64% |
| `settings-general.png` | 777×639 | 97.85% | Settings, General tab, all five tabs visible |
| `quotas.png` | 527×839 | 61.90% | Quotas panel with all 11 fixture agents and reset countdowns |

Top-only rounding, measured on `pill-100.png` (`.` = unpainted, `#` = pill):

```
pill_row_5 ........................################
pill_row_8 ................########################
pill_row_12 ...........#############################
pill_row_18 .......#################################
pill_row_26 ....####################################
pill_row_30 ....####################################
pill_row_36 ....####################################
```

The left edge moves right through the top radius and is back at the pill edge
from row 26 down, so only the top corners are rounded and the bottom is square.
`p6/screenshot-check.ps1` reproduces the table and the row profile.

## Live run hygiene

- Every run used `--settings-path` into
  `%TEMP%\bloom-p6\settings-corners.json` or a temp copy. The operator's
  `%APPDATA%\com.sehaz.bloom\settings.json` was never read or written.
- The live `%LOCALAPPDATA%\bloom\bloom.exe` and
  `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` were not signalled or
  stopped.
- After every probe `remaining_bloom_native=0`. No stray process is left.
- `decisions.tsv` was not touched.

## Still needs a person at the desk

These are not verified here and are honest gaps:

1. **Hardware volume and brightness keys.** `--bench-hud` proves show latency
   and teardown, but no test sends the real media keys. Press volume up/down 20
   times: HUD appears within 50 ms, updates without flicker, and disappears
   60 s after the last key.
2. **Visual diff against 3.11 at 100% and 200%.** This machine ran at 125%.
   Compare the top corners and HUD card at both scales.
3. **Live fullscreen app.** Suppression is proven as a pure decision and the
   action loop uses `is_foreground_fullscreen`, but no fullscreen video/game was
   launched for this run. Play a fullscreen video and press volume: no HUD.
4. **Click-driven Save and accessibility refresh.** `--settings-roundtrip`
   writes the same typed `Settings` with `save_atomic`, and UIA is read once at
   open. A click on a control and a tab switch should refresh the tree through
   `on_change` / `on_tab_change`; that path is unit-covered and wired but not
   observed by a live screen reader here.
5. **Screen-reader spot check** with Narrator or Inspect.exe against the 25-node
   tree above, so the AccessKit result is a second tool's reading too.
