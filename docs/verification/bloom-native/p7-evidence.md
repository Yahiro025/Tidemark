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

# P7.5 runtime wiring and live helper proof

Verified 2026-12-01 on the same machine and display scale (125%), release
binary `bloom-native\target\release\bloom-native.exe`, branch
`feat/rust-only-migration`. Every number and path below came from a command
that ran here; nothing is estimated.

## The six P7.5 blockers, wired

1. **Runtime services outlive `run`.** `run` returns as soon as the windows are
   wired, so a local owner was dropped there and took the helper with it. The
   services now live in a thread-local `Runtime` (`app.rs:275` `shutdown`,
   `app.rs:481` install) holding the `Bloom`, the `QuotaWorker`, the
   `SettingsWatcher`, the OLE receiver, the HUD hook, and the audio receiver;
   `main.rs:203` calls `app::shutdown()` after GPUI returns.
2. **Live `QuotaService` starts before `Application::new`.** `app::boot`
   (`app.rs:203`) resolves the helper (`app.rs:233`: explicit `--quota-helper`,
   then a sibling `agentquota.exe`, then `%LOCALAPPDATA%\com.sehaz.bloom\
   agentquota.exe`) and spawns the supervisor; `main.rs:192` calls it before
   `gpui::Application::new()`. The supervisor (`services\quota.rs:459`
   `QuotaWorker`, `:469` `spawn`) owns the child, restarts it with the existing
   backoff, folds stdout, and posts `QuotaEvent::Snapshot` plus `wake`. Every
   snapshot reaches `NotchStrip::set_quota_snapshot` (`strip.rs:328`) from
   `pump_quota` (`app.rs:1405`), which updates the pill badge, label, percent,
   `data_complete_ms`, and the mounted `QuotasPanel` in one call. The child is
   killed on shutdown (`quota.rs:368` `terminate`).
3. **Mounted strip, drawer geometry, and lazy audio.** The strip is built with
   `cx.new(NotchStrip::new_mounted)` (`app.rs:365`, `strip.rs:163`), the last
   panel is restored through `NotchPanelTab::from_key`, and
   `strip.set_callbacks` (`app.rs:422`) wires expand, tab, and shelf drag-out.
   The window is drawer-sized from the first frame, so an expand is a
   `SetWindowRgn` change only: `NotchLayout::solve_drawer` (`layout.rs:206`)
   gives the pill and the drawer rects, `publish_region` (`app.rs:1185`)
   publishes the pill alone while collapsed and pill-plus-drawer while open, and
   `resize_notch` (`app.rs:1279`) never moves or resizes the window. WASAPI
   loopback starts only while the Music tab is open and expanded
   (`app.rs:1319` `sync_panel_audio`).
4. **Real HUD trigger.** `platform\hud_trigger.rs:58` installs one
   `WH_KEYBOARD_LL` hook that recognises volume and brightness keys
   (`hud_trigger.rs:86`), queues the trigger, calls `wake`, and hands every key
   back with `CallNextHookEx`; the hook never reads a COM property. `pump_hud`
   (`app.rs:1525`) reads the real value on the UI thread
   (`audio.rs:480` `read_master_volume` for percent and mute,
   `brightness::read_primary_brightness`), honours
   `bloom-volume-overlay-enabled` / `bloom-brightness-overlay-enabled`, and
   keeps `HudZOrderDecision` fullscreen suppression.
5. **OLE drop target and shelf drag-out.** `ole::install_drop_target` runs right
   after `window::adopt` (`app.rs:450`) and a drop is drained by `pump_drops`
   (`app.rs:1473`): the path lands in `OverviewPanel`'s shelf, the overview tab
   is selected, and a collapsed notch expands. Drag-out goes through
   `start_shelf_drag_out` (`app.rs:1346`) to
   `ole::start_single_file_drag_out`. `app::shutdown` revokes the target.
6. **Live `SettingsWatcher` and live media/host panels.**
   `SettingsWatcher::start` (`app.rs:457`) posts external edits to
   `pump_settings` (`app.rs:1442`), which updates the shared `Settings`, the
   notch, the open Settings window, the AccessKit tree, and the audio lifecycle.
   `--quota-fixture` and the Music tab's lazy tick feed the media panel:
   `pump_audio` (`app.rs:1560`) keeps the newest spectrum and
   `refresh_music` (`app.rs:1596`) merges it with one SMTC read per second
   (`platform\smtc.rs:32`). `refresh_status` (`app.rs:1654`),
   `refresh_overview` (`app.rs:1639`), and `refresh_pet` (`app.rs:1717`) read
   power, CPU, memory, network, brightness, the timer, and the pet bridge on the
   same one-second tick, which exists only while the drawer is open.

Two defects found while proving the above, both fixed here:

- `window::adopt` stamped the module's primary HWND for every window it
  touched, so adopting the HUD pointed `publish_hit` and `place` at the HUD and
  clipped it with the notch's region. `window::set_primary` (`window.rs:173`) is
  now called after the HUD's adopt with the notch handle.
- `shot::is_all_black_bgra` treated an alpha-only frame as a usable capture, so
  the layered HUD saved as pure black. It now counts a frame with no RGB as a
  failed capture and takes the desktop crop instead. `--shot-all` also no longer
  lets the fullscreen probe hide the HUD it is about to photograph
  (`CAPTURE_MODE`).

