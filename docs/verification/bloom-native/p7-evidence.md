# P7 evidence — hardening, parity matrix, and the soak harness

Verified 2026-12-01 on this machine, Windows, release binary
`bloom-native\target\release\bloom-native.exe`.

Every number below came from a command that ran here. Nothing is estimated.
The machine has 16 logical processors and runs its display at 125%
(`AppliedDPI=120`). The 12-hour soak has **not** run, and one idle gate fails;
both are called out plainly at the end.

## What P7 changed

- `bloom-native/src/platform/shot.rs`
  - `is_all_black_bgra(bits)` and
    `select_capture_frame(print_window, desktop_crop, width, height)` are now
    public. The capture choice is a pure function, so the fallback is covered by
    an ordinary test instead of a driver-dependent screenshot.
  - `capture_hwnd` calls `select_capture_frame` with the same
    `PrintWindow` → desktop-crop order and the same all-zero test, so the
    runtime behaviour is unchanged. A usable `PrintWindow` result still never
    invokes the desktop crop.
- `bloom-native/tests/p7_hardening.rs`: the four plan-mandated tests.
- `bloom-native/scripts/probe-startup.ps1`: five-run cold startup probe.
- `bloom-native/scripts/soak-run.ps1`: JSONL idle soak recorder.
- `bloom-native/scripts/matrix-check.ps1`: test gate plus optional capture check.

No application behaviour outside `shot.rs` changed.

## Build and test gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass, no output |
| `cargo check --locked` | pass |
| `cargo clippy --locked --all-targets -- -D warnings` | pass, no warnings |
| `cargo test --locked` | **121 passed**: 117 lib + 4 `p7_hardening`, 0 failed |
| `cargo build --release --locked` | pass (incremental 1 m 05 s) |

All cargo commands ran with `CARGO_BUILD_JOBS=2`. The only build note is the
pre-existing `proc-macro-error2 v2.0.1` future-incompatibility warning from a
dependency.

New tests, all green:

- `pixel_diff_reports_every_changed_rect`
- `soak_parser_rejects_missing_samples`
- `matrix_covers_four_scales_and_three_modes`
- `shot_fallback_uses_desktop_crop_when_printwindow_is_black`

## Five-run cold startup

`bloom-native/scripts/probe-startup.ps1`, five fresh processes, each launched as
`--bench --settings-path <temp> --quota-fixture tests/fixtures/quota/all_11.json`.
Footprint is sampled 300 ms after `data_complete_ms` appears, while the process
is alive. Raw output: `p7/startup-5runs.txt`.

| Run | `main_start_ms` | `app_new_ms` | `window_open_ms` | `first_render_ms` | `data_complete_ms` | Private WS | Private Commit | Handles | Threads | WebView2 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 0.01 | 284.33 | 342.25 | 337.54 | 338.56 | 28.68 MB | 81.82 MB | 390 | 13 | 0 |
| 2 | 0.01 | 288.29 | 330.88 | 327.69 | 328.29 | 28.85 MB | 81.66 MB | 391 | 13 | 0 |
| 3 | 0.00 | 244.47 | 321.25 | 315.35 | 317.00 | 28.70 MB | 81.27 MB | 391 | 13 | 0 |
| 4 | 0.00 | 272.84 | 355.15 | 348.55 | 350.51 | 28.71 MB | 81.43 MB | 391 | 13 | 0 |
| 5 | 0.00 | 296.94 | 341.99 | 338.38 | 339.10 | 28.61 MB | 81.15 MB | 391 | 13 | 0 |

| Metric | Measured | Gate | Result |
| --- | --- | --- | --- |
| `first_render_ms` p50 | **337.54 ms** | ≤ 1,000 ms | pass |
| `first_render_ms` p95 | **348.55 ms** | ≤ 1,300 ms | pass |
| `data_complete_ms` p50 | **338.56 ms** | ≤ 1,000 ms | pass |
| `data_complete_ms` p95 | **350.51 ms** | ≤ 1,300 ms | pass |
| 3.10/3.11 `services_ready` reference | 1,402 ms | — | about 4.1× slower |

