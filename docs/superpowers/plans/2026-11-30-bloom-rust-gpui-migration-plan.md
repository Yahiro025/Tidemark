# Bloom Rust + GPUI Migration: Architecture Evaluation and Multi-Phase Plan

> **Planning artifact only.** This document changes no production code. Execution starts only on the operator's explicit go after the decisions in section 5.
>
> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans. One PR is one sequence-verifiable unit. A PR is done only when its unit, live, and perf boxes are all checked, not when its tests pass.

| Item | Value |
| --- | --- |
| Date | 2026-11-30 |
| Current shipping app | Bloom 3.10.0, Tauri v2 + WebView2, React 19 / TypeScript, Go `agentquota.exe` helper |
| Proposed app | Rust `bloom-native` crate with `gpui = "=0.2.2"`, stable Rust 1.99.1 MSVC, Windows only; post-GPUI `bloom-quota` crate plus console `agentquota.exe` |
| Plan scope | Evaluation, architecture, GPUI migration (P0 to P9), and post-GPUI Go-to-Rust quota migration (P10 to P14) for a single-language Rust-only repo |
| Out of scope | Any code change, dependency addition, installer build, or release action |
| Evidence base | Phase 1 baseline and prototype measurements; source pins from the resolved `gpui-0.2.2` crate |

---

## 1. Executive Verdict and Go/No-Go Decision

### 1.1 Can we migrate?

Yes. The migration is technically feasible on this platform with these conditions:

- Windows on stable Rust 1.99.1 with the MSVC target. The throwaway prototype built and ran with that exact toolchain.
- `gpui` consumed as the published crate, pinned exactly to `=0.2.2`. No fork, no vendored tree, no patch to the crate source.
- A small Win32 HWND adoption and subclass layer in our crate, `platform/window.rs`, of roughly 260 lines. This is where the missing platform behavior lives. It replaces the four behaviors that `gpui 0.2.2` does not provide on Windows: topmost and borderless style retention, no-activate behavior, hit-test click-through, and OLE drop-target ownership.
- Acceptance that `gpui` owns pixels through DirectComposition, not through a WebView. That changes the visual toolkit but not the product surface.

Feasibility is not in doubt. The prototype cleared all five platform gates, one of them with a workaround. The open platform risks are interaction-level, not blocker-level, and they are scheduled into P1, P2, and P5.

### 1.2 Should we migrate?

Conditional. The decision must not be framed as a startup-speed rewrite.

| Question | Verdict | Evidence |
| --- | --- | --- |
| Is there a real resource win? | Yes, large and measurable | Current core is 99.1-127.9 MB Private Working Set and 319.6-320.8 MB Private Commit across 8 processes, 206 threads, and 4,650 handles. The GPUI prototype held 26.3-28.3 MB Private Working Set and 80.7-98.6 MB Commit in 1 process, 11 threads, and 385 handles. |
| Is there a first-pixel startup win? | No, not against the current app | The GPUI prototype took 877-897 ms median to visible pixels, range 744-1,201 ms. Current Bloom reaches WebView2 spawn in 77 ms or less. |
| Is there a data-complete startup win? | Yes, modest and conditional | Current `services_ready` is at or under 1,402 ms. Starting `agentquota` before `Application::new` should let the first frame carry real quota data at the prototype's 877-897 ms paint. This is an estimate, not a measurement. |
| Can it reach under 150 ms cold? | No, not with GPUI | Only a CPU raster or Direct2D renderer can approach that, at roughly 2-3 times the UI effort. This repository already has that shape in the Go widget: `internal/win` plus `internal/raster`. It is not the recommended path here. |
| Does it remove the WebView2 footprint? | Yes | 7 `msedgewebview2.exe` processes, about 195 threads, and about 4,200 handles leave the steady state. The 138.9 MB `EBWebView` profile stops being used and is kept only for rollback. |

**Resource saving, conservative planning range.** The migration removes the WebView2 process set: about 175-200 MB of Private Commit, about 50-75 MB of Private Working Set, and roughly 50-60% of core resident RAM. These are the Phase 1 planning figures.

Endpoint arithmetic from the two measured states is wider: 319.6-320.8 MB Commit today against an 81-120 MB target is 200-240 MB saved, and 99.1-127.9 MB Private Working Set against 26-40 MB is 59-102 MB saved. The smaller planning range is used deliberately so the decision does not rest on an optimistic subtraction. A realistic migrated Bloom target is 26-40 MB idle core Private Working Set and 81-120 MB Commit, against 99.1-127.9 MB and 319.6-320.8 MB today.

### 1.3 Startup truth

| Milestone | Bloom 3.10.0 | GPUI 0.2.2 prototype |
| --- | --- | --- |
| Native boot to WebView2 spawn | 77 ms or less | Not applicable |
| Renderer spawn | 318 ms and 506 ms | Not applicable |
| `Application::new` | Not isolated in the Tauri path | 301-332 ms |
| First render | Not measured | 408-440 ms |
| Visible pixels | Not measured | 877-897 ms median, 744-1,201 ms range |
| Data complete | `services_ready` at or under 1,402 ms | Estimate near 900 ms if the helper starts before `Application::new` |

Two self-inflicted delays inflate the current data-complete number:

- A 400 ms initial window reconciliation gate at `bloom/src/App.tsx:1521`. The earlier brief cited line 1504; that line is now the 1,000 ms `sync_appbar` settle timer. P0 removes the 400 ms gate only.
- A 2,800 ms version-bump splash gate at `bloom/src/Overlay.tsx:665`.

The prototype's visible time also includes about 450 ms of DirectComposition first-present lag after first render. That lag is a platform cost, not a Bloom cost, and it does not shrink with faster application code. If the operator's real requirement is sub-150 ms cold startup, this plan is the wrong tool.

### 1.4 Recommended path

1. **Execute P0 immediately as Bloom 3.11.** One to two weeks. It removes dead surface and self-inflicted startup delay, and it ships whether or not the native migration proceeds. It also removes the hidden `overlay` renderer from boot and stops the `main_appbar` log flood that rotates startup evidence out of `diagnostics.log` in about 2.6 hours.
2. **Run P1 and P2 as a bounded two to three week spike.** The deliverable is evidence, not a release.
3. **Stop at the P2 gate.** The operator decides GO or NO-GO using live Win32 focus, hit-test and DPI results, the `TextField` and IME result, the AccessKit and UIA decision, and the visual fidelity review without `backdrop-filter`.
4. **Only after a GO, fund P3 to P8.** If the gate fails, 3.11 remains the shipping app and only P0 lands.
5. **After P8 ships, optionally run the post-GPUI track P10 to P14.** Port Go `agentquota` to Rust behind `bloom-quota` to achieve a single-language Rust-only repo without mixing UI rewrite risk with 11 live auth readers.

---

## 2. Measured Baseline vs GPUI 0.2.2 Prototype Evidence

### 2.1 Current Bloom 3.10.0 release baseline

Probe context: idle for 12.3 hours, process tree traced by parent process ID, two blocks of five samples, on a 16-core / 32 GB Windows machine. Unrelated git CPU load was present and is noted because it can widen timing samples. Bloom 3.10.0 is confirmed in `bloom/src-tauri/Cargo.toml`.

**Core totals, `bloom.exe` plus 7 `msedgewebview2.exe` children:**

| Metric | Block A to Block B |
| --- | --- |
| Working Set | 231.7-300.0 MB |
| Private Working Set | 99.1-127.9 MB |
| Private Commit | 319.6-320.8 MB |
| Commit spread | 0.4% |
| Threads | 206 |
| Handles | 4,650 |

WebView2 processes own 83-87% of the Private Working Set. The native `bloom.exe` process alone is 16.6 MB Private Working Set. The app is a thin native shell around a browser runtime.

**Per-process breakdown, Block B, Private Working Set / Private Commit in MB:**

| Process | Private WS | Private Commit | Notes |
| --- | --- | --- | --- |
| `bloom.exe` | 16.6 | 33.9 | Native Tauri shell |
| `msedgewebview2.exe` browser | 13.2 | 40.3 | Browser broker |
| `msedgewebview2.exe` GPU | 11.3 | 103.6 | Largest commit owner |
| `msedgewebview2.exe` main renderer | 53.0 | 90.7 | Notch UI |
| `msedgewebview2.exe` overlay renderer | 0.7 | 27.5 | Created at boot even when unused |
| `msedgewebview2.exe` network | 3.2 | 13.9 | |
| `msedgewebview2.exe` storage | 0.5 | 7.9 | |
| `msedgewebview2.exe` crashpad | 0.6 | 3.0 | |
| `agentquota.exe` | 9.7 | 58.1 | 25 threads, 538 handles |

**Disk and install footprint:**

| Artifact | Size |
| --- | --- |
| `bloom.exe` | 33.11 MB |
| `agentquota.exe` | 7.86 MB |
| `%LOCALAPPDATA%\com.sehaz.bloom\EBWebView` | 138.9 MB |
| `%LOCALAPPDATA%\bloom\` old backup executables | 3,251 MB across 61 files at Phase 1 measurement |

The backup executable count is not steady state. A read-only spot check on 2026-11-30 found 7 executables totalling 248.1 MB in the same directory. The cap is still required. The acceptance number is a retained-count cap, not the Phase 1 peak.

**Startup and unmeasured gaps:**

| Fact | Value | Caveat |
| --- | --- | --- |
| Native boot to WebView2 spawn | 77 ms or less | From diagnostics timestamps |
| Renderer spawn times | 318 ms and 506 ms | Two renderers at boot |
| `services_ready` | 1,402 ms or less | Includes the 400 ms reconciliation gate |
| Cold launch to first pixel | Not measured | Live `BloomSingleInstance` was preserved untouched during Phase 1 |
| Startup log retention | About 2.6 hours | 99.3% of `diagnostics.log` lines were `main_appbar` pin spam, so startup lines rotated out |
| `diagnostics.log` rotation limit | 1 MB, one `.old` file | `bloom/src-tauri/src/diagnostics.rs` |

The startup log retention number is the reason P0 fixes the log source rather than only raising the rotation limit. Raising the limit hides the spam and keeps the diagnostic signal buried.

### 2.2 GPUI 0.2.2 throwaway prototype

Probe context: a throwaway crate outside this repository, built and run with `--release` (Phase 1 recorded five release runs), stable Rust 1.99.1 MSVC. No prototype code is part of this plan. Source citations are to the resolved `gpui-0.2.2` crate.

**Build:**

| Metric | Value |
| --- | --- |
| Cold release build | 359.7 s, 397 crates |
| Incremental release build | 10.9 s |
| Prototype executable | 10.55 MB |

**Runtime, two window sizes:**

| Metric | Pill 360 x 48 | Full 1536 x 420 logical |
| --- | --- | --- |
| Launch to visible pixels | 877 ms, range 774-1,020 ms | 897 ms, range 744-1,201 ms |
| First render | 408 ms, range 374-462 ms | 440 ms |
| `Application::new` | 301 ms, range 287-363 ms | 332 ms |
| Working Set | 56.5 MB | 54.6 MB |
| Private Working Set | 28.3 MB | 26.3 MB |
| Private Commit | 80.7 MB | 98.6 MB |
| Handles | 385 | 385 |
| Threads | 11 | 11 |
| Browser children | 0 | 0 |

The larger swapchain costs 18 MB of Private Commit and no Private Working Set. Window area is not the memory driver. The process model is.

**Five feasibility gates:**

| Gate | Result | Verified evidence | Consequence for the plan |
| --- | --- | --- | --- |
| 1. Build on stable MSVC | PASS | Prototype built and ran with stable Rust 1.99.1 MSVC | No nightly toolchain, no fork |
| 2. Transparent topmost borderless notch | PASS with patch | `gpui-0.2.2/src/platform/windows/window.rs:394-395` sets only `WS_EX_TOOLWINDOW`, `WS_EX_LAYERED`, and `WS_EX_NOREDIRECTIONBITMAP`, with style 0. The OS then adds `WS_CAPTION`, and `HWND_TOPMOST` is never set. | `platform/window.rs` re-applies style 0 and the extended style after GPUI creates the window, then keeps them applied |
| 3. Focus-free notch | PASS with patch | `gpui-0.2.2/src/platform/windows/platform.rs:1099` and `1169-1173` ignore the `focus` flag on Windows. `gpui-0.2.2/src/platform/windows/events.rs:41-112` has no `WM_MOUSEACTIVATE` arm. Live probe: `WS_EX_NOACTIVATE` plus a `WM_MOUSEACTIVATE` subclass returning `MA_NOACTIVATE` delivers `WM_LBUTTONDOWN` with the foreground window unchanged. `gpui-0.2.2/src/platform/windows/window.rs:690` `activate_window` synthesizes Alt, and `gpui-0.2.2/src/platform/windows/window.rs:3648` drop-target setup calls `cx.activate(true)`. | Never call `activate_window` or `cx.activate` on the notch. Revoke GPUI's drop target and register Bloom's own `IDropTarget` |
| 4. Click-through and region control | WORKAROUND | `WS_EX_TRANSPARENT` is inert on `WS_EX_NOREDIRECTIONBITMAP` DirectComposition windows. Both `SetWindowRgn` and `WM_NCHITTEST` returning `HTTRANSPARENT` work cleanly with DirectComposition. | Use hit-test regions, not `WS_EX_TRANSPARENT`. Split painted surfaces from hover-owned surfaces |
| 5. Tray icon | PASS | `tray-icon` rides the existing `GetMessageW(None)` loop at `gpui-0.2.2/src/platform/windows/platform.rs:314-315` | Tray behavior ports without a second message loop |

Gate 3 has a second consequence that is easy to miss. GPUI's own drop target activates the window. Any port that keeps GPUI's drop target will steal focus on the first file drag. The OLE work in P5 is mandatory for a focus-free notch, not optional polish.

---

## 3. Architecture Synthesis

### 3.1 Arena decision

Two shapes were evaluated.

| Criterion | Shape A: 4-crate workspace | Shape B: single crate, 4 module layers |
| --- | --- | --- |
| Layout | `bloom-core`, `bloom-win32`, `bloom-gpui`, `bloom-e2e` | `bloom-native` with `model`, `ui`, `platform`, `services` |
| Sharing with the existing UI | None. The old UI is TypeScript, so a crate boundary shares nothing with it. | None, same reason, without the workspace cost |
| Public API surface | Every crate boundary becomes `pub` by construction | Zero accidental `pub` APIs. Modules stay private unless the crate exposes them |
| Refactoring cost | Moves across crates need manifest and visibility changes | Moves are file moves inside one crate |
| Enforcement | Compiler-enforced dependency graph | `#[test] fn layer_purity()` enforces allowed edges |
| Promotion path if a boundary is ever needed | Already split | `model/` can be promoted to a crate with `git mv` |

**Shape B wins as the base.** The old UI cannot share code with a Rust workspace, so the four-crate split buys isolation that the migration does not need on day one. It also creates a public API surface that nobody asked for. Shape B keeps ownership strict inside one crate and keeps refactoring cheap.

Five explicit grafts are folded in from Shape A. They are the parts of the multi-crate design that earned their place.

1. **Qualified HWND extraction.** Use the fully qualified `raw_window_handle::HasWindowHandle::window_handle(window)` form, matching `gpui-0.2.2/src/window.rs:4845`. Do not rely on trait method resolution through an import. A silent method-resolution change here would compile and then subclass the wrong handle.
2. **Subclass, do not replace the window procedure.** Use `SetWindowSubclass` rather than writing `GWL_WNDPROC` through `SetWindowLongPtr`. Re-assert `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` on `WM_STYLECHANGED`, because the OS and GPUI can both rewrite styles after creation. Add explicit `ZOrderStack` ordering between the notch and the on-demand HUD so the HUD can appear above the notch without ever taking foreground.
3. **Split hit ownership.** `HitMap` and `RegionPlan` expose `paints(pt)` for exact painted surfaces used by `WM_NCHITTEST` to choose `HTCLIENT` or `HTTRANSPARENT`, and `owns_hover(pt)` for a seam of at most 32 px used only for hover hysteresis. Add 60 Hz `Notify` coalescing so a WASAPI FFT update can never force a full-notch re-render at audio callback rate. Without this split, either the click-through holes swallow hover or the hover seam swallows clicks.
4. **Preserve unknown settings keys.** `Settings` keeps `extras: BTreeMap<String, String>` for every key it does not recognize, at `%APPDATA%\com.sehaz.bloom\settings.json`. The on-disk path is verified from `bloom/src-tauri/src/utils.rs:933-937` and `bloom/src-tauri/src/commands.rs:3231-3235`, and by the file's presence on 2026-11-30. `bloom/AGENTS.md` still documents `%APPDATA%/bloom/settings.json`, which is doc drift; that path does not exist on the machine. Unknown-key preservation lets 3.11 and 4.0 roll back and forth without dropping settings added by either build.
5. **Hard gate after P2.** No panel port starts before the operator records GO. The gate exists because the remaining risk is concentrated in interaction behavior that a prototype can prove or disprove cheaply, and because a panel port is where sunk cost starts arguing for a bad decision.

