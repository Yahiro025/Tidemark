# P7 evidence — hardening, parity matrix, and the soak harness

Verified 2026-12-01 on this machine, Windows, release binary
`bloom-native\target\release\bloom-native.exe`.

Every number below came from a command that ran here. Nothing is estimated.
The machine has 16 logical processors and runs its display at 125%
(`AppliedDPI=120`). The 12-hour soak has **not** run, and the idle CPU gate
still fails, for a reason now measured and named inside GPUI itself; both are
called out plainly at the end.

## What P7 changed

- `bloom-native/src/platform/wake.rs` (new)
  - `WakeSignal` is a mutex-guarded pending flag plus the parked task's waker,
    so a wake cannot be lost between the flag check and the waker install.
    `wake()`, `take()`, and `wait()` are the process-wide form; tests build
    their own signal so they never race another test.
- `bloom-native/src/app.rs`
  - `spawn_action_loop` no longer polls every 100 ms. It parks on `wake::wait`
    and is signalled by the tray menu handler, shell hooks, a DPI change, a
    reveal, and HUD creation. Only a visible HUD keeps a timer, at 1 s, because
    its 60 s teardown deadline has no other reporter.
  - The fullscreen probe is now gated on `is_visible()` *before*
    `sysinfo::is_foreground_fullscreen()`, so `DwmGetWindowAttribute`,
    `GetForegroundWindow`, and `MonitorFromWindow` never run while idle.
- `bloom-native/src/platform/{tray,hooks,single_instance,window}.rs`: each
  producer signals `wake` after recording its own flag or queue entry.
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
- `bloom-native/scripts/soak-run.ps1`: JSONL idle soak recorder. Its WMI
  footprint read now retries for up to two seconds (8 × 250 ms) instead of
  3 × 100 ms: a single busy-provider moment aborted a 3-minute run at 168 s, and
  a 12-hour run cannot afford that.
- `bloom-native/scripts/matrix-check.ps1`: test gate plus optional capture check.

Application behaviour changed only in the action loop, the HUD fullscreen gate,
and the wake plumbing above.

## Build and test gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass, no output |
| `cargo check --locked` | pass |
| `cargo clippy --locked --all-targets -- -D warnings` | pass, no warnings |
| `cargo test --locked` | **123 passed**: 119 lib + 4 `p7_hardening`, 0 failed |
| `cargo build --release --locked` | pass (incremental 1 m 05 s) |

All cargo commands ran with `CARGO_BUILD_JOBS=2`. The only build note is the
pre-existing `proc-macro-error2 v2.0.1` future-incompatibility warning from a
dependency.

New tests, all green:

- `idle_wait_parks_without_polling_until_signalled`
- `a_wake_that_arrives_before_the_park_is_not_lost`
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
| 1 | 0.00 | 294.70 | 348.57 | 344.75 | 345.60 | 28.59 MB | 81.15 MB | 388 | 12 | 0 |
| 2 | 0.00 | 283.29 | 337.30 | 333.70 | 334.39 | 28.65 MB | 81.46 MB | 389 | 12 | 0 |
| 3 | 0.00 | 246.42 | 289.36 | 285.74 | 286.50 | 28.64 MB | 82.19 MB | 389 | 12 | 0 |
| 4 | 0.00 | 264.01 | 305.92 | 301.97 | 302.61 | 28.77 MB | 82.10 MB | 389 | 12 | 0 |
| 5 | 0.00 | 290.00 | 344.12 | 340.69 | 341.28 | 28.61 MB | 81.82 MB | 389 | 12 | 0 |

| Metric | Measured | Gate | Result |
| --- | --- | --- | --- |
| `first_render_ms` p50 | **333.70 ms** | ≤ 1,000 ms | pass |
| `first_render_ms` p95 | **344.75 ms** | ≤ 1,300 ms | pass |
| `data_complete_ms` p50 | **334.39 ms** | ≤ 1,000 ms | pass |
| `data_complete_ms` p95 | **345.60 ms** | ≤ 1,300 ms | pass |
| 3.10/3.11 `services_ready` reference | 1,402 ms | — | about 4.2× slower |

The 1,402 ms figure is the 3.11 baseline the migration plan records. It was **not**
re-measured here: no archived 3.11 binary was built or run for P7. Treat the
multiple as orientation, not as a same-machine A/B.

## Footprint versus the 3.10/3.11 baseline

Same five startup runs, peak values.

| Metric | Native (P7) | 3.10/3.11 baseline | P7 gate | Result |
| --- | --- | --- | --- | --- |
| Private Working Set | **28.77 MB** | 99.1–127.9 MB | ≤ 40 MB | pass |
| Private Commit | **82.19 MB** | 319.6–320.8 MB | ≤ 120 MB | pass |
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