## Live Go helper, end to end

Raw output: `p7/live-helper-check.txt`.

```
go build -o %TEMP%\bloom-p75\agentquota.exe ./cmd/quota-service
bloom-native.exe --bench-live-quota --settings-path %TEMP%\bloom-p75\settings.json \
  --quota-helper %TEMP%\bloom-p75\agentquota.exe
```

| Observation | Value |
| --- | --- |
| Helper the app spawned | `%TEMP%\bloom-p75\agentquota.exe` (printed as `quota_helper=`) |
| First real snapshot painted | `data_complete_ms=261.87`, before `first_render_ms=304.95` |
| Agent IDs from the live session | 11, in roster order: claude, kiro, codex, opendesign, copilot, devin, antigravity, grokbot, commandcode, qoder, opencode |
| Agents carrying a real reading | 4 at the probe read (`live_quota_readings=4`) |
| Stray `bloom-native.exe` after exit | **0** |
| Stray temp `agentquota.exe` after exit | **0** |
| Installed `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` | still running, never signalled (PID 16060) |

The probe waits for a *reading*, not just a roster: `hello` alone produces a
waiting roster, so `live_quota_readings>0` is the proof a reader answered
through the live session.

## Five-run cold startup, re-measured with the drawer-sized window

Raw output: `p7/startup-5runs.txt` (`probe-startup.ps1 -Runs 5`, fixture quotas,
isolated settings file).

| Metric | p50 | p95 | Max | Gate | Result |
| --- | --- | --- | --- | --- | --- |
| `first_render_ms` | **348.87** | 356.40 | 356.40 | p50 <= 1,000 / p95 <= 1,300 | pass |
| `data_complete_ms` | **303.40** | 315.43 | 315.43 | p50 <= 1,000 / p95 <= 1,300 | pass |
| Private Working Set | - | - | **17.62 MB** | <= 40 MB | pass |
| Private Commit | - | - | **70.47 MB** | <= 120 MB | pass |
| `msedgewebview2.exe` children | - | - | **0** | == 0 | pass |
| Stray `bloom-native.exe` | - | - | **0** | == 0 | pass |

`RESULT: PASS`. The values are a little better than the P7 table above because
the notch no longer re-solves and re-places on a resize: the window opens at its
final size.

## Captures

`--shot-all` with `bloom-native\tests\fixtures\quota\all_11.json`, release build,
isolated settings file. `expanded-quotas.png` is new: the mounted strip is
expanded on the live notch window, so the drawer is the real five-tab surface,
not a mock.

| File | Pixels | Non-black | Content |
| --- | --- | --- | --- |
| `pill-100.png` | 450x60 | yes | Resting pill, cropped from the window's top band |
| `expanded-quotas.png` | 575x750 | yes | **New.** Open drawer: 5 tabs, all 11 agents with bars, percents, resets, the hover card, and the `Just checked` / `Refresh` footer |
| `hud.png` | 323x185 | yes | Volume HUD at 64% |
| `settings-general.png` | 777x639 | yes | Settings, General tab |
| `quotas.png` | 527x839 | yes | Quotas panel, 11 fixture agents |

`expanded-quotas.png` is 575x750 physical at 125% scale, i.e. the 460x600
logical drawer; `EXPANDED_H` moved from 520 to 600 because the eleven rows plus
the hover card need 555 logical pixels under the pill and 520 clipped the card.

## Test and lint state

- `cargo fmt --all -- --check`: clean.
- `cargo clippy --locked --all-targets -- -D warnings`: clean.
- `cargo test --locked`: **135 tests** (131 lib including `layer_purity`, plus 4
  in `tests\p7_hardening.rs`), 0 failed.
- `cargo build --release --locked`: ok.
- New tests: `services::quota::worker_reports_a_missing_helper_and_stops_promptly`,
  `platform::clock` (three: epoch days, day-boundary offsets, real-zone range),
  `platform::hud_trigger::only_overlay_keys_map_to_a_trigger`,
  `platform::smtc::source_labels_strip_the_package_identity`,
  `model::layout::drawer_layout_covers_the_pill_and_the_body_inside_the_work_area`,
  `model::layout::drawer_layout_scales_and_shrinks_into_a_short_work_area`, and
  the tightened `is_all_black_bgra` assertion in `p7_hardening`.
- `Cargo.toml` and `Cargo.lock` were not touched; `--locked` passes.

## Still open after P7.5

- **Media is read-only.** The Music panel paints live SMTC metadata and live
  WASAPI FFT, but transport buttons call a no-op handler: the Spicetify
  connector bridge and the lyric fetch are not in this crate, and adding them
  needs an HTTP client the dependency freeze does not allow. Queue, seek, and
  synced lyrics therefore stay unchecked in plan 4.6.
- **Host surface detection is still the marker constant.** Every panel and the
  drawer layout use `HostSurface::from_marker("mydockfinder")`; a real
  `Dock.exe` probe is not wired, so plan 4.7's "detects the host surface" stays
  open.
- **Brightness keys are OEM virtual keys** (`0x6F`/`0x70`). Volume keys are
  standard. A keyboard that sends brightness through ACPI without a key event
  will not raise the brightness HUD.
- Everything in the "needs a person at the desk" list above is still open.