### 3.2 Module tree

```text
bloom-native/
  Cargo.toml
  src/
    main.rs                         process entry, platform init, single instance
    app.rs                          Bloom entity, window wiring, action loop
    notify.rs                       Notify, NotifyKey, NotifyBus, 60 Hz coalescing
    layer_purity.rs                 #[test] fn layer_purity()
    model/
      mod.rs
      layout.rs                     Rect, Point, LayoutInput, NotchLayout, HitMap, RegionPlan
      notch.rs                      NotchMode, content extents, corner policy
      host.rs                       HostSurface, priority, anchor slots
      theme.rs                      colors, type scale, radii, motion tokens
      settings.rs                   Settings, Key, defaults, coercion, unknown-key merge
      quota.rs                      quota view model, arc geometry, reset formatting
      timer.rs                      countdown and clock math
      shelf.rs                      shelf items and drop ordering
    platform/
      mod.rs
      window.rs                     adopt, notch_proc, styles, ZOrderStack, DPI
      settings_file.rs              read, atomic write, external-change watch
      single_instance.rs            named mutex, reveal request
      tray.rs                       tray-icon registration and menu
      hooks.rs                      WinEvent hooks, fullscreen and display changes
      legacy_recovery.rs            taskbar restore, AppBar unregister
      ole.rs                        RevokeDragDrop, IDropTarget, STA DoDragDrop
      power.rs                      battery, suspend, resume
      sysinfo.rs                    CPU, memory, per-app audio sessions
      brightness.rs                 monitor brightness control
      audio.rs                      WASAPI loopback, FFT bins
    services/
      mod.rs
      quota.rs                      agentquota helper process, snapshot cache
      media.rs                      SMTC sessions, playback state
      connector.rs                  Spicetify and connector IPC
      lyrics.rs                     LRCLIB and sheet cache
    ui/
      mod.rs
      text_field.rs                 EntityInputHandler, IME, clipboard
      notch/
        mod.rs
        strip.rs                    resting pill
        panels/
          mod.rs
          quotas.rs
          music.rs
      hud/
        mod.rs
        volume.rs
        brightness.rs
        mixer.rs
      settings/
        mod.rs
        tabs/
  tests/
    fixtures/                       settings, quota snapshots, connector sheets
    golden/                         --shot PNGs and pixel-diff reports
```

### 3.3 Layer purity rules

| Layer | May use | Must not use | Why |
| --- | --- | --- | --- |
| `model` | `std`, `serde`, `time` | `gpui`, `windows`, `std::fs`, `std::process`, `std::net`, threads, `reqwest`, `tokio` | Pure logic is testable without a window, a clock, or a machine |
| `platform` | `model`, `gpui` window and handle types, `windows`, `tray-icon`, WASAPI crates | `ui`, `services` | Every OS call has one owner |
| `services` | `model`, `platform`, `serde`, `reqwest`, `tokio` process and net | `ui`, `gpui` rendering types | Process and network lifetimes stay out of paint code |
| `ui` | `model`, `gpui`, typed actions | `windows`, raw OLE, raw WASAPI, `std::process` | UI never talks to the OS directly |
| `app` / `main` | all layers | Nothing above this layer | Only place that constructs windows and entities |

`#[test] fn layer_purity()` enforces four rules:

- No `gpui` or `windows` import under `src/model/`.
- No `use crate::ui` under `src/model/`, `src/platform/`, or `src/services/`.
- No `use crate::services` or `use crate::platform` under `src/ui/`, except the typed action and window-handle facades declared in `app.rs`.
- No raw `windows` import outside `src/platform/`, and no `std::process` outside `src/services/` and `src/platform/`.

The test reads the crate source tree and reports the offending path and line. It runs in CI and on every local `cargo test`.

### 3.4 Core types and signatures

These are target interfaces for P1 and P2. They are deliberately small and owned by one layer each.

```rust
// model/layout.rs
pub struct Point { pub x: f32, pub y: f32 }
pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }

pub enum NotchMode { Fixed, Smart, Peek }
pub enum HostSurface { MyFinder, Taskbar, Standalone }

pub struct ContentExtent { pub w: f32, pub h: f32 }

pub struct LayoutInput {
    pub work_area: Rect,
    pub mode: NotchMode,
    pub content: ContentExtent,
    pub scale: f32,
    pub host: HostSurface,
}

pub struct NotchLayout {
    pub frame: Rect,
    pub radius: f32,
    pub hit: HitMap,
    pub regions: RegionPlan,
}

impl NotchLayout {
    pub fn solve(input: LayoutInput) -> Self;
}

pub struct HitMap { /* painted and seam rectangles in logical pixels */ }

impl HitMap {
    pub fn paints(&self, p: Point) -> bool;       // exact painted surface
    pub fn owns_hover(&self, p: Point) -> bool;   // painted surface plus <= 32 px seam
}

pub struct RegionPlan {
    pub rects: Vec<Rect>,
    pub seam_px: f32, // 0..=32
}
```

`paints` decides `HTCLIENT` or `HTTRANSPARENT`. `owns_hover` only decides whether hover state is retained while the pointer crosses a one-pixel seam between two painted shapes. A click on a seam must follow `paints`, never `owns_hover`.

```rust
// model/settings.rs
pub struct Settings {
    values: BTreeMap<String, String>,
    extras: BTreeMap<String, String>,
}

impl Settings {
    pub const KNOWN_KEY_COUNT: usize = 41; // bloom/SETTINGS.md, all bloom- prefixed
    pub fn from_pairs(pairs: impl IntoIterator<Item = (String, String)>) -> Self;
    pub fn to_pairs(&self) -> BTreeMap<String, String>;
    pub fn bool(&self, key: Key, default: bool) -> bool;
    pub fn text<'a>(&'a self, key: Key, default: &'a str) -> &'a str;
    pub fn set(&mut self, key: Key, value: impl Into<String>);
    pub fn unknown_keys(&self) -> impl Iterator<Item = (&str, &str)>;
}
```

`Settings` is typed at the call site and string-valued on disk, because the existing file is a flat map of strings. `extras` is the rollback contract. A key this build does not know must survive a save unchanged, in its original order-independent map form.

```rust
// notify.rs
pub enum Notify {
    Quota(QuotaSnapshot),
    Media(MediaDelta),
    Host(HostSurface),
    Settings(SettingsChanged),
    Timer,
    Shelf(ShelfDelta),
    Audio(Spectrum),
    Power(PowerEvent),
    Drag(DragEvent),
}

pub enum NotifyKey { Quota, Media, Host, Settings, Timer, Shelf, Audio, Power, Drag }

pub struct NotifyBus { /* one pending value per key, one frame deadline */ }

impl NotifyBus {
    pub fn post(&mut self, notify: Notify);          // replaces same-key pending value
    pub fn take_frame(&mut self, now: Instant) -> Vec<Notify>; // at most 60 Hz
}
```

`Audio` is replaced, never queued. A dropped FFT frame is invisible. A queued backlog is a lagging visualizer. Every key shares one frame deadline so a burst of quota, media, and audio changes paints once.

```rust
// model/motion.rs
pub struct Spring {
    pub value: f32,
    target: f32,
    velocity: f32,
    stiffness: f32,
    damping: f32,
}

impl Spring {
    pub fn new(value: f32, stiffness: f32, damping: f32) -> Self;
    pub fn set_target(&mut self, target: f32);
    pub fn step(&mut self, dt: Duration) -> f32; // clamps dt to 32 ms
    pub fn settled(&self) -> bool;                // |target - value| < 0.5 and |v| < 0.5
}
```

The dt clamp matters. A suspended laptop can deliver a multi-second delta, and an unclamped spring explodes into a visible jump.

```rust
// platform/window.rs
pub struct AdoptOptions {
    pub click_through_regions: bool,
    pub topmost: bool,
    pub no_activate: bool,
}

pub struct AdoptedWindow {
    pub hwnd: HWND,
    pub previous_style: i32,
    pub previous_ex_style: i32,
}

pub fn adopt(window: &gpui::Window, options: AdoptOptions) -> Result<AdoptedWindow, AdoptError>;

pub unsafe extern "system" fn notch_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT;
```

`adopt` is the only function allowed to call `SetWindowLongPtr`, `SetWindowSubclass`, `SetWindowRgn`, or `SetWindowPos` for style or z-order. `notch_proc` owns `WM_NCHITTEST`, `WM_MOUSEACTIVATE`, `WM_STYLECHANGED`, and the DPI and display-change messages that force a re-adopt.

```rust
// app.rs
pub struct Bloom {
    pub settings: Entity<Settings>,
    pub layout: NotchLayout,
    pub quota: Entity<QuotaView>,
    pub media: Entity<MediaView>,
    pub host: Entity<HostView>,
    pub windows: WindowRegistry,
    pub notify: NotifyBus,
}
```

`Bloom` is the only owner of entities. Views read snapshots and emit typed actions. Views do not own services.

### 3.5 State ownership

| Concern | Owner | Rule |
| --- | --- | --- |
| Notch geometry, hit maps, corner policy | `model/layout.rs`, `model/notch.rs` | Pure functions. No OS calls. No clock reads. |
| Window styles, z-order, DPI, subclass | `platform/window.rs` | Only writer of `HWND` state |
| Settings schema, defaults, coercion | `model/settings.rs` | No file IO |
| Settings file, atomic write, external watch | `platform/settings_file.rs` | Only reader and writer of `%APPDATA%\com.sehaz.bloom\settings.json` |
| Quota helper process and snapshot cache | `services/quota.rs` | Only owner of the `agentquota.exe --quota-service` child |
| Quota arcs and reset text | `model/quota.rs` | Consumes a snapshot, returns view data |
| SMTC, connector, lyrics fetch | `services/media.rs`, `services/connector.rs`, `services/lyrics.rs` | No paint types |
| WASAPI loopback and FFT | `platform/audio.rs` | Publishes `Spectrum` through `Notify`, never a full notch render |
| Host surface detection and anchoring | `platform/hooks.rs`, `model/host.rs` | Detection is OS, placement math is model |
| OLE drop target and drag source | `platform/ole.rs` | Only place that calls `RevokeDragDrop`, `RegisterDragDrop`, `DoDragDrop` |
| Timer and shelf state | `model/timer.rs`, `model/shelf.rs` | Pure |
| Entity graph and action loop | `app.rs` | Only place that constructs views |
| Diagnostics and log rotation | `platform/hooks.rs` plus one log module | Every subsystem may log through one interface, no direct file writes |

### 3.6 Window lifecycle

| Window | GPUI kind | Creation | Lifetime | Activation |
| --- | --- | --- | --- | --- |
| Notch | borderless, layered, `WS_EX_NOACTIVATE`, `WS_EX_TOOLWINDOW` | Once at startup | Whole process | Never activatable. `MA_NOACTIVATE` and no `activate_window` |
| Settings | `WindowKind::Normal` | First open | Persistent after first open, hidden when closed | Activatable. Standard focus, keyboard, IME |
| HUD | `WindowKind::PopUp` | First volume, brightness, or mixer event | Destroyed after 60 s idle | No foreground steal. Shown above the notch by `ZOrderStack` |
| Overlay | None | Deleted | Not created | Fullscreen handling moves into `platform/hooks.rs` and notch mode |

Rules:

- One persistent notch window. Mode changes set a fixed height for that mode. No per-frame `SetWindowPos`, no resize animation driven through the OS.
- The Settings window is singletons. A second request focuses the existing window.
- The HUD is destroyed, not hidden, after 60 seconds idle. A hidden window keeps its GPU and message resources and defeats the memory goal.
- The separate fullscreen `overlay` window is deleted. The current app creates it at boot even when unused, which is why one renderer holds 27.5 MB Private Commit for 0.7 MB Private Working Set in the baseline.
- The notch is never activated, including on drag-over. Bloom's `IDropTarget` must replace GPUI's own target, because GPUI's target calls `cx.activate(true)`.

### 3.7 Scope decisions

| Area | v1 decision | Deferred or removed |
| --- | --- | --- |
| Quota helper | Keep the Go `agentquota.exe --quota-service` subprocess through P8 and P9. Start it before `Application::new`. | The Rust port is a separate post-GPUI track, P10 to P14, after the native app has shipped |
| Dead Tauri surface | Delete `tray.rs` dock and launcher code (800 lines), disabled `updater.rs`, `excluded.rs`, 21 dead commands, and `bloom-dock-*` keys | Nothing to keep |
| Camera Check | Cut from v1 | Defer behind a Media Foundation feature flag |
| Prompter notes | Not a native editor in v1 | Defer to a Notepad shell-out |
| Shelf | Single-item drag-in and drag-out | Shelf batch drag-out deferred |
| Decorative motion | Drop `reactbits` decoration | Reintroduce only with a named product reason |
| Tests | Replace 99 Playwright tests with about 80 pure Rust `model/` tests, about 19 `#[gpui::test]` `TestAppContext` tests, a `--shot` `PrintWindow` pixel diff, and a live Win32 smoke suite | No Playwright in the native app |
| Settings | All 41 keys plus `extras` preservation | No schema migration in v1 |

The test split is a target, not a quota. The rule is that every ported behavior lands with a pure test where the logic is pure, a `TestAppContext` test where GPUI entity behavior matters, and a live probe where the OS is involved.

### 3.8 Post-GPUI Rust Quota Architecture (`/architect` decision: In-Process vs Self-Re-Exec/Subprocess)

The migration in P0 to P9 keeps the Go `agentquota.exe` helper. It is the one live component with 11 authenticated readers, DPAPI and Chromium secret unsealing, CLI process trees, and Claude Code hook paths already installed on user machines. P10 to P14 port it as a separate track. The recommended start is after P8 ships, so a quota reader bug cannot block or corrupt the UI rewrite. An early start after P3 is allowed only on the explicit operator decision recorded in section 4.1.

The single-crate decision in section 3.1 still governs `bloom-native` through P9. P10 adds exactly one crate because the hook binary must not link `gpui`, D3D11, or the UI. That crate is `crates/bloom-quota/`, and it produces both a library for `bloom-native` and a small console-subsystem `agentquota.exe` for the command line and Claude Code hooks.

#### 3.8.1 Verified Go surface inventory

Line counts are physical lines including blanks. Test counts are `func Test` functions.

| Surface | Path | Size | Decision |
| --- | --- | --- | --- |
| Quota readers and model | `quota/` | 25 source files, 7,768 lines; 40 test files, 8,436 lines; 233 tests | Port to `crates/bloom-quota` |
| Core IO, JSON, and time | `internal/core/` | 4 source files, 1,449 lines; 12 tests | Port the subset the quota crate uses |
| Process runner | `internal/proc/` | 3 source files, 421 lines; 4 tests | Port `Find`, `Hidden`, `Spawn`, `Home`, and the Job Object runner |
| Claude hooks and CLI dispatch | `claude_statusline.go`, `claude_activity.go`, and the CLI paths in `main.go` | 457 and 510 lines, plus flag dispatch | Port `--print` and every Claude hook and installer flag |
| Standalone Go GUI | `widget/`, `internal/win/`, `internal/raster/`, `internal/text/`, `internal/marks/`, and the root GUI code | 1,907 + 1,501 + 768 + 405 + 205 lines, plus about 1,240 root GUI, taskbar, and `--shot` lines | Delete, do not port |
| Headless service entry | `cmd/quota-service/` | 61 lines | Replace with the `[[bin]] name = "agentquota"` entry |
| Unused pet package | `internal/pet/` | 2 source files, 1,460 lines; 14 tests; zero Go importers | Delete; live pet IPC stays on Bloom's `pet_bridge` |
| Scratch probes | `docs/scratch/taskbar-focus/*.go` | 2 files, 168 lines, both `//go:build ignore` | Delete |

The port is about 10,000 source lines. The deletion is about 6,300 source lines before the root GUI code and the scratch probes, and about 7,700 including them.

Two source checks settle the dependency choice:

- `quota/quota.go:356-364` holds all five `regexp2` patterns: ANSI escape, reset date, Kiro plan name, usage bar, and credit coverage. None uses a lookaround, a backreference, or a conditional, so all five are RE2-compatible. Use the standard Rust `regex` crate. Do not add `fancy-regex`.
- `internal/proc/proc_windows.go:23-26` documents that `.cmd` and `.bat` arguments are quoted exactly as Rust's `std::process::Command` quotes them, and `:114` notes that Rust already holds the child handle. Rust's standard library owns the safe batch quoting, and `Child::as_raw_handle()` feeds `AssignProcessToJobObject`. Do not reimplement either.