| Item | Before (100 ms poll) | After (event-driven) |
| --- | --- | --- |
| Samples | 17 (6.9 → 176.5 s) | **17** (5.8 → 175.4 s) |
| Private WS | 28.67 → 28.59 MB, drift −0.08 MB | 28.63 → 28.58 MB, drift **−0.05 MB** |
| Private Commit | 55.54 → 55.32 MB, max 55.54 | 55.61 → 55.42 MB, max **55.64** |
| Handles | 381 → 374, drift −7 | 379 → 372, drift **−7** |
| Threads | 14 → 7 | 12 → 6 (no growth) |
| WebView2 children | 0 at every sample | **0 at every sample** |
| Process alive | every sample | every sample |
| Idle CPU average | **0.972 %** of one core (max 2.22) | **0.797 %** (max 1.627) |
| Stray `bloom-native.exe` | 0 | **0** |

17 rather than 18 samples because each iteration costs about 0.6 s in WMI
readings, so a 180 s window holds 17 ten-second samples.

**Idle CPU still fails the written gate**, and the remaining cost is not ours.
The next section measures where it goes.

## Idle CPU root cause: GPUI's 60 Hz repaint

Per-thread `TotalProcessorTime` deltas over 30 s spans of the release binary
(`p7/idle-cpu-threads.txt`, thread names read with `GetThreadDescription`):

| Run | Thread | Wait reason | CPU delta | % of one core |
| --- | --- | --- | --- | --- |
| window visible | `main` | `UserRequest` | 203.12 ms | **0.677** |
| window visible | `VSyncProvider` | `LpcReply` | 109.38 ms | **0.365** |
| window hidden (`ShowWindow(SW_HIDE)`) | `main` | — | **0.00 ms** | **0.000** |
| window hidden | `VSyncProvider` | `LpcReply` | 46.88 ms | **0.156** |

Two more repeats: visible 0.469 + 0.365 = 0.834 %, hidden 0.000 + 0.208 %.

- **`main` is the painted frame, and it is entirely GPUI's.** Hiding the window
  (same process, same threads) drops the main thread to 0.000 %, so nothing in
  Bloom's own code is waking or computing while idle. What remains is
  `WM_PAINT`: GPUI 0.2.2 starts a `VSyncProvider` thread that loops forever —
  `DwmFlush()` then `RedrawWindow(hwnd, None, None, RDW_INVALIDATE)` for every
  open window — 60 times a second whether or not anything changed
  (`gpui-0.2.2/src/platform/windows/platform.rs:240-272`,
  `vsync.rs:40-55`). Each `WM_PAINT` runs
  `handle.update(...)` + `window.complete_frame()` at
  `gpui-0.2.2/src/platform/windows/events.rs:1196-1205`, even when the frame is
  not dirty and nothing is presented. `WM_PAINT` is the only frame trigger in
  this GPUI version, so the application cannot swallow or rate-limit it without
  freezing `cx.notify()`-driven paints, `window.defer` callbacks, and the hover
  spring.
- **`VSyncProvider` is `DwmFlush` itself**, measured at 0.156–0.208 % of one core
  with the window hidden. That alone is at the gate, before any application
  paint.

What the application fix actually removed was verified separately: the
`is_foreground_fullscreen()` probe costs **0.71 µs** per call (2,000 calls in
1.416 ms, measured against this crate's release lib), so the old 10 probes a
second cost about 0.0007 % of one core, and the old loop's real cost was the ten
Windows thread-pool timers and foreground-executor wakeups per second — now
zero, proven by the hidden run's 0.000 % main thread and by the two `wake` unit
tests.

The wake path itself was proved end to end, not only in a unit test
(`p7/wake-reveal-check.txt`): hide the running notch with
`ShowWindow(SW_HIDE)`, launch the binary a second time (it signals the named
reveal event and exits 0), and the primary's watcher thread wakes the parked
loop, which runs `window::reveal` and makes the notch visible again —
`after_hide visible=False`, `second_instance_exit_code=0`,
`revealed_after_second_launch=True`, no stray process.

**Conclusion: the ≤ 0.2 % gate is not reachable from application code with
`gpui = 0.2.2`.** The residual is inside GPUI's Windows platform loop (an
unconditional `DwmFlush` and an unconditional per-window `RedrawWindow`).
Clearing it needs a GPUI-side change — gate the vsync thread on a requested
frame, or upgrade to a release whose Windows backend does — which is a
dependency-level decision for the operator, not a surgical app fix. The CPU perf
box stays unchecked until that decision is made.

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
2. **Idle CPU gate.** The gate is now diagnosed, not fixed: 0.797 % after the
   event-driven loop, with 0 % from Bloom's own threads (a hidden window shows
   `main` at 0.000 %) and the rest from GPUI 0.2.2's unconditional 60 Hz
   `DwmFlush` + `RedrawWindow`. Decide whether to gate the dependency's vsync
   loop or upgrade `gpui` before claiming the CPU box.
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