The 1,402 ms figure is the 3.11 baseline the migration plan records. It was **not**
re-measured here: no archived 3.11 binary was built or run for P7. Treat the
multiple as orientation, not as a same-machine A/B.

## Footprint versus the 3.10/3.11 baseline

Same five startup runs, peak values.

| Metric | Native (P7) | 3.10/3.11 baseline | P7 gate | Result |
| --- | --- | --- | --- | --- |
| Private Working Set | **28.85 MB** | 99.1–127.9 MB | ≤ 40 MB | pass |
| Private Commit | **81.82 MB** | 319.6–320.8 MB | ≤ 120 MB | pass |
| `msedgewebview2.exe` children | **0** | 2–3 renderers | == 0 | pass |

The commit figure sits at the low end of the plan's 81–120 MB target band.

## Three-minute live idle mini-soak

Command actually run (release build, fixture quotas, isolated settings file):

```
powershell -ExecutionPolicy Bypass -File bloom-native\scripts\soak-run.ps1 `
  -DurationMinutes 3 -IntervalSeconds 10 `
  -OutFile docs\verification\bloom-native\p7\mini-soak-3m.jsonl `
  -Fixture bloom-native\tests\fixtures\quota\all_11.json
```

Raw output: `p7/mini-soak-3m.txt`; samples: `p7/mini-soak-3m.jsonl`.

| Item | Value |
| --- | --- |
| Samples | **17** (first at 6.9 s, last at 176.5 s) |
| Private WS | 28.67 → 28.59 MB, min 28.59 / max 28.69, **drift −0.08 MB** |
| Private Commit | 55.54 → 55.32 MB, max 55.54 MB |
| Handles | 381 → 374, **drift −7** |
| Threads | 14 → 7 (timer threads retire, no growth) |
| WebView2 children | **0 at every sample** |
| Process alive | every sample, stopped only by the harness `finally` |
| Idle CPU average | **0.972 % of one core** (max 2.22 %) |
| Stray `bloom-native.exe` | 0 |

17 rather than 18 samples because each iteration costs about 0.6 s in WMI
readings, so a 180 s window holds 17 ten-second samples.

**Idle CPU fails the written gate.** The plan requires an idle average at or
below 0.2 % of one core; this 3-minute run averaged 0.972 %, which is about
0.06 % of this 16-thread machine's total capacity but five times the per-core
gate. Footprint, drift, handles, and WebView2 all pass. The CPU number is
recorded as a finding, not smoothed away, and the CPU perf box stays unchecked.

**The 12-hour unattended soak has NOT been run.** The meter that matters is
`bloom-native/scripts/soak-run.ps1 -DurationMinutes 720` on a desk machine that
will not sleep, with the notch visible and the quota helper running. This
3-minute run only proves the harness records valid samples and that the process
is stable over minutes.

## Twelve-cell DPI × mode matrix

`matrix_covers_four_scales_and_three_modes` runs the real
`NotchLayout::solve`, `TopRoundingPlan::solve`, and `resolve_host_anchor`
on a 1920×1040 logical work area scaled to each display. It also asserts the
validator rejects a 3-scale or 2-mode matrix, so the run set is tested, not only
the results.

Work areas are physical pixels: 100 % → 1920×1040, 125 % → 2400×1300,
150 % → 2880×1560, 200 % → 3840×2080. Every cell also solves for all three host
surfaces (MyFinder, Taskbar, Standalone).

| Cell | Frame inside work area | Pill inside frame | Hit map vs pill | Top radii | Bottom radii |
| --- | --- | --- | --- | --- | --- |
| 100 % fixed | pass | pass | ≤ 1 px | 20.0 / 20.0 | 0 / 0 |
| 100 % smart | pass | pass | ≤ 1 px | 20.0 / 20.0 | 0 / 0 |
| 100 % peek | pass | pass | ≤ 1 px | 6.0 / 6.0 | 0 / 0 |
| 125 % fixed | pass | pass | ≤ 1 px | 25.0 / 25.0 | 0 / 0 |
| 125 % smart | pass | pass | ≤ 1 px | 25.0 / 25.0 | 0 / 0 |
| 125 % peek | pass | pass | ≤ 1 px | 7.5 / 7.5 | 0 / 0 |
| 150 % fixed | pass | pass | ≤ 1 px | 30.0 / 30.0 | 0 / 0 |
| 150 % smart | pass | pass | ≤ 1 px | 30.0 / 30.0 | 0 / 0 |
| 150 % peek | pass | pass | ≤ 1 px | 9.0 / 9.0 | 0 / 0 |
| 200 % fixed | pass | pass | ≤ 1 px | 40.0 / 40.0 | 0 / 0 |
| 200 % smart | pass | pass | ≤ 1 px | 40.0 / 40.0 | 0 / 0 |
| 200 % peek | pass | pass | ≤ 1 px | 12.0 / 12.0 | 0 / 0 |

Also asserted in every cell: a pixel inside the pill paints, one pixel outside
each horizontal edge does not, and the MyFinder anchor still wins when a taskbar
slot is also present.

This is a **geometry matrix**, not a desk matrix. It proves the solvers behave
at all four scales; it does not move a physical monitor between DPI settings,
restart Explorer, or exercise a second display. Those remain live checks below.

## Surface captures

`bloom-native/scripts/matrix-check.ps1 -Capture` ran `--shot-all` with a
temporary settings file that has `bloom-corners-enabled=true`, and with
`tests/fixtures/quota/all_11.json`. Raw output: `p7/matrix-check.txt`.

| File | Size | Non-black pixels | Content |
| --- | --- | --- | --- |
| `pill-100.png` | 450×60 | 68.55 % | Rounded top notch, live quota summary |
| `hud.png` | 323×185 | 32.05 % | Volume HUD |
| `settings-general.png` | 777×639 | 97.85 % | Settings, General tab |
| `quotas.png` | 527×839 | 61.90 % | Quotas panel, all 11 fixture agents |

Every capture is non-empty and every capture has non-black pixels; the checker
fails on either condition.

## Live run hygiene

- Every probe used `--settings-path` into `%TEMP%\bloom-p7\`. The operator's
  `%APPDATA%\com.sehaz.bloom\settings.json` was never read or written.
- The live `%LOCALAPPDATA%\bloom\bloom.exe` (PID 46528) and
  `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` (PID 16060) were left running
  and were not signalled.
- `remaining_bloom_native=0` after every probe. No stray process is left.
- `decisions.tsv` was not staged or modified beyond the one appended P7 row.

## Still needs a person at the desk (open before Hard Gate P8)

1. **12-hour unattended soak.** Run
   `soak-run.ps1 -DurationMinutes 720` with the notch visible and the quota
   helper running. Verify WS drift < 2 MB, handle drift < 20, no panic, no new
   thread after warmup, and the log cap. This is the only evidence the plan
   accepts for its three soak metrics.
2. **Idle CPU gate.** The 3-minute run averaged 0.972 % of one core against a
   0.2 % gate. Understand where the idle wakeups go (the 100 ms action loop and
   any continuous repaint are the suspects) and re-measure before claiming the
   CPU box.
3. **Physical DPI switching.** Change Windows scale through 100/125/150/200 %
   with the notch live; no restart, no stranded window.
4. **Explorer restart and second monitor.** Restart Explorer and change the
   primary display; the anchor must recover inside the work area.
5. **Fullscreen enter and exit in each matrix cell.** P6 proved the suppression
   decision; P7 did not drive a real fullscreen app.
6. **Side-by-side 3.11 comparison.** Build/run the archived 3.11 binary at the
   same scale and mode, capture each surface, and have the operator accept or
   list every diff. The 1,402 ms baseline above is quoted from the plan, not
   measured here.