One porting trap lives in the regex move. The five patterns use `regexp2`, which follows .NET classes, so `\s` and `\d` are Unicode there. Go's standard `regexp` is ASCII, and Rust's `regex` is Unicode by default. Neither default can be assumed to match every pattern. The Kiro fixtures must pin `\s`, `\d`, and `\b` behavior before P12 closes. Use `(?-u:\s)` only where a fixture proves the ASCII class; do not rewrite all five patterns to ASCII by habit.

#### 3.8.2 The Windows subsystem and hook latency constraint

`bloom.exe` carries `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` at `bloom/src-tauri/src/main.rs:1`. A release build therefore has no console. That is correct for the notch and wrong for the quota command line:

- `--print` writes 11 rows to stdout and exits 1 when any reader failed. A windows-subsystem image launched from a terminal does not attach to that terminal's console reliably, so the output and the exit code can disappear.
- Claude Code spawns `--claude-statusline` on every render. The bridge relays the original stdin and stdout to the user's previous status-line renderer, bounds that renderer at 10 s (`claude_statusline.go:25`), and then waits at most 150 ms for a Claude snapshot to forward (`claude_statusline.go:28`). A slow start is a visible status-line stall.
- `--claude-activity-bridge` runs on every Claude Code hook, has a 1 s named-pipe deadline (`claude_activity.go:28`), and must exit 0 even when the pipe is missing or busy. A hook that blocks or fails can disturb a Claude Code turn.

Linking `gpui`, D3D11, and the UI into that binary would add tens of megabytes and loader work to a per-render path. P10 therefore introduces one lightweight crate with no `gpui` and no D3D11:

```toml
[dependencies]
reqwest = { version = "0.12", default-features = false, features = ["blocking", "json", "rustls-tls"] }
serde = { version = "1", features = ["derive"] }
serde_json = { version = "1", features = ["preserve_order"] }
regex = "1"
chrono = { version = "0.4", features = ["serde"] }
aes-gcm = "0.10"
base64 = "0.22"
sha2 = "0.10"
glob = "0.3"
windows = { version = "0.62", features = ["Win32_Foundation", "Win32_Security_Cryptography", "Win32_System_JobObjects", "Win32_System_Threading", "Win32_Storage_FileSystem", "Win32_System_Pipes"] }

[[bin]]
name = "agentquota"
path = "src/bin/agentquota.rs"

[profile.release]
lto = true
codegen-units = 1
strip = true
panic = "unwind" # Shape 1 needs catch_unwind around readers
```

`agentquota` keeps the console subsystem. Only `bloom.exe` is windows-subsystem. Adding `#![windows_subsystem = "windows"]` to the helper would break `--print` and the hook stdout path.

Target: a 3-5 MB release binary and a hook process spawn under 15 ms on the operator's machine. P13 and P14 measure the real numbers; section 5 carries them as unproven until then. The versions above are planning pins. P10 rechecks them against the resolved `gpui 0.2.2` tree and the current stable `windows` crate before merge.

#### 3.8.3 Two shapes compared

| Dimension | Shape 1: in-process `bloom-quota::Poller` plus on-demand `agentquota.exe` | Shape 2: Rust `agentquota.exe --quota-service` subprocess |
| --- | --- | --- |
| Idle process count | 1 (`bloom.exe`) | 2 (`bloom.exe` plus one helper) |
| RAM against the Go helper (9.7 MB Private Working Set, 58.1 MB Private Commit) | About 5-8 MB Private Working Set and 45-55 MB Private Commit saved | About 4-8 MB Private Working Set and 15-20 MB Private Commit total, still far below Go |
| Crash isolation | HTTP and DPAPI readers run on per-agent threads under `std::panic::catch_unwind`. A native FFI abort or access violation can still close the notch. | The OS isolates every reader failure, including an abort, from the notch. |
| Bloom integration | `bloom-native/src/services/quota.rs` owns the poller directly. No stdio JSONL pipe and no `include_bytes!` helper embed at runtime. | Reuses P3's `services/quota.rs` supervisor and the v1 JSONL protocol with no UI change. |
| Risky CLI processes | Still isolated in Windows Job Objects with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. | Same Job Objects, plus the service process boundary. |
| Failure blast radius | A reader that aborts the process takes the notch with it. | A reader that aborts the helper leaves the notch alive and shows stale data. |
| Startup cost | Quota work starts in the UI process before `Application::new`. | Helper starts before `Application::new`, as the Go helper does today. |

Shape 1 wins the resource and simplicity comparison. The Go helper is 9.7 MB Private Working Set and 58.1 MB Private Commit in the baseline, while the GPUI prototype is 26.3-28.3 MB Private Working Set. An in-process Rust poller has to fit inside that budget, not beside it. Shape 1 also requires `panic = "unwind"` in the `bloom-native` release profile. Do not set `panic = "abort"` while `catch_unwind` is the reader guard.

Shape 2 wins the isolation comparison and costs one extra idle process. Its estimated 4-8 MB Private Working Set and 15-20 MB Private Commit stay far below the Go helper's 9.7 MB and 58.1 MB. It is also the only shape that can be dropped into P3 without touching the UI.

#### 3.8.4 Recommended two-stage convergence

Use Shape 2 during P10 to P13. The Rust `agentquota.exe --quota-service` speaks the same v1 JSONL as the Go helper, and Rust `agentquota --print` can be diffed against `go run . --print` with no Bloom UI churn. Reader PRs compare one source at a time, and the Go helper remains the shipping default.

At P14, default to Shape 1. `bloom-native` links `bloom-quota`, owns the poller in process, deletes the steady-state daemon and the `include_bytes!` embed, and keeps the tiny console `agentquota.exe` on disk only for `--claude-statusline`, `--claude-activity-bridge`, `--install-claude-feed`, `--install-claude-activity`, `--uninstall-claude-activity`, and `--print`. Keep Shape 2 instead if the operator chooses OS-level reader crash isolation at the P14 gate. That choice is decision 4 in section 5.2.

The parity gate does not depend on the shape choice. Both shapes must answer the same `--print` rows and the same `--quota-service` fixtures before any Go file is deleted.

`Rust-only` in this plan means the Windows application, the quota library, the console helper, the hooks, and the build toolchain. P8 keeps `bloom/connectors/**` and `bloom/website/**`, so JavaScript remains in those paths. P14 also deletes `native/taskbar/**` and the `docs/scratch/taskbar-focus/**` probes, because their only client was the Go taskbar host. Porting the connector runtime or the website is out of scope for P10 to P14.

#### 3.8.5 Concrete Rust quota module layout

```text
crates/bloom-quota/
  Cargo.toml
  src/
    lib.rs
    model.rs              Reading, Window, Group, Detail, ResetCredits, State
    roster.rs             ItemAll in exact order, display names, Present()
    schedule.rs           Book, Poller, Visibility, Stale, cadence
    protocol.rs           v1 hello, ready, snapshot, agents, refresh, shutdown
    core_io.rs            share_open, share_read_file, atomic_rename_retry, parse_json, Support paths and failure log
    num.rs                Custom() and DotnetDouble()
    time_parse.rs         ParseTime()
    proc_win.rs           Find, Hidden, Spawn, Home, ProcRunner
    safe_storage.rs       DPAPI and Chromium v10 AES-256-GCM
    backoff.rs            429 backoff with Retry-After
    claude_snapshot.rs    status-line rate_limits snapshot store
    claude_reset_cache.rs exact-token-hash reset history
    claude_watch.rs       .claude.json watch and fallback
    hooks_statusline.rs   --claude-statusline and --install-claude-feed
    hooks_activity.rs     bridge plus install and uninstall
    readers/
      mod.rs              QuotaReader registry, all 11 IDs registered
      claude.rs
      kiro.rs
      codex.rs
      codex_tail.rs
      opendesign.rs
      copilot.rs
      devin.rs
      antigravity.rs
      grokbot.rs
      commandcode.rs
      qoder.rs
      opencode.rs
    bin/
      agentquota.rs       console entry and flag dispatch
  tests/
    fixtures/
      http/
      cli/
      claude/
      protocol/
    readers_http.rs
    readers_cli.rs
    hooks_statusline.rs
    hooks_activity.rs
    parity.rs
```

Core traits and types:

```rust
pub trait QuotaReader: Send + Sync {
    fn id(&self) -> &'static str;
    fn present(&self) -> bool;                       // cheap file or PATH check
    fn read(&self, now: DateTime<Utc>) -> Reading;   // network, disk, or process
}

pub struct Reading {
    pub used: Option<f64>,
    pub detail: String,
    pub reset_5h: Option<DateTime<Utc>>,
    pub plan: String,
    pub summary: String,
    pub reset_label: String,
    pub windows: Vec<Window>,
    pub groups: Vec<Group>,
    pub details: Vec<Detail>,
    pub reset_credits: Option<ResetCredits>,
    pub observed_at: Option<DateTime<Utc>>,
}

pub struct Book { /* latest attempt, last good, busy set, next due */ }

pub struct Poller { /* Book, Visibility, read callback, changed callback */ }

impl Poller {
    pub fn new(
        read: Arc<dyn Fn(&'static str, DateTime<Utc>) -> Reading + Send + Sync>,
        visible: Arc<Visibility>,
        changed: Arc<dyn Fn() + Send + Sync>,
    ) -> Self;
    pub fn refresh(&self, force: bool);
    pub fn refresh_one(&self, id: &'static str);
    pub fn display(&self, id: &str) -> (State, Reading, Option<String>);
}
```

`QuotaReader::read` receives `now` so every time-dependent parser is deterministic in tests. `present` never touches the network or starts a process. The `Book` keeps the last good reading beside the latest attempt, and `Poller` keeps at most one in-flight read per agent.

```rust
pub struct ProcRunner { job: OwnedHandle }

impl ProcRunner {
    pub fn create() -> io::Result<Self>;
    pub fn run(&self, command: &mut Command, timeout: Duration, output_cap: usize)
        -> Result<ProcOutput, ProcError>;
}
```

`ProcRunner` sets `CREATE_NO_WINDOW`, assigns the child to a Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, kills the tree on timeout, and enforces the output cap. It is the only place the quota crate starts a process.

```rust
pub struct SafeStorage;

impl SafeStorage {
    pub fn unprotect_dpapi(blob: &[u8]) -> Result<Vec<u8>, SafeStorageError>; // CRYPTPROTECT_UI_FORBIDDEN
    pub fn decrypt_chromium_v10(blob: &[u8]) -> Result<String, SafeStorageError>; // v10 + 12-byte nonce + AES-256-GCM
}
```

`core_io` carries the two Windows behaviors the Go tree already depends on:

```rust
pub fn share_open(path: &Path) -> io::Result<File>; // FILE_SHARE_READ | WRITE | DELETE
pub fn share_read_file(path: &Path) -> io::Result<Vec<u8>>;
pub fn atomic_rename_retry(from: &Path, to: &Path) -> io::Result<()>;
pub fn parse_json(text: &str) -> Result<Value, JsonError>; // preserve order, lossy UTF-8, depth 64
```

`atomic_rename_retry` is not `std::fs::rename`. It follows `core.Rename`: try the replace, then `FileRenameInfoEx` with POSIX semantics when the first call is denied, and retry both for up to 2 s while the target stays locked. An antivirus scanner can hold a freshly written temp file without `FILE_SHARE_DELETE`, and a plain `rename` loses that write.

#### 3.8.6 Non-negotiable porting invariants and traps

**Roster and cadence.** `ItemAll` at `quota/quota.go:146` is the only order:

```text
claude, kiro, codex, opendesign, copilot, devin, antigravity, grokbot, commandcode, qoder, opencode
```

`quota/schedule.go:122-125` sets the cadence. The 30 s agents are `copilot`, `devin`, and `grokbot`. The 5 min agents are `claude`, `kiro`, `codex`, `opendesign`, `antigravity`, `commandcode`, `qoder`, and `opencode`. The project `AGENTS.md:47` lists only six of the eight 5 min agents and omits Codex and Open Design. The code is authoritative. P14 updates that sentence.

**Number and time formatting.** `Custom()` at `quota/num.go:17-90` takes the value to 15 significant digits, rounds half away from zero, trims trailing zeros, and preserves the sign of a negative value that rounds to zero (`-0`). `codexWindowLabel` uses `RoundToEven` for hour labels. `ParseTime` at `quota/quota.go:254` accepts at most 42 characters, treats a stamp without a zone as local time, and keeps `Z` as UTC. These are .NET display contracts, not cosmetic choices. Port the existing vectors before adding a reader.

**Core IO.** `core.ParseJSON` is not `serde_json::from_str` plus hope. It enforces depth 64, rejects trailing content, decodes UTF-8 and UTF-16 BOMs lossily, and preserves object key order. `core.Rename` retries the two Windows rename paths for up to 2 s. `core.Open` allows other handles to rename or delete while the file is open. Every file the quota crate writes must go through these helpers. `Find` must keep the Kiro `ProgramFiles` and `LOCALAPPDATA` fallback; a PATH-only search breaks Kiro on a default install.

**Claude security invariants.** These are hard requirements, not implementation notes:

- Credentials are read-only. Never refresh them, never log them, never cache the token beyond the process lifetime.
- Reset history is scoped by the exact `sha256(scope + NUL + token)` identity and the scope hash. The record is version 1 and capped at 16 KiB. A changed token must not read the previous account's history.
- Cached Claude usage still shows why reset grants are unavailable. Do not drop the reason when the live call fails.
- `olderThanGood` keeps the newest Claude observation. A status-line snapshot or `.claude.json` read older than the good reading must not move the display backward.
- `--install-claude-feed` saves only the `statusLine` object in its backup, never a full `settings.json`. It must preserve the user's existing renderer and relay that renderer's stdin and stdout.
- `--claude-activity-bridge` writes `\\.\pipe\bloom-agent-activity` with a 1 s deadline and always exits 0.
- Installed Claude hooks may point at an old `agentquota.exe` path. The upgrade must keep those hooks working or migrate them in one atomic settings write. It must never leave a hook pointing at a deleted binary.

**Service protocol.** `--quota-service` speaks v1 JSONL. Every request is `hello`, `refresh`, `agents`, or `shutdown`. Every event is `ready`, `snapshot`, `bye`, or `error`. An `agents` request replaces the hidden set; hidden agents are omitted from snapshots and are not read. A snapshot with every agent hidden still sends an empty array. The Rust service must pass the Go transcript fixtures before P14.

**Print format.** `--print` keeps Go's format at `main.go:150-158`: the ID in an 8-character left column, the percent in a 5-character column, then the detail. It exits 1 when any reader failed. Do not add timestamps, colors, or a summary line.

**Parity harness.** `scripts/quota-parity.ps1` runs `go run . --print` and Rust `agentquota --print` back to back. It compares:

- exit code, exactly;
- agent IDs and order, exactly;
- state (`OK`, `Stale`, `Failed`, `Waiting`), exactly;
- percentages, normalized through `Custom(value, 0)`;
- reset instants, normalized to UTC and to "none" when zero;
- details, after trimming volatile timing text.

It also replays `--quota-service` fixtures through both binaries and compares every JSON field, including hidden-agent filtering and the empty-snapshot shape. On saved fixtures, `--print` output and service JSONL are byte-for-byte. On live accounts, normalize only values that can move between reads: percentages, reset instants, and timing text. IDs, order, state, and field names stay exact. It runs in CI on fixtures and on the operator's machine against live accounts before P14.

---

## 4. Multi-Phase Migration Plan

### 4.1 What changes

Bloom stops being a Tauri shell around three WebView2 windows and becomes one native Rust process with a GPUI notch. The Go quota helper stays through P9. P0 cleanup ships first and independently as 3.11, because it improves the shipping app whether or not the migration continues. P1 and P2 prove the platform. P3 through P7 port the product surfaces behind a gate. P8 cuts over to 4.0 and deletes the Tauri and WebView2 app. P9 closes the rollback window. The optional post-GPUI track, P10 through P14, replaces the Go quota helper with Rust and deletes the Go toolchain, which is the only path to a single-language Rust-only repo.

**PR order.** `P0`, `P1`, `P2 [GO/NO-GO GATE]`, `P3`, `P4`, `P5`, `P6`, `P7`, `P8 [CUTOVER SIGN-OFF]`, `P9`, then optionally `P10`, `P11`, `P12`, `P13`, `P14 [RUST-ONLY GATE]`.

