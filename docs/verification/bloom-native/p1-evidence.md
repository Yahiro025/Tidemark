# P1 evidence — bloom-native notch

Verified 2026-11-30 on Windows, Go-free Rust/GPUI build. Every number below comes from a command run on this machine; nothing is estimated.

## Why the click-through fix changed

`WM_NCHITTEST` returning `HTTRANSPARENT` only passes clicks to windows owned by the same thread. Another process still finds the notch under the cursor, so the eight transparent frame-margin points of a topmost notch swallowed clicks meant for the window behind. Bloom 3.10.0 avoids this with `SetWindowRgn`: outside the region the window does not exist for hit-testing in any process.

## What changed

- `bloom-native/src/platform/window.rs`
  - `adopt()` stores the notch `HWND` in `NOTCH_HWND` (an `AtomicIsize`).
  - `apply_window_region(hwnd, hit)` builds the union of `HitMap::painted()` with `CreateRectRgn` + `CombineRgn(..., RGN_OR)` and calls `SetWindowRgn(hwnd, Some(region), true)`. The region is deleted only when `SetWindowRgn` returns 0, because Windows owns it on success. Rects are converted to window-local physical pixels from `GetWindowRect`, rounded outwards so a fractional edge never clips a painted pixel.
  - `publish_hit()` applies the region before storing the map; `place()` re-applies it after a move because the region is in window-local coordinates.
  - `WM_NCHITTEST` handling is unchanged as a second line of defence.
  - New pure helper `window_local_rects(painted, origin)` with two unit tests (fractional origin, negative monitor origin).
- `bloom-native/src/app.rs` needed no change: both startup and `reanchor_notch` already call `place()` before `publish_hit()`.

## Gates

| Command | Result |
| --- | --- |
| `cargo fmt --check` | pass, no output |
| `cargo check --locked` | pass |
| `cargo clippy --locked --all-targets -- -D warnings` | pass, no warnings |
| `cargo test --locked` | 25 passed, 0 failed |
| `cargo build --release --locked` | pass, 14.20 s |

The only build note is the pre-existing `proc-macro-error2 v2.0.1` future-incompatibility warning from a dependency.

## Live interaction (release binary)

Frame `(588,0) 360x48`, `scale=1.000`, probe is a separate process's topmost-then-NOTOPMOST window behind the notch.

| Check | Result | Gate |
| --- | --- | --- |
| Probe sanity click | `delta=1` | 1 |
| 20 clicks across the pill | foreground pid unchanged (`34540`), probe clicks `0` | 0 |
| 8 clicks in the transparent frame margin | probe clicks `delta=8` | 8 |
| `WindowFromPoint` at all 8 holes | `P1ClickProbe` pid `34540` (never `Zed::Window`) | probe, not bloom-native |
| Second launch exit code | `0` | 0 |
| bloom-native processes after second launch | `1` | 1 |
| Foreground pid after second launch | `34540`, never the notch pid `20268` | notch never foreground |
| Clean stop | `stopped cleanly=True`, remaining `0` | 0 |

Before the fix the same probe reported `probe clicks delta=0` with `WindowFromPoint` resolving every hole to `Zed::Window` in the notch process. That was the cross-process hole.

## Startup bench, five cold launches

| Run | Exit | main_start_ms | app_new_ms | first_render_ms | window_open_ms |
| --- | --- | --- | --- | --- | --- |
| 1 | 0 | 0.00 | 259.09 | 327.34 | 329.44 |
| 2 | 0 | 0.00 | 251.31 | 295.04 | 297.46 |
| 3 | 0 | 0.00 | 268.91 | 313.28 | 315.51 |
| 4 | 0 | 0.00 | 307.28 | 383.01 | 385.32 |
| 5 | 0 | 0.00 | 307.81 | 362.30 | 364.70 |

| Metric | p50 | p95 | min | max | Gate |
| --- | --- | --- | --- | --- | --- |
| `first_render_ms` | 327.34 | 383.01 | 295.04 | 383.01 | p50 <= 1100, p95 <= 1300 |
| `app_new_ms` | 268.91 | 307.81 | 251.31 | 307.81 | — |
| `window_open_ms` | 329.44 | 385.32 | 297.46 | 385.32 | — |

## Idle footprint after 10 s vs Bloom 3.10.0

| Metric | bloom-native | Bloom 3.10.0 core (exe + 7 WebView2) | Gate |
| --- | --- | --- | --- |
| Private Working Set | 28.6 MB | 99.1–127.9 MB | <= 40 MB |
| Private Commit | 56.2 MB | 319.6–320.8 MB | <= 120 MB |
| Working Set | 57.0 MB | 231.7–300.0 MB | — |
| Handles | 377 | 4,650 | <= 450 |
| Threads | 12 | 206 | <= 20 |
| `msedgewebview2` children | 0 | 7 | 0 |
| GDI / USER objects | 51 / 18 | not measured | — |

The 3.10.0 column is the Phase 1 baseline in `docs/superpowers/plans/2026-11-30-bloom-rust-gpui-migration-plan.md` section 2.1; it is a reference point, not a same-session measurement.

## Visual check after `SetWindowRgn`

`p1/pill.png` was captured by the release binary with `--shot` after the region change (450x60 capture, non-empty, pill intact). The capsule's rounded corners still render cleanly and the transparent frame margin is still black in the capture, so no square clipping was introduced. The `CreateRectRgn` region matches the existing `HitMap` (one painted rect = the pill bounding box), so the rounded-corner microrregions behave exactly as `WM_NCHITTEST` already did; no new dead zone was added. A `CreateRoundRectRgn` was therefore not needed.

## Not verified

- Multi-monitor with mixed scaling (100% + 175%) and a DPI change while running: the code path re-applies the region from `GetWindowRect` after every `place()`, but only the 100% primary display was measured.
- Explorer kill/restart (`TaskbarCreated`) re-anchoring: unchanged code path, not exercised in this probe.
- The probe and the bench harness were deleted after this run; re-creating them is required to re-measure.