| PR | Title | Depends on | Parallel track | Release |
| --- | --- | --- | --- | --- |
| P0 | Prune dead surface and self-inflicted startup delay | Trunk | Independent of P1 | Ships as 3.11 |
| P1 | Native scaffold and Win32 notch shell | Trunk | Independent of P0 | Internal build |
| P2 | Settings, TextField and IME, AccessKit spike | P1 | None | Internal build, hard gate |
| P3 | Quota surface | P2 | With P4 and P5 | Internal build |
| P4 | Media, queue, lyrics, WASAPI FFT | P2 | With P3 and P5 | Internal build |
| P5 | Host surface, timer, shelf, OLE, status, overview | P2 | With P3 and P4 | Internal build |
| P6 | On-demand HUD and remaining Settings tabs | P4, P5 | After the P3/P4/P5 wave | Internal build |
| P7 | Hardening, 12-hour soak, parity matrix | P3, P4, P5, P6 | None | Release candidate |
| P8 | Cutover to 4.0 and delete Tauri and WebView2 | P7 plus operator sign-off | None | 4.0 |
| P9 | Post-cutover cleanup | P8 plus rollback window | None | 4.0.x |
| P10 | Rust quota crate, core IO, scheduling, protocol, and parity harness | P8 (may start after P3) | Independent of P11 to P13 | Internal build |
| P11 | Rust HTTP and DPAPI quota readers | P10 | Parallel with P12 and P13 | Internal build |
| P12 | Rust CLI quota readers | P10 | Parallel with P11 and P13 | Internal build |
| P13 | Rust Claude reader, caches, and Claude Code hooks | P10 | Parallel with P11 and P12 | Internal build |
| P14 | Quota cutover, Go deletion, and Rust-only repo | P11, P12, P13 plus operator sign-off | None | Optional 4.1 |

**Dependency graph:**

```text
trunk
├── P0  (independent, ships 3.11) ──────────────────────────────► 3.11
│
└── P1 ── P2 [GO/NO-GO] ──┬── P3 ───────────────────────┐
                          ├── P4 ──┐                    │
                          └── P5 ──┴── P6 ──────────────┴── P7 ── P8 [SIGN-OFF]
                                                                       │
                                                     ┌─────────────────┴────────┐
                                                     ▼                          ▼
                                                     P9                        P10
                                                                          ┌──────┼──────┐
                                                                          ▼      ▼      ▼
                                                                         P11    P12    P13
                                                                          └──────┼──────┘
                                                                                 ▼
                                                                      P14 [RUST-ONLY GATE]
```

P10 branches from the P8 merge commit. It may branch from the P3 merge commit instead if the operator wants the Rust crate started before 4.0 ships. P11, P12, and P13 branch from the P10 merge commit and run in parallel. P14 branches after P11, P12, P13, and P9 have merged, because it edits CI, `AGENTS.md`, and the Bloom quota service that P9 may also touch.

Branch rules:

- `P0` and `P1` branch from trunk and touch disjoint paths. They may merge in either order.
- `P3`, `P4`, and `P5` branch from the P2 merge commit and run in parallel. Each owns a separate `ui/notch/panels/` file and a separate service module, so they do not share a file.
- `P6` branches after both P4 and P5 merge. It needs the music panel and the host surfaces it frames.
- `P7` branches only after P3, P4, P5, and P6 are all merged. It measures the assembled app.
- `P8` branches after P7 and after the operator signs the parity evidence.
- `P9` starts only after the 4.0 rollback window closes.
- `P10` branches from the P8 merge commit, or from the P3 merge commit on an explicit early-start decision. It writes only the new `crates/bloom-quota/` tree, the new parity script, and an additive CI job.
- `P11`, `P12`, and `P13` branch from the P10 merge commit and run in parallel. P10 creates every reader stub and registers all 11 IDs, so each reader PR owns only its own files and fixtures.
- `P14` branches after P9, P11, P12, and P13 merge. It is the only PR allowed to wire `bloom-native` to `bloom-quota` and delete Go paths.

**Path ownership.** No two open PRs may touch the same file.

| PR | Directories and files it may touch |
| --- | --- |
| P0 | `bloom/src-tauri/src/{tray,updater,excluded,main,commands,services,diagnostics}.rs`, new `bloom/src-tauri/src/backup_retention.rs`, `bloom/src-tauri/tauri.conf.json`, `bloom/src/App.tsx`, `bloom/src/Overlay.tsx`, `bloom/scripts/**` |
| P1 | New `bloom-native/**`, root `.gitignore`, `.github/workflows/ci.yml` (additive native job only) |
| P2 | `bloom-native/src/{app.rs,model/settings.rs,platform/settings_file.rs,ui/text_field.rs,ui/settings/mod.rs,ui/settings/window.rs}`, `bloom-native/tests/fixtures/settings/**` |
| P3 | `bloom-native/src/{services/quota.rs,model/quota.rs,ui/notch/panels/quotas.rs}`, `bloom-native/assets/marks/**`, `bloom-native/tests/fixtures/quota/**`, `quota/roster_dump_test.go`, `quota/testdata/roster.json` |
| P4 | `bloom-native/src/{services/media.rs,services/connector.rs,services/lyrics.rs,platform/audio.rs,ui/notch/panels/music.rs}`, `bloom-native/tests/fixtures/media/**` |
| P5 | `bloom-native/src/{platform/ole.rs,platform/power.rs,platform/sysinfo.rs,platform/brightness.rs,model/timer.rs,model/shelf.rs,model/host.rs,ui/notch/panels/status.rs,ui/notch/panels/overview.rs,ui/notch/panels/pet.rs}`, `bloom-native/tests/fixtures/host/**` |
| P6 | `bloom-native/src/{ui/hud/**,ui/notch/rounding.rs,ui/settings/tabs/**,app.rs}` |
| P7 | `bloom-native/tests/**`, `bloom-native/scripts/**`, `docs/verification/bloom-native/**` |
| P8 | `bloom/src-tauri/**` (delete), `bloom/src/**` (delete), `bloom/package.json`, `bloom/vite.config.ts`, `bloom/index.html`, `bloom/overlay.html`, `bloom/settings.html`, `bloom/playwright.config.ts`, `bloom/e2e/**` (delete), `.github/workflows/ci.yml`, installer and release scripts, `bloom/AGENTS.md`, `AGENTS.md`, `DESIGN.md`, `SETTINGS.md` |
| P9 | `bloom/scripts/**`, remaining docs, `docs/verification/bloom-native/**` |
| P10 | New `crates/bloom-quota/**`, new `scripts/quota-parity.ps1`, `.github/workflows/ci.yml` (additive Rust quota job only) |
| P11 | `crates/bloom-quota/src/readers/{devin,commandcode,grokbot,qoder,codex,codex_tail}.rs`, `crates/bloom-quota/tests/readers_http.rs`, `crates/bloom-quota/tests/fixtures/http/**` |
| P12 | `crates/bloom-quota/src/readers/{kiro,opendesign,copilot,antigravity,opencode}.rs`, `crates/bloom-quota/tests/readers_cli.rs`, `crates/bloom-quota/tests/fixtures/cli/**` |
| P13 | `crates/bloom-quota/src/{claude_snapshot,claude_reset_cache,claude_watch,hooks_statusline,hooks_activity}.rs`, `crates/bloom-quota/src/readers/claude.rs`, `crates/bloom-quota/src/bin/agentquota.rs`, `crates/bloom-quota/tests/{hooks_statusline,hooks_activity}.rs`, `crates/bloom-quota/tests/fixtures/claude/**` |
| P14 | `bloom-native/src/{services/quota.rs,app.rs,main.rs}`, `bloom-native/Cargo.toml`, all Go paths plus `go.mod` and `go.sum`, `native/taskbar/**`, `docs/scratch/taskbar-focus/**`, `.gitattributes`, `.github/workflows/ci.yml`, `AGENTS.md`, `bloom/AGENTS.md`, the roster fixture and test, and release scripts |

The P2 Settings window and the P6 Settings tabs share the Settings module by design. P2 owns `ui/settings/mod.rs` and `ui/settings/window.rs`; P6 owns `ui/settings/tabs/**`. P2 is merged long before P6 opens, so they are never concurrent. Any other overlap means one PR has grown past its change and must be split.

P9 and P10 both edit `.github/workflows/ci.yml`. If P9 is still open, P10 lands the crate and parity script first, then adds its CI job after P9 merges. The crate work may start on a branch that does not touch the workflow file.

**Global rules for every PR:**

- Pin `gpui = "=0.2.2"`. No patch section, no `[patch.crates-io]`, no vendored copy.
- Never call `activate_window` or `cx.activate` on the notch. Never keep GPUI's drop target on the notch.
- One persistent notch window. No per-frame window moves or style writes.
- Settings must round-trip 3.11 and 4.0 keys in both directions.
- Every live box runs on a real Windows desktop, not a headless harness.
- Evidence for every box belongs in a PR comment or a file under `docs/verification/bloom-native/`, not in a chat transcript.
- One PR is one change. If a box needs a second unrelated change, stop and split the PR.
- `P10` to `P13` keep the Go `agentquota.exe` as the shipping helper. Rust output is compared, never made the default, until P14.
- The quota crate must not depend on `gpui`, D3D11, Tauri, or `bloom-native`. The dependency runs the other way, from `bloom-native` to `bloom-quota`.
- Every reader keeps credentials read-only, never logs a token, and never caches one beyond the process lifetime.
- No Go file is deleted before the P14 parity gate is signed.

### 4.2 P0: Prune dead surface and remove self-inflicted startup delay (ships as 3.11)

The shipping app earns the first win before any native code exists. This PR removes work Bloom does to itself, and it stops the log flood that makes every later startup measurement unreliable.

**Depends on**
- [ ] Trunk at Bloom 3.10.0, no native PR merged.
- [ ] A release build of trunk tagged as the P0 baseline, with the startup probe in place.
- [ ] Operator confirms the 3.11 version number for the release notes.

**Files touched**
- [x] `bloom/src-tauri/src/tray.rs`: delete the dock and launcher surface, 800 lines.
- [x] `bloom/src-tauri/src/updater.rs` and `bloom/src-tauri/src/excluded.rs`: delete the disabled updater code.
- [x] `bloom/src-tauri/src/main.rs`: remove the deleted registrations and menus, add the backup-retention call.
- [x] `bloom/src-tauri/src/commands.rs`: delete the 21 commands that serve only the removed surface.
- [x] `bloom/src-tauri/tauri.conf.json`: remove the eagerly created `overlay` window declaration.
- [x] `bloom/src/Overlay.tsx`: remove the 2,800 ms version-bump splash gate at line 665.
- [x] `bloom/src/App.tsx`: remove the 400 ms initial reconciliation gate at line 1521. Keep the 1,000 ms `sync_appbar` settle timer at line 1504.
- [x] `bloom/src-tauri/src/services.rs` or `bloom/src-tauri/src/diagnostics.rs`: emit `main_appbar` pin state on change, not per poll tick.
- [x] New `bloom/src-tauri/src/backup_retention.rs`: cap old executables in `%LOCALAPPDATA%\bloom\`.
- [ ] `bloom/scripts/**`: release helper that creates the backup executable uses the same cap.

**One change built**
- [x] Dead Tauri surface and its commands are gone, and nothing in the tree references them.
- [x] The `overlay` window is created on first demand instead of at boot.
- [x] The two self-inflicted delays are removed or corrected at their source.
- [x] `main_appbar` logging is change-driven.
- [x] Old backup executables are capped by count and age, and the running executable and `EBWebView` are never touched.

**Visible result**
- [ ] Boot reaches the notch without the 2,800 ms splash wait.
- [ ] One fewer WebView2 renderer exists at boot.
- [ ] 3.11 settings, notch geometry, tray, taskbar, and every existing interaction look and behave as they did.
- [ ] `diagnostics.log` keeps startup lines for at least 24 hours of ordinary use.

**Unit verification**
- [x] `cargo test --locked` passes.
- [x] `cargo clippy --locked --all-targets` passes.
- [x] `bun run build` passes, then `bun test src scripts connectors` passes.
- [x] `backup_retention_keeps_newest_and_never_deletes_live_exe`: a temp directory with 61 fake executables, a live name, and an `EBWebView` directory keeps only the configured count, deletes only matching backup names, and leaves the live file and directory untouched.
- [x] `main_appbar_logs_on_change_only`: 100 identical poll ticks produce one log line.
- [x] `removed_commands_are_not_registered`: `generate_handler!` has no entry for a removed command, and a grep gate finds no frontend caller.

**Live verification**
- [ ] Start 3.11 five times on a real desktop with `BloomSingleInstance` held by the existing app. Pass: every launch shows the notch, no second instance appears, the foreground window is unchanged, and the backup directory never exceeds the retained count.
- [ ] At one second after launch, count `msedgewebview2.exe` children by parent process ID. Pass: the overlay renderer is absent until an overlay is requested.
- [ ] Open Settings, change one setting, restart. Pass: the value persists and the settings file keeps every pre-existing key.

**Perf verification**
- [ ] Metric: p50 `services_ready`, plus renderer spawn times. Probe: a PowerShell launcher that starts the exe, polls window visibility, and parses timestamped lines from `diagnostics.log`.
- [ ] Trunk baseline measured first: run the probe five times on the 3.10.0 build and record the median. Expected near 1,402 ms with the 400 ms gate present, 318 ms and 506 ms renderer spawns.
- [ ] Fail if p50 `services_ready` exceeds 1,050 ms, or if either renderer spawn is more than 50 ms later than its trunk value, or if the overlay renderer appears at boot.
- [ ] Metric: `main_appbar` share of log lines over 24 hours. Baseline 99.3%. Fail above 5%.
- [ ] Metric: retained backup executables after 20 release cycles. Fail above 5 files or above 500 MB.

**Review gate**
- [ ] Operator reviews the boot sequence and the one visible delay change before merge. P0 changes what the user sees at launch, so it is not merged on tests alone.
- [ ] Attach before and after recordings, the startup table, and the log-share table to the PR.

### 4.3 P1: Native scaffold and Win32 notch shell

**Depends on**
- [ ] Trunk, independent of P0. P1 writes only new paths.
- [ ] Stable Rust 1.99.1 MSVC available in CI and locally.
- [ ] The `gpui-0.2.2` source line citations in section 2.2 re-checked against the resolved crate before coding.

**Files touched**
- [x] New `bloom-native/Cargo.toml`: `gpui = "=0.2.2"`, `windows`, `tray-icon`, `serde`, `time`; no Tauri.
- [x] New `bloom-native/src/main.rs`, `app.rs`, `notify.rs`, `layer_purity.rs`.
- [x] New `bloom-native/src/model/{layout,notch,host,theme}.rs`.
- [x] New `bloom-native/src/platform/{window,single_instance,tray,hooks,legacy_recovery}.rs`.
- [x] New `bloom-native/src/ui/notch/strip.rs`.
- [x] New `bloom-native/assets/**` for marks already licensed in `internal/marks/assets/ATTRIBUTION.md`.
- [x] Root `.gitignore`: ignore `bloom-native/target/`.
- [x] `.github/workflows/ci.yml`: add a native `cargo check`, `cargo clippy`, and `cargo test` job. Do not remove the existing jobs yet.

**One change built**
- [ ] A single-crate native app that shows the resting pill, subclasses its own HWND, refuses activation, routes clicks through non-painted regions, survives a second launch, and paints a tray icon.
- [x] `#[test] fn layer_purity()` enforces the four layer rules.
- [ ] `Spring` drives the pill's hover and reveal motion.
- [x] `--shot DIR` writes a PNG through `PrintWindow` with fallback to a desktop crop if the layered DirectComposition window returns black.

**Visible result**
- [x] A resting notch pill sits inside the primary work area, with the same black housing and rounded top corners as 3.10.0.
- [x] Clicks on painted pixels reach Bloom. Clicks on holes reach the window behind.
- [ ] Hover does not activate the app and does not change the foreground window.
- [ ] Dragging the pill moves it and the position survives a restart.
- [ ] A second launch reveals the existing pill and exits.

**Unit verification**
- [x] `layout_solve_stays_in_work_area` at 100, 125, 150, and 200% scale, including a work area with a 48 px taskbar.
- [x] `hit_map_paints_and_hover_disagree_only_in_seam`: every seam pixel is within 32 px of a painted pixel, and `paints` never returns true outside the painted set.
- [x] `spring_settles_without_overshoot_above_one_px` for a 0 to 400 px target at 16 ms and at a 2,000 ms clamped delta.
- [x] `layer_purity` fails on a planted `use gpui` in `model/` and passes on the clean tree.
- [x] `single_instance_second_launch_exits_zero` with a named mutex fixture.

**Live verification**
- [ ] Run the app on a 150% single monitor and a 100% plus 175% dual monitor setup. Pass: the pill is fully inside the work area, no 1 px clip, and `GetForegroundWindow()` is unchanged after 20 clicks and 20 hovers.
- [x] Click eight holes around the pill. Pass: every click reaches the window behind, verified by a click counter in a second test window.
- [ ] Start the app twice. Pass: one process remains, the second exits 0, and the existing pill reveals without foreground change.
- [ ] Start `explorer.exe` fresh with the app running. Pass: the tray icon returns and the app does not panic.
- [ ] Exit through the tray. Pass: the native taskbar is intact and no legacy AppBar registration remains.

**Perf verification**
- [ ] Metric: idle footprint after 10 minutes. Probe: `Get-Process` on the single process plus `GetGuiResources`. Trunk baseline measured first on 3.11: core 99.1-127.9 MB Private Working Set, 319.6-320.8 MB Commit, 4,650 handles. Prototype: 28.3 MB / 80.7 MB / 385 handles.
- [x] Fail if Private Working Set exceeds 40 MB, Commit exceeds 120 MB, handles exceed 450, threads exceed 20, or any browser child exists.
- [x] Metric: p50 and p95 visible time over five cold launches, measured by the same visibility poll used in P0. Prototype baseline 877 ms median, 744-1,201 ms range. Fail if p50 exceeds 1,100 ms or p95 exceeds 1,300 ms.

**Review gate**
- [ ] Operator visual review of the resting pill against 3.10.0 screenshots before merge.
- [ ] Operator interaction check for click-through, hover, drag, and second-launch reveal.

### 4.4 P2: Settings, TextField and IME, and AccessKit spike (hard Go/No-Go checkpoint)

P2 is the decision PR. It does not port a product surface. It proves or disproves the four interaction risks that P3 through P7 would otherwise discover late.

**Depends on**
- [ ] P1 merged and its live boxes checked.
- [ ] `%APPDATA%\com.sehaz.bloom\settings.json` read from the operator's real machine as a fixture, with secrets and personal text redacted.
- [ ] A list of the 41 keys from `bloom/SETTINGS.md`, checked against the live file.

**Files touched**
- [x] `bloom-native/src/model/settings.rs`: 41 known keys, defaults, coercion, `extras` merge.
- [x] `bloom-native/src/platform/settings_file.rs`: read, atomic write, external-change watch.
- [x] `bloom-native/src/ui/text_field.rs`: `EntityInputHandler`, IME preedit, clipboard through `arboard`.
- [x] `bloom-native/src/ui/settings/{mod.rs,window.rs}`: one `WindowKind::Normal` Settings window with a representative form. P6 owns the tab files after this PR merges.
- [x] `bloom-native/src/app.rs`: Settings window registration and activation.
- [x] `bloom-native/tests/fixtures/settings/**`: redacted real file, unknown-key file, corrupt file.

**One change built**
- [x] A typed Settings model that preserves unknown keys and a Settings window that can be opened, focused, typed into, and closed.
- [x] A `TextField` that handles CJK IME composition and clipboard paste.
- [x] A written AccessKit and UIA decision with evidence from the live tree.
- [x] A written visual decision for the notch material without `backdrop-filter`.

**Visible result**
- [ ] Settings opens as a normal focusable window, edits apply to the notch, and a restart keeps them.
- [ ] Chinese, Japanese, and Korean input works in a text field, including candidate selection and backspace.
- [ ] The notch looks acceptable without browser backdrop blur, using a reviewed semi-opaque fill or an equivalent.

**Unit verification**
- [x] `settings_round_trip_preserves_unknown_keys`: a file with 41 known keys plus 3 unknown keys saves all 44 with unchanged values.
- [x] `settings_corrupt_file_falls_back_to_defaults_without_overwrite`: a truncated JSON file loads defaults, reports the error, and does not write until the user changes a value.
- [x] `settings_atomic_write_leaves_no_partial_file`: a simulated write failure leaves the previous file intact.
- [x] `settings_41_known_keys_have_defaults`: the key enum and the documented list match exactly.
- [x] `text_field_ime_commit_replaces_preedit_once`: synthetic composition events commit the final string once and never duplicate a character.
- [x] `#[gpui::test]` with `TestAppContext`: focus, caret, selection, paste, and undo in the `TextField`.

**Live verification**
- [ ] Type `nihao` in Microsoft Pinyin, select `你好`, then type `世界`, then backspace once. Pass: the field contains `你好世` with no lost or duplicated character and the caret stays at the end.
- [ ] Open Settings on two monitors at 100% and 175%, drag the window across the boundary, and type in a field. Pass: no clipped text, hit points align within 1 px, and IME candidate window follows the caret.
- [ ] Kill and restart `explorer.exe` with Settings open. Pass: no panic, the window remains usable, and the notch re-anchors within 2 s.
- [x] Inspect 10 Settings controls with Inspect.exe or Accessibility Insights. Pass if name, role, and value are exposed; otherwise record the exact missing properties and the fallback decision.
- [ ] Compare the notch over a light document, a dark document, a photo, a white window, and a black window. Pass: text contrast is at least 4.5:1 and the operator accepts the material.

**Perf verification**
- [x] Metric: Settings first paint after open. Probe: timestamp at click and at `TestAppContext` first presented frame, five warm runs. Fail if p50 exceeds 600 ms.
- [x] Metric: keystroke to glyph during a 20-character composition. Probe: frame timestamps around input. Fail if p95 exceeds 50 ms.
- [x] Metric: `Application::new`. Prototype baseline 301-332 ms. Fail above 400 ms.
- [x] Metric: incremental Private Working Set with Settings open. Fail if it adds more than 20 MB over the resting notch.
- [ ] Trunk baseline measured first: 3.11 Settings open to first paint, keystroke latency in the existing input, and Private Working Set with Settings open, on the same machine. Record the values in the P2 PR.

**Review gate**
- [x] **HARD GATE.** No P3 branch is created until the operator records GO or NO-GO in the P2 PR. Operator recorded **GO**; Wave 3 (P3, P4, P5) is unblocked.
- [x] GO requires all of: live focus and hit-test behavior accepted; `TextField` IME accepted; AccessKit or UIA decision accepted; DPI and Explorer-restart matrix accepted; visual material accepted without `backdrop-filter`. Accepted, with the AccessKit decision deferred to P6: `accesskit_windows::SubclassingAdapter` is wired onto the Settings HWND when all five Settings tabs land.
- [ ] NO-GO keeps 3.11 and ends the migration. Record the failing gate and the evidence. Do not start a partial panel port to salvage the effort.

### 4.5 P3: Quota surface (parallel with P4 and P5 after P2)

**Depends on**
- [ ] P2 GO recorded in the P2 PR.
- [ ] P2 merge commit as the branch base.
- [ ] A built `agentquota.exe` and a saved `--quota-service` transcript for fixtures.

**Files touched**
- [x] `bloom-native/src/services/quota.rs`: embedded helper lifecycle, stdout protocol, last-good snapshot cache.
- [x] `bloom-native/src/model/quota.rs`: port of `bloom/src/quota/quotaView.ts` logic, arc geometry, reset formatting.
- [x] `bloom-native/src/ui/notch/panels/quotas.rs`: 11 marks, usage arcs, hover card, flat rows.
- [ ] `bloom-native/assets/marks/**`: licensed marks and placeholders.
- [x] `bloom-native/tests/fixtures/quota/**`: one snapshot per agent plus failed and stale shapes.
- [x] `quota/roster_dump_test.go` and `quota/testdata/roster.json`: generated roster parity fixture.

**One change built**
- [x] The quota surface starts the Go helper before `Application::new`, paints the last-good snapshot on frame one, and marks stale or failed agents without crashing the notch. P7.5: `app::boot` runs before `gpui::Application::new` (`main.rs`), the supervisor posts snapshots to `NotchStrip::set_quota_snapshot`, and the live Go helper painted a real snapshot at `data_complete_ms=261.87` with all 11 agent IDs (`docs/verification/bloom-native/p7/live-helper-check.txt`).
- [ ] `roster_matches_go` replaces the Bun `rosterParity.test.ts` gate.
- [ ] Agent selection cycles through snapshot order, including failed and waiting agents, without opening the panel.

**Visible result**
- [ ] The notch shows quota rows with a usage bar and percent beside the label, reset on the right, and `Just checked` in the footer.
- [ ] The hover card keeps the countdown and shows the exact reset time: a 12-hour clock the same day, date plus clock on a later day.
- [ ] A failed reader shows a reason for that agent, not a global failure count.

**Unit verification**
- [x] `quota_parses_all_11_agent_shapes` over the fixture set.
- [x] `quota_ring_uses_busiest_window` and `quota_percent_clamps_to_0_100`.
- [x] `quota_stale_snapshot_renders_reason_and_last_verified_time`.
- [x] `roster_matches_go` compares IDs and order against `quota/testdata/roster.json`; the Go test regenerates the fixture and CI fails on a stale diff.
- [x] `reset_label_uses_12_hour_clock_same_day_and_date_plus_clock_later`.
- [x] `agent_cycle_includes_failed_and_waiting_agents`.

**Live verification**
- [ ] Launch with a seeded snapshot, then start the helper. Pass: frame one shows the cached snapshot, fresh values replace it when the helper responds, and no row flickers to empty.
- [ ] Kill `agentquota.exe` while the notch is open. Pass: rows show stale with a reason, the notch keeps painting, and a restart of the helper recovers without an app restart.
- [ ] Click the agent mark 22 times. Pass: selection visits all 11 agents twice in snapshot order, never opens the panel, and a failed agent remains selectable.
- [ ] Open the panel and hover a row through an expand animation. Pass: no clipped text at 100% and 200%, reset time matches the pill.

**Perf verification**
- [ ] Metric: frame-one quota paint after notch reveal with a cached snapshot. Probe: present timestamps. Fail if p50 exceeds 150 ms.
- [ ] Metric: helper start to first fresh snapshot. Fail if p95 exceeds 3 s.
- [ ] Metric: hover-card animation frames. Fail on three consecutive frames over 16.7 ms, or on a render burst above 60 Hz.
- [ ] Trunk baseline measured first: the same notch reveal, quota row paint, helper start, and hover interaction on 3.11, recorded in the P3 PR. Frame-one cached paint has no 3.11 equivalent; compare it against the 3.11 reveal-to-quota-row time.

**Review gate**
- [ ] Operator visual review of arcs, hover card, panel, and all 11 marks against 3.11 screenshots before merge.
- [ ] Operator confirms roster parity output and stale-state copy.

### 4.6 P4: Media, queue, lyrics, and WASAPI FFT (parallel with P3 and P5 after P2)

**Depends on**
- [ ] P2 GO recorded.
- [ ] P2 merge commit as the branch base.
- [ ] A Spotify session through the existing Spicetify connector, plus one non-Spotify SMTC source.
- [ ] Saved connector payloads for deterministic tests.

**Files touched**
- [x] `bloom-native/src/services/media.rs`: SMTC sessions and playback state.
- [x] `bloom-native/src/services/connector.rs`: existing connector protocol, no connector changes.
- [x] `bloom-native/src/services/lyrics.rs`: lyric sheet fetch and cache.
- [x] `bloom-native/src/platform/audio.rs`: WASAPI loopback and FFT bins.
- [x] `bloom-native/src/ui/notch/panels/music.rs`: compact player, stack, queue drawer, synced lyrics, FFT bars.
- [x] `bloom-native/tests/fixtures/media/**`.

**One change built**
- [ ] One media panel that shows the current track, transport, queue, synced lyrics, and a coalesced 60 Hz FFT visualization from one playback model.
- [ ] Audio FFT updates go through `Notify::Audio` and never trigger a full-notch render at callback rate.

**Visible result**
- [ ] The compact player, expanded stack, queue drawer, and lyrics match the 3.11 layout and behavior.
- [ ] FFT bars move smoothly and stop when audio stops.
- [ ] No audio glitch, no dropped track, and no stuck play state after the source changes.

**Unit verification**
- [x] `connector_sheet_parses_known_and_unknown_fields`.
- [x] `queue_order_survives_track_change` and `lyrics_line_selection_clamps_at_both_ends`.
- [x] `fft_bins_map_44100_and_48000` and `audio_notify_coalesces_to_one_per_frame` with 240 injected updates.
- [x] `player_state_machine_handles_pause_resume_stop_source_change`.
- [x] `lyrics_cache_is_keyed_by_track_identity`, never by title alone.

**Live verification**
- [ ] Play a Spotify track through the connector. Pass: title, artist, artwork, position, and duration match the source within 250 ms, and the queue drawer reflects the real queue.
- [ ] Seek through a synced lyric line. Pass: playback lands within 250 ms of the requested position and the highlighted line matches within 100 ms.
- [ ] Switch from Spotify to a local SMTC source mid-track. Pass: the panel updates once, no stale artwork, no stuck play button.
- [ ] Play a track with strong bass for 60 s. Pass: bars respond within 50 ms of audio, no audio dropout, and the audio callback p99 stays under 5 ms.

**Perf verification**
- [ ] Metric: notch render rate while FFT is active. Probe: frame counters over 10 one-second windows. Fail if any window exceeds 62 renders.
- [ ] Metric: CPU time over 60 s of the same track. Fail if CPU exceeds 2x the trunk baseline.
- [ ] Metric: Private Working Set added by the media panel. Fail above 15 MB over the resting notch.
- [ ] Metric: audio callback p99. Fail above 5 ms, or on any audible glitch reported in the live run.
- [ ] Trunk baseline measured first: the same track and visualizer on 3.11, recording render rate, CPU time, Private Working Set, and audio callback p99 before the native run.

**Review gate**
- [ ] Operator visual review of compact, stack, queue, lyrics, and FFT against 3.11 before merge.
- [ ] Operator listens for glitches and confirms the visualizer does not stutter during window drag.

### 4.7 P5: Host surface, timer, shelf, OLE drag, status, and overview (parallel with P3 and P4 after P2)

**Depends on**
- [ ] P2 GO recorded.
- [ ] P2 merge commit as the branch base.
- [ ] MyFinder (`Dock.exe`) and native taskbar test machines.
- [ ] A file set for drag tests, including a 10 MB file and a folder.

**Files touched**
- [x] `bloom-native/src/platform/ole.rs`: `RevokeDragDrop`, Bloom `IDropTarget`, dedicated STA `DoDragDrop`.
- [x] `bloom-native/src/platform/{power,sysinfo,brightness}.rs`.
- [x] `bloom-native/src/model/{timer,shelf,host}.rs`.
- [x] `bloom-native/src/ui/notch/panels/{status,overview,pet}.rs`.
- [x] `bloom-native/tests/fixtures/host/**`.

**One change built**
- [ ] Bloom owns its drop target and drag source, detects the host surface, and paints the timer, shelf, status, and overview surfaces.
- [ ] Drag-in and drag-out work without activating the notch or hanging Explorer.
- [ ] Presentation Privacy (WDA), battery, brightness, per-app status, and the pet bridge read from native APIs and keep their existing contracts.

**Visible result**
- [ ] Files dragged onto the notch land in the shelf in drop order. Files dragged out land in Explorer at the pointer.
- [ ] The notch anchors to the MyFinder slot, the native taskbar slot, or standalone, with MyFinder taking priority.
- [ ] Fullscreen playback hides the notch and exiting restores it.
- [ ] Timer, status, and overview panels match 3.11.

**Unit verification**
- [x] `host_priority_is_myfinder_then_taskbar_then_standalone`.
- [x] `host_anchor_never_leaves_work_area` at four scales and both bars.
- [x] `timer_math_survives_suspend_and_clock_change`.
- [x] `shelf_drop_order_is_stable_and_duplicates_are_named`.
- [x] `ole_target_state_machine_rejects_drop_after_revoke`.
- [x] `brightness_maps_0_100_to_each_monitor_range`.

**Live verification**
- [ ] Drag a 10 MB file from Explorer onto the notch. Pass: the shelf shows it once, the notch never becomes foreground, and Explorer remains responsive.
- [ ] Drag the shelf item back to Explorer. Pass: the file is copied or moved per the modifier keys, the drop completes, and no second Explorer window appears.
- [ ] Repeat 20 drag-in and drag-out cycles. Pass: no handle growth above 20, no thread growth after warmup, and no stuck drag cursor.
- [ ] Start `Dock.exe` while the app runs, then stop it. Pass: the notch re-anchors within 2 s each time, with no jump outside the work area.
- [ ] Play a fullscreen video. Pass: the notch hides within 1 s and returns when fullscreen exits.
- [ ] Toggle Presentation Privacy (WDA) and the pet bridge. Pass: the privacy window content hides and restores, the pet bridge keeps its contract, and both settings survive a restart.

**Perf verification**
- [ ] Metric: UI frame time during drag. Probe: frame timestamps. Fail on any frame above 50 ms, or any UI-thread block above 16 ms while the STA drag thread runs.
- [ ] Metric: end-to-end drop to shelf paint for a 10 MB file. Fail above 300 ms.
- [ ] Metric: handle and thread drift after 20 drag cycles. Fail above 20 handles or any new thread after warmup.
- [ ] Trunk baseline measured first: the same drag scenarios on 3.11, recorded in the P5 PR.

**Review gate**
- [ ] Operator interaction review of drag-in, drag-out, host anchoring, fullscreen, and privacy before merge.
- [ ] Operator confirms Explorer behavior on the real desktop, including modifier-key copy and move.

### 4.8 P6: On-demand HUD and remaining Settings tabs

**Depends on**
- [x] P4 merged (music and FFT surfaces exist).
- [x] P5 merged (host and status surfaces exist).
- [x] P2 Settings window and P2 GO.

**Files touched**
- [x] `bloom-native/src/ui/hud/**`: volume, brightness, and per-app mixer HUD.
- [x] `bloom-native/src/ui/notch/rounding.rs`: top-only corner rounding folded into the notch.
- [x] `bloom-native/src/ui/settings/tabs/**`: all five tabs.
- [x] `bloom-native/src/app.rs`: HUD lifecycle and Settings entity wiring.

**One change built**
- [x] The HUD is created on the first volume, brightness, or mixer event, painted above the notch, and destroyed after 60 s idle.
- [x] Top-only corner rounding is part of notch paint, not a separate window trick.
- [x] All five Settings tabs read and write the typed `Entity<Settings>`.

**Visible result**
- [ ] Volume and brightness keys show a HUD that matches 3.11.
- [ ] The HUD disappears after 60 s idle and leaves no window behind.
- [ ] All Settings tabs work, persist, and survive a restart.

**Unit verification**
- [x] `hud_destroy_deadline_is_60s_and_resets_on_input`.
- [x] `hud_z_order_keeps_notch_below_and_never_foregrounds`.
- [x] `top_only_rounding_geometry_matches_all_modes`.
- [x] `settings_tabs_bind_every_control_to_a_known_key`.
- [x] `per_app_mixer_maps_sessions_to_rows_without_duplicates`.

**Live verification**
- [ ] Press volume up and down 20 times. Pass: the HUD appears within 50 ms, updates without flicker, and disappears 60 s after the last input.
- [x] Open and close the HUD 10 times. Pass: no handle or thread growth after warmup, and Private Working Set returns within 2 MB of pre-HUD.
- [x] Visit all five Settings tabs, change one value per tab, restart. Pass: all five values persist and the notch reflects them.
- [ ] Check the notch top corners against 3.11 at 100% and 200%. Pass: only the top corners are rounded, with no bottom artifact.

**Perf verification**
- [x] Metric: HUD show latency from key event to first paint. Fail if p95 exceeds 50 ms.
- [x] Metric: post-destroy footprint. Fail if Private Working Set stays more than 2 MB above the pre-HUD value, or handles stay more than 5 above.
- [x] Metric: Settings tab switch paint. Fail if p95 exceeds 100 ms.
- [ ] Trunk baseline measured first: the same HUD and Settings interactions on 3.11.

**Review gate**
- [ ] Operator visual review of HUD, rounding, and all five Settings tabs before merge.
- [ ] Operator confirms the HUD never takes foreground and never appears above a fullscreen app.

### 4.9 P7: Hardening, 12-hour soak, and parity matrix

**Depends on**
- [x] P3, P4, P5, and P6 merged.
- [x] A release build of the assembled native app.
- [ ] The archived 3.11 build for side-by-side comparison.
- [ ] A machine that can run a 12-hour idle soak without sleep.

**Files touched**
- [x] `bloom-native/tests/**`: matrix and soak assertions.
- [x] `bloom-native/scripts/**`: probe, screenshot, and counter scripts.
- [x] `docs/verification/bloom-native/**`: evidence reports, parity tables, and images.

**One change built**
- [ ] The app is measured as a whole across DPI, notch modes, fullscreen, display changes, Explorer restarts, and a 12-hour idle soak.
- [ ] A side-by-side `--shot` comparison against 3.11 exists for every surface.

**Visible result**
- [ ] No visual regression against 3.11 on any reviewed surface.
- [ ] No crash, leak, or stuck window after the full matrix.

**Unit verification**
- [x] `pixel_diff_reports_every_changed_rect` against a stored baseline.
- [x] `soak_parser_rejects_missing_samples` so an incomplete soak cannot pass.
- [x] `matrix_covers_four_scales_and_three_modes` asserts the run set, not only the results.
- [x] `shot_fallback_uses_desktop_crop_when_printwindow_is_black`.

**Live verification**
- [ ] Run the matrix at 100%, 125%, 150%, and 200% scale, each with `fixed`, `smart`, and `peek` modes. The brief calls this a 3-DPI matrix but lists four scales; the four listed scales are the requirement.
- [ ] In each cell, enter and exit fullscreen, change the primary display, and restart Explorer. Pass: notch placement is inside the work area, hit maps match paints within 1 px, and no window is stranded.
- [ ] Run 12 hours idle with the notch visible and the quota helper running. Pass: Private Working Set drift under 2 MB, handle drift under 20, no panic, no new thread after warmup, and log growth under the configured cap.
- [ ] Compare every captured surface against 3.11 at the same scale and mode. Pass: operator accepts every diff, or the diff is listed with a reason.

**Perf verification**
- [ ] Metric: 12-hour idle Private Working Set. Target 26-40 MB, hard fail above 40 MB. Baseline today 99.1-127.9 MB.
- [ ] Metric: 12-hour idle Private Commit. Target 81-120 MB, hard fail above 120 MB. Baseline today 319.6-320.8 MB.
- [ ] Metric: idle CPU average over the last hour. Fail above 0.2% of one core.
- [x] Metric: data-complete startup, defined as first painted frame with a non-placeholder quota value. Target near 900 ms; fail above 1,000 ms p50 or 1,300 ms p95.
- [x] Metric: visible pixels. Fail above 1,000 ms p50 or 1,300 ms p95.
- [ ] Baseline rule: measure all five metrics on the archived 3.11 build with the same probes before running the native build.

**Review gate**
- [ ] Operator reviews the full parity matrix, the soak evidence, and every listed visual diff before P8 starts.
- [ ] A single unexplained leak, crash, or unaccepted visual diff blocks P8.

### 4.10 P8: Cutover to 4.0 and delete Tauri and WebView2

`agentquota.exe` stays the Go helper in this PR. The Rust replacement lands only in P10 to P14 after 4.0 ships.

**Depends on**
- [ ] P7 merged and every box checked.
- [x] Operator cutover sign-off recorded in the P8 PR.
- [ ] Archived 3.11 installer, checksum, and rollback instructions available.
- [ ] A clean Windows VM for install and upgrade tests.

**Files touched**
- [x] Delete `bloom/src-tauri/**` (Tauri shell, commands, capabilities, updater remnants).
- [x] Delete `bloom/src/**` (TS and CSS application code).
- [x] Delete `bloom/package.json`, `bloom/vite.config.ts`, `bloom/index.html`, `bloom/overlay.html`, `bloom/settings.html`, `bloom/playwright.config.ts`, `bloom/e2e/**`.
- [x] Keep `bloom/connectors/**` and `bloom/website/**`. Point the connector build at `node bloom/connectors/runtime/build.js` after confirming it needs no package manifest.
- [x] `.github/workflows/ci.yml`: Rust plus Go gates only. Remove Bun, TypeScript, Vite, and Playwright jobs.
- [x] Installer and release scripts: native binary, `agentquota.exe`, marks, licenses, and icons.
- [x] `bloom/AGENTS.md`, root `AGENTS.md`, `DESIGN.md`, `SETTINGS.md`: native architecture, commands, and paths.

**One change built**
- [x] 4.0 is the native app. The Tauri and WebView2 application surfaces are deleted, and CI proves the native and Go surfaces only.
- [ ] The 3.11 installer stays archived, and `%LOCALAPPDATA%\com.sehaz.bloom\EBWebView` is left untouched on upgrade.

**Visible result**
- [ ] After upgrade, Bloom opens as one native process with the same notch, panels, tray, host behavior, and settings.
- [ ] No `msedgewebview2.exe` process appears at any point.
- [ ] A rollback to 3.11 works immediately, with the old profile intact.

**Unit verification**
- [x] `cargo test`, `cargo clippy --all-targets`, and `cargo check` pass in `bloom-native` and in the Go module.
- [x] `go vet ./...` and `go test ./...` pass.
- [x] `no_tauri_or_webview_references` grep gate finds no `@tauri-apps`, `tauri::`, `WebView2`, or `src-tauri` reference in shipped code, scripts, or docs, except the rollback section and the probes that assert zero `msedgewebview2.exe` children.
- [x] `installer_manifest_lists_native_binary_and_helper` and `licenses_include_marks_attribution`.
- [x] CI has no Bun, TypeScript, Vite, or Playwright step.

**Live verification**
- [ ] Upgrade a real 3.11 install to 4.0. Pass: all 41 keys plus unknown keys are preserved, the notch appears, the tray works, and `EBWebView` is unchanged by timestamp and size.
- [ ] Roll back to the archived 3.11 installer. Pass: 3.11 launches with the same settings and notch within 5 minutes, with no manual cleanup.
- [ ] Clean install 4.0 on a fresh Windows VM. Pass: no missing runtime, no WebView2 bootstrap, and the app starts at the login desktop.
- [ ] Run 24 hours after upgrade. Pass: no WebView2 process, no crash, and the P7 idle footprint holds.

**Perf verification**
- [x] Metric: process inventory at idle. Fail on any `msedgewebview2.exe` child.
- [x] Metric: Private Working Set and Private Commit at idle. Fail above 40 MB and 120 MB.
- [x] Metric: visible time p50 and p95 over five launches. Fail above 1,000 ms and 1,300 ms.
- [x] Metric: data-complete time p50. Fail above 1,000 ms.
- [ ] Baseline rule: use the P7 probes and the archived 3.11 build, not a fresh ad hoc measurement.

**Review gate**
- [ ] **CUTOVER SIGN-OFF.** Operator reviews the P7 parity report, the upgrade and rollback recordings, and the clean-install evidence before merge.
- [ ] Merge only after the archived 3.11 installer and rollback steps are verified from a second machine.

### 4.11 P9: Post-cutover cleanup

`agentquota.exe` stays the Go helper in this PR. It is replaced only by P10 to P14.

**Depends on**
- [ ] P8 merged and 4.0 has shipped.
- [ ] The operator's rollback window has closed.
- [ ] Explicit operator approval to delete the archived 3.11 installer and any leftover profile.

**Files touched**
- [ ] `bloom/scripts/**`: remove the 3.11 archive path and dead release branches.
- [ ] Remaining docs and `docs/verification/bloom-native/**`: final evidence index and architecture notes.
- [ ] `.github/workflows/ci.yml`: remove temporary compatibility jobs, if any.

**One change built**
- [ ] The repository and release scripts describe only the native app. The rollback archive is removed only after the operator closes the window.

**Visible result**
- [ ] No user-visible change. The installed app is unchanged.

**Unit verification**
- [ ] `cargo test`, `cargo clippy`, `go test`, and `go vet` pass.
- [ ] `docs_link_check` finds no dead path.
- [ ] `no_stale_tauri_architecture_claims` finds no current-tense Tauri claim outside the migration history.

**Live verification**
- [ ] Uninstall and reinstall 4.0.x from the shipping installer. Pass: settings survive, the notch appears, and no removed archive is required.
- [ ] Confirm with the operator before touching `%LOCALAPPDATA%\com.sehaz.bloom\EBWebView`. Do not delete it without explicit approval and a backup plan.

**Perf verification**
- [ ] Metric: idle Private Working Set and Commit after cleanup. Fail above 40 MB and 120 MB.
- [ ] Metric: clean install to first paint. Fail above 1,000 ms p50.
- [ ] Baseline rule: compare against the P8 shipped build, not the prototype.

**Review gate**
- [ ] Operator confirms the rollback window is closed before the 3.11 archive is deleted.
- [ ] Operator confirms any profile deletion separately. Silent deletion of user data is not allowed.

### 4.12 P10: Rust quota crate foundation, core IO, scheduling, and protocol

P10 builds the crate and the comparison harness. It ports no reader. The goal is a compiling, testable replacement for the shared plumbing, exercised through `--print` and `--quota-service` with stub readers, so P11, P12, and P13 can fill readers without reopening the foundation.

**Depends on**
- [x] P8 merged and 4.0 shipped, or an explicit operator decision to start after P3.
- [x] Stable Rust 1.99.1 MSVC and the Go 1.27 toolchain both available for parity runs.
- [x] A Go `agentquota` build of the same commit, plus saved `--print` output and a `--quota-service` transcript.
- [x] The operator records Shape 2 for P10 to P13. Shape 1 versus Shape 2 at P14 stays open as decision 4.
- [x] The source citations in section 3.8.1 re-checked against the checked-out tree before coding.

**Files touched**
- [x] New `crates/bloom-quota/Cargo.toml` and generated `Cargo.lock`: `reqwest` blocking, `serde`, `serde_json` with `preserve_order`, `regex`, `chrono`, `aes-gcm`, `base64`, `sha2`, `glob`, `windows`; dev dependencies `wiremock`, `tokio` with `macros` and `rt`, `tempfile`, and `serde_json`.
- [x] New `crates/bloom-quota/src/{lib,model,roster,schedule,protocol,core_io,num,time_parse,proc_win,safe_storage,backoff}.rs`.
- [x] New `crates/bloom-quota/src/readers/mod.rs` and stubs for all 11 readers, every ID registered in exact `ItemAll` order.
- [x] New `crates/bloom-quota/src/bin/agentquota.rs` with `--print`, `--quota-service`, and stubs for the Claude hook flags.
- [x] New `crates/bloom-quota/tests/fixtures/protocol/**` for every v1 request and event.
- [x] New `scripts/quota-parity.ps1`: `--print` comparison and `--quota-service` fixture replay.
- [x] `.github/workflows/ci.yml`: add a Rust quota `cargo test --manifest-path crates/bloom-quota/Cargo.toml`, `cargo clippy --manifest-path crates/bloom-quota/Cargo.toml`, and `cargo fmt --check --manifest-path crates/bloom-quota/Cargo.toml` job. Keep the Go job until P14.

**One change built**
- [x] `bloom-quota` compiles without `gpui`, D3D11, Tauri, or `bloom-native`, and produces the console `agentquota` binary.
- [x] `roster.rs` carries all 11 IDs in exact `ItemAll` order with display names and `Present()` checks.
- [x] `core_io` provides share-mode open and read, `FileRenameInfoEx` retry rename for up to 2 s, the ordered lossy JSON parser with depth 64, and the `%APPDATA%\agent-quota` support path.
- [x] `num` and `time_parse` reproduce `Custom()`, `DotnetDouble()`, `ParseTime()`, and the `RoundToEven` window label vectors against Go.
- [x] `proc_win` provides `Find`, `Hidden`, `Spawn`, `Home`, and `ProcRunner` with `CREATE_NO_WINDOW` and `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
- [x] `safe_storage` provides DPAPI unprotect with `CRYPTPROTECT_UI_FORBIDDEN` and Chromium v10 AES-256-GCM decrypt.
- [x] `schedule` provides `Book`, `Poller`, `Visibility`, `Stale`, the 30 s and 5 min cadences, and 429 backoff.
- [x] `protocol` provides v1 `hello`, `ready`, `snapshot`, `agents`, `refresh`, `shutdown`, `bye`, and `error`.
- [x] `agentquota --print` prints 11 rows and exits 1 when any reader is unavailable; `--quota-service` completes a scripted handshake.
- [x] Stub readers replay captured Go readings, so `--print` and protocol parity run before any reader is ported.

**Visible result**
- [x] Run `cargo run --bin agentquota -- --print` from `crates/bloom-quota`. It prints 11 rows in the same shape as `go run . --print`.
- [x] A scripted `hello`, `agents`, `refresh`, `shutdown` session returns valid v1 JSONL and omits hidden agents.
- [x] Bloom and a hidden parent can spawn the console binary with no window flash.
- [x] The parity script prints a per-agent diff and fails on one changed field.

**Unit verification**
- [x] `roster_matches_go_item_all` compares IDs and order against a fixture generated from the Go tree.
- [x] `custom_matches_go_vectors`: 15 significant digits, half away from zero, trailing-zero trim, and `-0` across the Go test vectors.
- [x] `parse_time_matches_go_vectors`: 42-character cap, missing zone treated as local, `Z` treated as UTC, offsets, and invalid stamps.
- [x] `parse_json_preserves_key_order_and_depth_64` plus duplicate-key and lossy UTF-8 vectors shared with Go.
- [x] `share_open_allows_rename_while_streaming` and `share_read_file_allows_rename_while_open`.
- [x] `atomic_rename_retry_survives_two_second_deny` with a held handle and no partial target.
- [x] `job_object_kills_tree_on_handle_close`, `create_no_window_is_set`, and a timeout kills the whole tree.
- [x] `dpapi_round_trip` and `chromium_v10_decrypts_fixture` with a generated key and blob.
- [x] `protocol_round_trip_v1` covers every request and event, including an empty snapshot with all agents hidden.
- [x] `parity_script_detects_one_field_drift` feeds a deliberately changed fixture and expects a nonzero exit.

**Live verification**
- [x] Run Rust `--print` with stub readers replaying the saved Go `--print` snapshot. Pass: output and exit code are byte-for-byte identical to the saved Go output.
- [x] Run the scripted `--quota-service` session against both binaries. Pass: every JSON field matches, and a hidden-agent request removes exactly the requested IDs.
- [x] Spawn the Rust binary from a `CREATE_NO_WINDOW` parent. Pass: no console window, no flash, and stdout is still readable by the parent.
- [x] Hold a temporary settings file open from a second process and run the rename helper. Pass: the write completes within 2 s and the target is complete.

**Perf verification**
- [x] Metric: release binary size. Probe: `Get-Item` on `agentquota.exe`. Go baseline 7.86 MB. Target 3-5 MB. Fail above 6 MB.
- [x] Metric: `agentquota --print` wall time with stub readers. Probe: five runs, process start to exit. Fail if p50 exceeds the Go `--print` p50 by more than 20%.
- [x] Metric: `agentquota --quota-service` handshake to first snapshot with stub readers. Probe: timestamped JSONL. Fail if p95 exceeds 250 ms.
- [x] Baseline rule: measure the Go binary on the same machine and the same commit first, and record both tables in the P10 PR.

**Review gate**
- [ ] Operator reviews the dependency list and confirms no `gpui`, D3D11, Tauri, or `bloom-native` dependency.
- [ ] Operator reviews the parity report and the module layout before P11, P12, or P13 branches.

### 4.13 P11: HTTP and DPAPI quota readers (parallel with P12 and P13 after P10)

**Depends on**
- [ ] P10 merged with every foundation box checked.
- [ ] Redacted live fixtures for Devin, Command Code, Grok Bot, Qoder, and Codex, plus the existing Go test vectors.
- [ ] A machine signed in to all five services for the live comparison.
- [ ] P10's `wiremock`, `tokio`, and `tempfile` dev dependencies present, so this PR does not edit `Cargo.toml`.

**Files touched**
- [ ] `crates/bloom-quota/src/readers/devin.rs`: credentials TOML parsed by hand, `devin version`, `GetUserStatus`, `Connect-Protocol-Version: 1`, and the released CLI metadata.
- [ ] `crates/bloom-quota/src/readers/commandcode.rs`: `auth.json`, `billing/credits`, `subscriptions`, and `usage/summary`, with the partial-failure rules.
- [ ] `crates/bloom-quota/src/readers/grokbot.rs`: `sand-secrets.json`, read-only Cursor safe storage, `GetSandUsageStatus`, and its separate weekly percentage and reset.
- [ ] `crates/bloom-quota/src/readers/qoder.rs`: `auth.v1.dat`, Local State DPAPI key, Chromium v10 decrypt, and `me/usage` with `Cosy-ClientType: 10`.
- [ ] `crates/bloom-quota/src/readers/{codex,codex_tail}.rs`: read-only `auth.json`, live `wham/usage`, `rate-limit-reset-credits`, and share-mode rollout tail with UTF-16 BOM handling and the 256 KiB window.
- [ ] `crates/bloom-quota/tests/readers_http.rs` and `crates/bloom-quota/tests/fixtures/http/**`.

**One change built**
- [ ] Five HTTP and DPAPI readers return the same `Reading` fields as Go, including plans, windows, details, reset instants, and banked resets.
- [ ] Every HTTP call uses the Go deadline: 15 s for Devin, Command Code, Grok Bot, Qoder, and Codex live usage.
- [ ] Codex prefers live account usage and falls back to the newest `rollout-*.jsonl` `rate_limits` snapshot when signed out or offline.
- [ ] The rollout tail reads from the end, handles a UTF-16 BOM, tolerates a truncated final line, and never reads more than 256 KiB.
- [ ] Command Code keeps the credits reading when the usage summary fails, and only promotes `Month` to a real window when `totalCost` is present.
- [ ] Devin rejects an unknown version before HTTP, treats HTTP 400 as a request failure, and never treats it as a sign-out.
- [ ] Qoder shows plan credits or 100 on quota exceeded, and never logs the decrypted token.

**Visible result**
- [ ] `agentquota --print` shows real values for the five readers when signed in.
- [ ] A signed-out reader shows one failure reason and does not disturb the other rows.
- [ ] The parity script reports no diff for these five readers after volatile normalization.

**Unit verification**
- [ ] One parser test per reader over the existing Go vectors.
- [ ] One `wiremock` suite per HTTP reader: 200, 400, 401, 429 with and without `Retry-After`, malformed JSON, and a timeout.
- [ ] `devin_version_ignores_build_hash` and `devin_unknown_version_fails_before_http`.
- [ ] `commandcode_summary_failure_keeps_credits` and `commandcode_month_window_uses_total_cost`.
- [ ] `grokbot_reads_safe_storage_without_refresh` and `qoder_v10_requires_the_dpapi_key`.
- [ ] `codex_live_usage_wins_over_rollout` and `codex_rollout_tail_handles_utf16_bom`.
- [ ] `codex_tail_stops_at_256_kib` and `codex_tail_ignores_truncated_final_line`.
- [ ] `banked_reset_count_is_optional_and_never_fabricated`.

**Live verification**
- [ ] Run Go and Rust `--print` back to back for the five readers. Pass: same state, percentage, reset instant, plan, detail, and banked-reset count.
- [ ] Sign out of one service, then run both binaries. Pass: both report the same failure reason and the other four rows are unchanged.
- [ ] Point Devin at a local mock that returns 400. Pass: the row is Failed with a request reason, not a sign-in prompt.
- [ ] Point Codex at a rollout file with a UTF-16 BOM and a truncated last line. Pass: the fallback parses the last complete record and shows the same limits as Go.
- [ ] Run all five readers on a machine with the operator's normal proxy and TLS inspection. Pass: the same success as Go. If a trust root or proxy differs, record it and switch the TLS backend before merge.

**Perf verification**
- [ ] Metric: per-reader p95 wall time over five runs. Fail above the Go p95 by more than 20%.
- [ ] Metric: five-reader refresh wall time. Fail above the Go p95 by more than 20%.
- [ ] Metric: Codex rollout tail read on a 300 MB file. Fail above 500 ms or above 256 KiB read from the tail.
- [ ] Baseline rule: same machine, same account state, Go binary from the same commit measured first.

**Review gate**
- [ ] Operator reviews the credential handling and confirms no token, cookie, or DPAPI blob can reach a log or a test fixture.
- [ ] Operator reviews the `wiremock` fixtures and the 429 behavior before merge.

### 4.14 P12: CLI quota readers (parallel with P11 and P13 after P10)

**Depends on**
- [ ] P10 merged with every foundation box checked.
- [ ] Fake CLI fixtures for Kiro, Open Design `vela`, Copilot `gh`, Antigravity `agy`, and OpenCode.
- [ ] Real installed CLIs and signed-in accounts for the live comparison.
- [ ] P10's `ProcRunner` timeout, output cap, and Job Object tests passing.

**Files touched**
- [ ] `crates/bloom-quota/src/readers/kiro.rs`: `kiro-cli chat --no-interactive /usage`, 25 s deadline, plan, bar, reset, and credit parsing.
- [ ] `crates/bloom-quota/src/readers/opendesign.rs`: Vela discovery, `billing preflight --workspace-id ... --format json`, 20 s deadline, and 5h plus weekly windows with both reset instants.
- [ ] `crates/bloom-quota/src/readers/copilot.rs`: `gh api copilot_internal/user`, 15 s deadline, non-unlimited max, and the all-unlimited case.
- [ ] `crates/bloom-quota/src/readers/antigravity.rs`: `agy --version` with 5 s, version 1.1.11 gate, print mode with 20 s and `--print-timeout`, 512 KiB overflow kill, and model-turn rejection.
- [ ] `crates/bloom-quota/src/readers/opencode.rs`: `opencode api GET /api/experimental/usage/limits`, 20 s deadline, rolling/weekly/monthly windows, and the `{...}` slice.
- [ ] `crates/bloom-quota/tests/readers_cli.rs` and `crates/bloom-quota/tests/fixtures/cli/**`.

**One change built**
- [ ] Five CLI readers return the same `Reading` fields as Go through `ProcRunner`, with no console window.
- [ ] Every CLI runs in its own Job Object and the whole tree dies on timeout or on handle close.
- [ ] Antigravity never retries a model turn or a sign-in failure, and a 503 can recover on the next read.
- [ ] OpenCode ignores progress noise around the JSON object and shows the busiest of the three windows.
- [ ] Copilot treats an all-unlimited account as 0 percent with `Unlimited`, not as a failure.

**Visible result**
- [ ] `agentquota --print` shows real values for the five readers when their CLIs are installed and signed in.
- [ ] A missing CLI shows a precise reason and does not block the other rows.
- [ ] No spawned CLI shows a console window or leaves an orphan process after a timeout.

**Unit verification**
- [ ] Fake-CLI fixture tests for each reader, including exact output, stderr-only output, exit 0 with empty output, and non-zero exit.
- [ ] `kiro_parse_handles_plan_bar_reset_and_credit_blocks`.
- [ ] `opendesign_computes_both_windows_from_used_and_limit`.
- [ ] `copilot_all_unlimited_is_zero_and_unlimited`.
- [ ] `antigravity_rejects_old_version`, `antigravity_kills_at_512_kib`, and `antigravity_rejects_model_turn`.
- [ ] `opencode_slices_braces_around_json_noise` and `opencode_picks_busiest_window`.
- [ ] `proc_runner_timeout_kills_the_whole_tree` and `proc_runner_output_cap_kills_the_child`.
- [ ] `bat_argument_quoting_matches_std` for spaces, quotes, percent signs, and trailing backslashes, with newlines and NUL bytes refused.

**Live verification**
- [ ] Run Go and Rust `--print` back to back with all five CLIs installed. Pass: same state, percentage, reset, plan, and detail for each row.
- [ ] Temporarily rename one CLI so it is not found. Pass: both binaries report the same missing-CLI reason.
- [ ] Run a fake sleeping CLI through both binaries. Pass: both time out at the same deadline and leave no child process.
- [ ] Run Antigravity against an `agy` version below 1.1.11. Pass: both refuse before print mode and show the upgrade reason.

**Perf verification**
- [ ] Metric: per-reader p95 wall time over five runs. Fail above the Go p95 by more than 20%.
- [ ] Metric: child process and handle count after a refresh. Fail on any surviving child or more than two extra handles.
- [ ] Metric: Kiro 25 s timeout kill latency. Fail if the tree survives more than 250 ms after the deadline.
- [ ] Baseline rule: same machine, same installed CLIs, Go binary from the same commit measured first.

**Review gate**
- [ ] Operator reviews the fake-CLI matrix and the timeout evidence.
- [ ] Operator confirms the failure text for a missing CLI, a signed-out CLI, and an old Antigravity CLI.

### 4.15 P13: Claude reader, caches, and Claude Code hooks (parallel with P11 and P12 after P10)

**Depends on**
- [ ] P10 merged with every foundation box checked.
- [ ] A redacted Claude credentials fixture, a status-line input fixture, and an existing `settings.json` with a user renderer.
- [ ] Claude Code installed on the operator's machine, with one session available for a live turn.
- [ ] P10's `agentquota` flag dispatch stubs present, with `wiremock` and `tokio` dev dependencies available for the Claude HTTP tests.

**Files touched**
- [ ] `crates/bloom-quota/src/readers/claude.rs`: live usage with `cedar_ember=1`, Fable row, 429 backoff, and the usage response reader.
- [ ] `crates/bloom-quota/src/claude_reset_cache.rs`: exact token hash, version 1, 16 KiB cap, and cross-account isolation.
- [ ] `crates/bloom-quota/src/claude_snapshot.rs`: status-line `rate_limits` store scoped by Claude config and session, saving only percentages, resets, observation time, and hashes; `.claude.json` plus backup cached fallback.
- [ ] `crates/bloom-quota/src/claude_watch.rs`: the `WatchClaudeConfig` equivalent, active `.claude.json` watch, visibility check, and stop signal. The watcher never reads backups.
- [ ] `crates/bloom-quota/src/hooks_statusline.rs`: `--claude-statusline` relay and `--install-claude-feed`.
- [ ] `crates/bloom-quota/src/hooks_activity.rs`: `--claude-activity-bridge`, `--install-claude-activity`, and `--uninstall-claude-activity`.
- [ ] `crates/bloom-quota/src/bin/agentquota.rs`: wire the five Claude flags into the dispatch.
- [ ] `crates/bloom-quota/tests/{hooks_statusline,hooks_activity}.rs` and `crates/bloom-quota/tests/fixtures/claude/**`.

**One change built**
- [ ] The Claude reader prefers live authenticated usage, falls back to the status-line snapshot, then to `.claude.json`, and never refreshes credentials.
- [ ] A status-line snapshot refreshes only Claude through `Poller::refresh_one`, never all readers.
- [ ] Reset history is scoped to the exact `sha256(scope + NUL + token)` identity and refuses a record from another account.
- [ ] A cached reading still explains why reset grants are unavailable.
- [ ] `olderThanGood` prevents an older snapshot from replacing a newer good reading.
- [ ] `--claude-statusline` forwards the original input to the existing renderer, returns its output, honors the 10 s renderer bound, and caps the snapshot wait at 150 ms.
- [ ] `--install-claude-feed` backs up only the `statusLine` object and preserves the previous renderer.
- [ ] `--claude-activity-bridge` writes `\\.\pipe\bloom-agent-activity` with a 1 s deadline and always exits 0.
- [ ] Install and uninstall preserve unrelated hooks, and an old `agentquota.exe` hook path is kept working or migrated atomically.

**Visible result**
- [ ] With Claude Code open, the status line still shows the user's previous renderer output and the quota snapshot refreshes from the same turn.
- [ ] The activity bridge updates Bloom's Claude activity without delaying or failing the hook.
- [ ] Upgrading the hook binary in a staged settings copy keeps installed hooks working with no settings edit.
- [ ] Uninstall restores the prior status line and removes only Bloom's activity hooks.

**Unit verification**
- [ ] `claude_reset_identity_is_sha256_scope_nul_token` with independent Go vectors.
- [ ] `claude_reset_cache_rejects_v2`, `claude_reset_cache_caps_at_16_kib`, and `claude_reset_cache_never_crosses_accounts`.
- [ ] `claude_cached_usage_explains_unavailable_resets`.
- [ ] `claude_snapshot_is_scoped_by_config_and_session` and `claude_snapshot_saves_no_credentials`.
- [ ] `identical_statusline_callbacks_keep_the_original_observation_time`.
- [ ] `older_than_good_never_moves_display_backward`.
- [ ] `statusline_backup_saves_only_status_line` with a settings file containing unrelated keys.
- [ ] `statusline_relay_preserves_input_and_output`, `statusline_renderer_times_out_at_10_s`, and `statusline_snapshot_wait_caps_at_150_ms`.
- [ ] `activity_bridge_always_exits_zero` for missing pipe, busy pipe, malformed input, and oversized input.
- [ ] `install_activity_preserves_existing_hooks` and `uninstall_activity_removes_only_bloom_entries`.
- [ ] `old_agentquota_hook_path_is_migrated_or_kept_valid`.

**Live verification**
- [ ] Install the feed and the activity hooks on real Claude Code. Pass: the status line renders, the snapshot updates, and a hook turn is not delayed.
- [ ] Stage a copy of the installed hook settings that points at a temporary Rust binary. Pass: both hooks keep working after the binary replacement, and the live Bloom helper at `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` is untouched.
- [ ] Uninstall both. Pass: the previous renderer is restored, unrelated hooks remain, and `settings.json` keeps every unrelated key.
- [ ] Stop Bloom, then trigger an activity hook. Pass: the bridge exits 0 within 1 s and Claude Code continues.
- [ ] Compare Go and Rust Claude rows while signed in, while signed out, and while rate limited. Pass: same state, percentage, reset instant, Fable row, and reason.

**Perf verification**
- [ ] Metric: hook process spawn to exit for `--claude-activity-bridge` with empty input. Probe: 50 runs. Target p95 under 20 ms. Fail above 20 ms.
- [ ] Metric: statusline snapshot wait after the renderer exits. Fail above 150 ms.
- [ ] Metric: `--claude-statusline` total relay time with a trivial renderer. Report p50 and p95. Fail above 500 ms.
- [ ] Metric: activity bridge pipe write with Bloom absent. Fail above 1 s or any nonzero exit.
- [ ] Metric: Claude reader p95. Fail above the Go p95 by more than 20%.
- [ ] Baseline rule: Go hook spawn and relay times measured first on the same machine.

**Review gate**
- [ ] Operator reviews the security evidence: no credential logged, no token cached, no cross-account reset record.
- [ ] Operator reviews the settings diff for feed install, activity install, and uninstall before merge.

### 4.16 P14: Quota cutover, Go deletion, and Rust-only repo (hard review gate)

P14 is the one-way door. Until this PR merges, Go remains the shipping quota implementation and the rollback path. The PR is mergeable only when every parity box, the shape decision, and the hook-path migration have operator sign-off.

**Depends on**
- [ ] P9, P11, P12, and P13 merged with every box checked.
- [ ] Full live and fixture parity between Go and Rust for all 11 readers.
- [ ] Operator records decision 4: Shape 1 in-process default, or Shape 2 subprocess isolation.
- [ ] Operator records decision 5: delete unwired `internal/pet/`, or schedule a separate Rust pet port.
- [ ] Operator records decision 6: keep the Rust binary at the existing helper path, or rewrite hook paths.
- [ ] An archived installer of the last Go-helper release and a tested rollback path.

**Files touched**
- [ ] `bloom-native/Cargo.toml`: add the path dependency on `bloom-quota`; keep `panic = "unwind"` in the release profile for Shape 1.
- [ ] `bloom-native/src/services/quota.rs`: Shape 1 in-process poller, or the Shape 2 supervisor pointed at Rust `agentquota.exe`; consume `bloom-quota::protocol` instead of keeping a second copy of the wire types.
- [ ] `bloom-native/src/{app.rs,main.rs}`: start the poller or helper before `Application::new`, and publish snapshots through the existing quota view model.
- [ ] Delete every Go source file: root `*.go`, `cmd/`, `quota/`, `internal/` including `internal/pet/` and `internal/marks/`, `widget/`, and `docs/scratch/taskbar-focus/*.go`. Verify `bloom-native/assets/marks/ATTRIBUTION.md` and every mark file exist before `internal/marks/` is removed.
- [ ] Delete `native/taskbar/**` (C++ deskband) and the remaining `docs/scratch/taskbar-focus/**` probes once P5 confirms the native host surface no longer uses the deskband. Their only prior client was the Go taskbar host.
- [ ] Delete `go.mod`, `go.sum`, and the `.gitattributes` `*.go text eol=lf` rule.
- [ ] Remove every Go build step from `bloom/src-tauri/build.rs` if it still exists, and from installer, release, and CI scripts.
- [ ] `.github/workflows/ci.yml`: remove `setup-go`, `go test`, `go vet`, and the Go formatting gate; run the Rust gates only.
- [ ] `AGENTS.md` and `bloom/AGENTS.md`: Rust quota architecture, crate paths, commands, and cadence text with Codex and Open Design added.
- [ ] Replace any remaining roster single-source-of-truth test that parses `quota/quota.go` or `quota/testdata/roster.json` with a Rust-only test against `bloom-quota::roster::ITEM_ALL`.

**One change built**
- [ ] Bloom reads quota through `bloom-quota`, in process for Shape 1 or through the Rust service for Shape 2.
- [ ] The console `agentquota.exe` remains on disk at `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` for `--claude-statusline`, `--claude-activity-bridge`, `--install-claude-feed`, `--install-claude-activity`, `--uninstall-claude-activity`, and `--print`.
- [ ] The Go helper daemon is stopped and the old extracted copy is replaced, not left running beside the Rust process.
- [ ] The repository contains no Go source, no Go module, no Go toolchain requirement, and no CI job that installs Go.
- [ ] Every installed Claude hook still points at a working binary and the roster has one Rust source of truth.

**Visible result**
- [ ] After upgrade, the notch shows the same 11 rows with the same values as the prior release.
- [ ] No Go helper process remains, and Shape 1 shows one idle Bloom process.
- [ ] Claude Code status lines and activity hooks keep working without a manual settings edit.
- [ ] A clean machine without Go installed can build, install, and run Bloom.

**Unit verification**
- [ ] `cargo test --locked` and `cargo clippy --all-targets` pass when run in each crate root, `bloom-native` and `crates/bloom-quota`.
- [ ] `cargo fmt --check` passes when run in each crate root.
- [ ] `no_go_files_remain` walks the tree and fails on any `*.go`, `go.mod`, or `go.sum`.
- [ ] `no_go_toolchain_reference` greps CI, scripts, `AGENTS.md`, and release docs for `setup-go`, `go test`, `go vet`, and `go build`.
- [ ] `roster_has_one_rust_source_of_truth` compares the UI roster to `bloom-quota::roster::ITEM_ALL` and reads no Go file.
- [ ] `quota_service_protocol_fixtures_match` replays every v1 fixture against the selected shape.
- [ ] `shape_1_has_no_daemon` or `shape_2_spawns_rust_helper`, depending on decision 4.

**Live verification**
- [ ] Upgrade a real install that has Go-helper hooks installed. Pass: both hooks work, the notch shows quota, and no Go process remains.
- [ ] Shape 1: kill the Bloom process and restart. Pass: quota returns without a separate helper. Shape 2: kill the Rust helper. Pass: rows go stale with a reason, Bloom survives, and the helper restarts.
- [ ] Run `agentquota --print` from a terminal after the upgrade. Pass: 11 rows, same values as the prior Go build within one poll.
- [ ] Install on a clean Windows VM with no Go toolchain. Pass: both Rust crates build, the installer runs, the notch appears, and all 11 readers behave as on the operator's machine.
- [ ] Roll back to the last Go-helper installer. Pass: the old app and helper launch and the settings file is unchanged.

**Perf verification**
- [ ] Metric: idle process inventory. Shape 1 fails on any quota helper process. Shape 2 fails on more than one helper process or any Go process.
- [ ] Metric: idle Private Working Set and Private Commit against the P8/P9 shipped build. Fail above an 8 MB Working Set or 20 MB Commit increase.
- [ ] Metric: `agentquota --print` p95. Fail above the Go p95 by more than 20%.
- [ ] Metric: Claude hook spawn p95. Fail above 20 ms.
- [ ] Metric: data-complete startup after cutover. Fail above the P8 budget of 1,000 ms p50.
- [ ] Metric: release binary size. Fail above 6 MB.
- [ ] Baseline rule: measure the last Go-helper release on the same machine before the cutover run.

**Review gate**
- [ ] **HARD GATE.** Operator reviews the full live and fixture parity report, the shape decision, the hook-path evidence, the clean-VM run, and the rollback drill before merge.
- [ ] Merge only after the previous Go-helper installer and rollback steps are verified from a second machine.
- [ ] After merge, the Go toolchain is no longer a supported build dependency. Reintroducing Go requires a new plan and operator approval.

---

## 5. What Remains Unproven and Open Operator Decisions

### 5.1 Unproven

| Item | Why it is unproven | Where it is settled |
| --- | --- | --- |
| Cold launch-to-first-pixel wall clock of Bloom 3.10.0 | Not measured in Phase 1 because the live `BloomSingleInstance` was preserved and not disrupted | P0 probe, before any P1 work |
| Live `WS_EX_NOACTIVATE`, `RevokeDragDrop`, Bloom `IDropTarget`, and `DoDragDrop` inside `gpui 0.2.2` | The prototype proved the focus and drop-target pieces separately; the full OLE path has not run inside a GPUI window | P1 for focus and hit-test, P5 for OLE |
| Live CJK IME inside a custom `EntityInputHandler` `TextField` | The prototype did not include a production text field | P2 |
| Settings UIA and AccessKit scope | The prototype had no accessibility tree requirement | P2 |
| Visual fidelity without `backdrop-filter` | GPUI has no browser backdrop blur; the replacement material has not been reviewed | P2 |
| Data-complete startup near 900 ms | Arithmetic estimate from the prototype's visible time, not a measurement of the native app with the helper | P1 and P7 |
| Sustained 12-hour behavior | The prototype ran for minutes, not hours | P7 |
| Backup executable accumulation rate | Phase 1 saw 61 files and 3,251 MB; a 2026-11-30 spot check saw 7 files and 248.1 MB | P0 cap and its 20-cycle test |
| P0 startup gain | Predicted from removing a 400 ms gate, not measured on the 3.11 build | P0 perf box |
| `serde_json` duplicate-key and key-order behavior vs `core.ParseJSON` | Go's parser preserves source order and its own duplicate handling; `serde_json` with `preserve_order` uses an index map whose duplicate-key position can differ | P10 `parse_json_*` vectors and the parity fixtures |
| `String::from_utf8_lossy` vectors vs Go `Lossy` | Go implements Rust replacement semantics for each maximal invalid subsequence; overlong, surrogate, and truncated sequences need shared vectors | P10 lossy UTF-8 fixture suite |
| Real Rust `agentquota.exe` hook spawn under 20 ms | No Rust hook binary exists yet, and loader, antivirus, and disk state on the operator's machine are unmeasured | P13 hook spawn benchmark |
| Real installed Claude hook paths on user machines | Existing settings may point at old install paths, renamed copies, or a previous portable build; no inventory exists | P13 hook-path migration fixture and live install test |
| Rust `bloom-quota` in-process vs subprocess RAM delta | Shape 1 and Shape 2 numbers are estimates from the Go baseline and the GPUI prototype, not measured Rust builds | P10 baseline and P14 perf boxes |
| Rust `.cmd` and `.bat` quoting through `Command` matches Go for every fixture | The Go code mirrors Rust `std`, but no Rust build has run the full fake-CLI matrix | P12 fake-CLI suite |
| `reqwest` with rustls trust store and proxy behavior vs Go `net/http` | Go uses the Windows system roots and environment proxy; rustls uses bundled roots and reqwest proxy handling, so a corporate TLS inspection proxy can fail only in Rust | P11 live sign-in and proxy run; switch to `native-tls` if a root or proxy differs |
| `chrono` RFC 3339 serialization vs Go `time.Time` JSON, including zero-time omission | Go emits RFC3339Nano and `omitzero`; chrono defaults can differ in fractional digits and zero handling | P10 protocol golden fixtures |

Three evidence corrections are carried forward deliberately:

- The 400 ms gate is at `bloom/src/App.tsx:1521`, not `App.tsx:1504`. Line 1504 is the 1,000 ms `sync_appbar` settle timer in the checked-out 3.10.0 tree.
- The settings path is `%APPDATA%\com.sehaz.bloom\settings.json`. `bloom/AGENTS.md` documents `%APPDATA%/bloom/settings.json`, which does not exist on this machine. P2 and P8 must update the doc rather than port the wrong path.
- `quota/schedule.go:122-125` is authoritative for cadence. The project `AGENTS.md:47` omits Codex and Open Design from the 5 min group. P14 fixes the sentence rather than porting the omission.

### 5.2 Operator decisions needed before starting

| Decision | Question | Default if no answer |
| --- | --- | --- |
| 1. Primary goal | Is the true priority RAM and process reduction, not sub-150 ms startup? | Assume RAM and process reduction. Do not start the migration for startup speed alone. |
| 2. v1 scope | Accept the cuts: Camera Check cut or deferred behind a Media Foundation feature flag, Prompter notes deferred to a Notepad shell-out, shelf batch drag-out deferred? | Accept the cuts. They are reversible and keep P5 bounded. |
| 3. First PR | Start with P0 alone, or P0 plus P1 in parallel? | Start P0 alone as 3.11, then P1 after 3.11 ships. This keeps the shipping win independent of the spike. |
| 4. P14 quota shape | Prefer Shape 1 (in-process `bloom-quota::Poller`, one idle process, tiny `agentquota.exe` on disk only for CLI and hooks) or Shape 2 (keep Rust `agentquota.exe --quota-service` for OS-level crash isolation)? | Shape 1. It saves the extra process and keeps the hook binary small. Revisit if a reader abort is observed in live use. |
| 5. Unused Go pet package | Delete unwired `internal/pet/` (1,460 lines, zero Go importers) in P14 and keep Bloom's `pet_bridge` ready for a future Rust pet crate, or schedule a separate Rust pet port? | Delete it. A separate pet port is a product feature, not quota migration work. |
| 6. Hook binary path | Keep Rust `agentquota.exe` at `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` so existing Claude hooks keep working unchanged, or rewrite `~/.claude/settings.json` hook paths on upgrade? | Keep the path. The installer replaces the binary in place, and no settings rewrite is needed. |

A NO-GO at P2 is a valid outcome. It costs the P1 and P2 spike and keeps 3.11, which is why P0 ships first and independently.

---

## Appendix A: Evidence Index

| Evidence | Location |
| --- | --- |
| Current baseline process table, disk footprint, startup timestamps | Phase 1 baseline capture, summarized in section 2.1 |
| GPUI prototype build, runtime, and gate results | Phase 1 prototype capture, summarized in section 2.2 |
| `gpui 0.2.2` window style and activation source | `gpui-0.2.2/src/platform/windows/window.rs:394-395`, `:690`, `:3648`; `gpui-0.2.2/src/window.rs:4845` |
| `gpui 0.2.2` platform focus handling | `gpui-0.2.2/src/platform/windows/platform.rs:314-315`, `:1099`, `:1169-1173` |
| `gpui 0.2.2` event handling | `gpui-0.2.2/src/platform/windows/events.rs:41-112` |
| Settings path | `bloom/src-tauri/src/utils.rs:933-937`, `bloom/src-tauri/src/commands.rs:3231-3235`, live file at `%APPDATA%\com.sehaz.bloom\settings.json` |
| Self-inflicted startup delays | `bloom/src/App.tsx:1521`, `bloom/src/Overlay.tsx:665` |
| Log rotation and spam | `bloom/src-tauri/src/diagnostics.rs`, 99.3% `main_appbar` share in Phase 1 |
| Dead tray surface | `bloom/src-tauri/src/tray.rs`, 800 lines |
| Playwright inventory | 99 `test(` calls across `bloom/e2e/*.spec.ts` |
| Roster parity contract | `quota/quota.go` `ItemAll`, `bloom/src/quota/marks/rosterParity.test.ts` |
| Go quota surface counts | `quota/` 25 source files, 7,768 lines; 40 test files, 8,436 lines; 233 tests; `internal/core/` 1,449 lines, 12 tests; `internal/proc/` 421 lines, 4 tests |
| Go regex patterns for port | `quota/quota.go:356-364`, five `regexp2` patterns, all RE2-compatible |
| Go Windows process behavior | `internal/proc/proc_windows.go:23-26` batch quoting, `:114` child handle for the Job Object |
| Go rename and JSON behavior | `internal/core/readfile_windows.go:49-118` `FileRenameInfoEx` retry; `internal/core/json.go:135-140` depth 64, lossy decode, ordered parse |
| Go number and time formatting | `quota/num.go:17-90` `Custom()`; `quota/quota.go:254` `ParseTime`; `quota/quota.go:597-606` `codexWindowLabel` |
| Go roster and cadence | `quota/quota.go:146` `ItemAll`; `quota/schedule.go:122-125` 30 s and 5 min sets |
| Claude reset cache contract | `quota/claude_reset_cache.go:19-20` version 1 and 16 KiB cap; `quota/read.go:440-452` scope plus NUL plus token hash |
| Claude hook contracts | `claude_statusline.go:28` 150 ms snapshot wait; `claude_activity.go:24` pipe name; `claude_activity.go:28` 1 s pipe deadline; `claude_activity.go:495-510` always exit 0 |
| Go helper build and embed | `bloom/src-tauri/build.rs:16-46`; `cmd/quota-service/main.go`; `main.go` flag dispatch at `:329-337` |

## Appendix B: Definition of Done for the Whole Migration

- P0 has shipped as 3.11 and its startup and log numbers are recorded.
- The P2 gate has a written GO with all five gate items accepted.
- P3 through P6 are merged with unit, live, and perf boxes checked.
- P7's 12-hour soak shows Private Working Set drift under 2 MB and handle drift under 20, with idle totals at or under 40 MB Private Working Set and 120 MB Commit.
- P8's upgrade and rollback drill both pass on a real machine.
- 3.11 remains installable and its `EBWebView` profile remains untouched until the operator closes the rollback window.
- P10's crate builds without `gpui` or D3D11, and the parity harness passes on fixtures.
- P11 and P12 pass the HTTP, DPAPI, and CLI parity suites, including timeouts, output caps, and the Codex rollout tail.
- P13 passes the Claude security invariants, the live hook install, and the 20 ms hook spawn budget.
- P14 deletes every Go file and toolchain step, wires Bloom to Rust `bloom-quota`, and passes the clean-VM install with no Go installed.
- The application and quota toolchain are single-language Rust, and the roster has one source of truth in `bloom-quota::roster::ITEM_ALL`. The retained JavaScript connector runtime and website are the only non-Rust code paths.
- No production code was changed by this planning document.
