//! Tidemark entity, window wiring, and the action loop.
//!
//! This is the only place that constructs windows and entities. Views receive
//! snapshots; services and platform are reached through their typed entry
//! points, never from `ui/`.
//!
//! The pill is one tight, fixed-envelope, always-transparent popup window
//! covering the union of the taskbar pill and its popover. The taskbar
//! observer names the free slot, the pill paints inside it, and a published
//! window region keeps every transparent pixel click-through to the desktop
//! and to the taskbar itself.

use std::ffi::OsStr;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use gpui::{App, AppContext, Bounds, Entity, WindowHandle, WindowId};

use crate::model::geometry::{HitMap, Rect, MAX_HOVER_SEAM_PX};
use crate::model::quota::{QuotaInstant, QuotaSnapshot};
use crate::model::settings::Settings;
use crate::platform::accessibility::{SettingsA11yHost, SettingsA11ySnapshot};
use crate::platform::settings_file::{self, SettingsWatcher};
use crate::platform::single_instance;
use crate::platform::taskbar::TaskbarWatcher;
use crate::platform::window::{self, AdoptOptions, AdoptedWindow};
use crate::platform::{autostart, clock, hooks, shot, tray};
use crate::services::quota::{self, QuotaWorker};
use crate::ui::settings::tabs::SettingsTab;
use crate::ui::settings::window::{
    arm_first_paint, arm_tab_paint, take_first_paint_ms, take_tab_paint_ms,
    window_options as settings_window_options, SettingsWindow, SettingsWindowHooks,
};
use crate::ui::taskbar::{
    painted_regions, rect_contains, window_envelope, window_options as pill_window_options,
    PillHooks, PillState, TaskbarPill, POPOVER_MAX_H, POPOVER_W,
};
use crate::ui::text_field::TextField;

static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);
static SHOT_FAILED: AtomicBool = AtomicBool::new(false);
/// Window id of the open Settings window, so a second request focuses the
/// existing one instead of stacking another.
static SETTINGS_WINDOW: Mutex<Option<u64>> = Mutex::new(None);

/// The latest persisted settings. Every open window reads this, and every
/// typed edit writes it back, so a close and reopen never resurrects the
/// values the process booted with.
type SharedSettings = Arc<Mutex<Settings>>;

/// The popover is open. Read by the action loop to decide whether a
/// one-second clock tick has to exist at all: a closed popover means no timer.
static POPOVER_OPEN: AtomicBool = AtomicBool::new(false);
static QUOTA_CLOSE_REQUEST: AtomicBool = AtomicBool::new(false);
static QUOTA_SETTINGS_REQUEST: AtomicBool = AtomicBool::new(false);
/// Set when a settings edit changes the visible pill width enough to require
/// moving or resizing the fixed window envelope outside `cx.update`.
static REANCHOR_REQUESTED: AtomicBool = AtomicBool::new(false);

/// The mounted pill. Set once, so the settings and quota handlers never have to
/// carry an `Entity` through a closure.
static PILL: OnceLock<Entity<TaskbarPill>> = OnceLock::new();
/// The live settings every window and every hook reads.
static SHARED_SETTINGS: OnceLock<SharedSettings> = OnceLock::new();
/// The poller's command pipe, so a manual refresh needs no runtime borrow.
static QUOTA_COMMANDS: OnceLock<flume::Sender<quota::QuotaCommand>> = OnceLock::new();

thread_local! {
    /// AccessKit adapter for the Settings HWND. It is not `Send`, so it lives
    /// on the thread that owns the window instead of a `static Mutex`.
    static SETTINGS_A11Y: std::cell::RefCell<Option<SettingsA11yHost>> =
        const { std::cell::RefCell::new(None) };
    /// Everything that must outlive `run`. `run` returns as soon as the windows
    /// are wired, so a local owner would be dropped there and take the poller,
    /// the watchers, and the hook with it.
    static RUNTIME: std::cell::RefCell<Option<Runtime>> = const { std::cell::RefCell::new(None) };
    /// The pill HWND. HWND is not `Send`, so it cannot live in a `OnceLock`.
    static PILL_HANDLE: std::cell::Cell<Option<window::PillHandle>> =
        const { std::cell::Cell::new(None) };
    /// The region already published to Win32, so a repaint that changes nothing
    /// visible costs zero `SetWindowRgn` and zero acrylic calls. `None` means
    /// "unknown, publish whatever the next frame asks for" - set after a move
    /// or a DPI change, where the same logical rects are a different window
    /// coordinate frame.
    static LAST_PUBLISHED_REGION: std::cell::RefCell<Option<PublishedRegion>> =
        const { std::cell::RefCell::new(None) };
    /// The card rect last handed to the acrylic. A height glide moves the
    /// frost every frame while the published region holds still, so the frost
    /// is deduped separately from `SetWindowRgn`.
    static LAST_GLASS: std::cell::Cell<Option<Rect>> = const { std::cell::Cell::new(None) };
    /// The physical screen-pixel envelope the pill HWND currently covers.
    /// Opening or closing the popover never changes it; only display, DPI,
    /// slot movement, or visible-agent changes outside this box re-place it.
    static WINDOW_RECT: std::cell::Cell<Option<Rect>> = const { std::cell::Cell::new(None) };
}

/// The exact surface last handed to `SetWindowRgn` and the acrylic backdrop.
/// Rect comparisons happen on quantized integers, so float noise from a scale
/// multiplication cannot churn Win32 calls on every frame.
#[derive(Clone, Debug, PartialEq)]
struct PublishedRegion {
    /// `(x, y, w, h)` per painted rect, in physical screen pixels.
    rects: Vec<(i32, i32, i32, i32)>,
    expanded: bool,
    /// DPI scale quantized to a thousandth.
    scale_milli: i32,
}

impl PublishedRegion {
    fn of(regions: &[crate::model::geometry::Rect], expanded: bool, scale: f32) -> Self {
        Self {
            rects: regions
                .iter()
                .map(|rect| {
                    (
                        rect.x.round() as i32,
                        rect.y.round() as i32,
                        rect.w.round() as i32,
                        rect.h.round() as i32,
                    )
                })
                .collect(),
            expanded,
            scale_milli: (scale * 1_000.0).round() as i32,
        }
    }
}

/// Long-lived services. Dropping this is the whole shutdown: the quota poller
/// stops, the watcher thread is joined, and the taskbar observer stops.
struct Runtime {
    /// The pill's entity. Held, not read: dropping it while the process runs
    /// would leave the strip's owner unrooted.
    _pill: Entity<TaskbarPill>,
    quota: Option<QuotaWorker>,
    quota_events: Option<flume::Receiver<QuotaSnapshot>>,
    settings_watch: Option<SettingsWatcher>,
    settings_events: flume::Receiver<Settings>,
    taskbar_watch: Option<TaskbarWatcher>,
}

/// True when the tray asked for a restart. `main` re-execs after the loop exits.
pub fn restart_requested() -> bool {
    RESTART_REQUESTED.load(Ordering::SeqCst)
}

/// True when any capture flag could not produce its PNG.
pub fn shot_failed() -> bool {
    SHOT_FAILED.load(Ordering::SeqCst)
}

#[derive(Clone, Debug, Default)]
pub struct RunOptions {
    pub shot_dir: Option<PathBuf>,
    pub bench: bool,
    pub settings_path: Option<PathBuf>,
    pub open_settings: bool,
    pub shot_settings: Option<PathBuf>,
    pub bench_settings: bool,
    /// Pill, popover, and Settings captures in one run.
    pub shot_all: Option<PathBuf>,
    /// Ten Settings tab-switch paints.
    pub bench_tabs: bool,
    /// Deterministic quota snapshot for captures and the data-complete mark.
    pub quota_fixture: Option<PathBuf>,
    /// Never start live quota polling, independent of the fixture.
    pub no_quota_helper: bool,
    /// Wait for the first real poller snapshot and print it.
    pub bench_live_quota: bool,
    /// Print the observed taskbar edge, bar rect and free slot, then exit.
    pub bench_taskbar: bool,
}

/// Work that has to happen before GPUI exists.
///
/// The in-process poller starts here, not inside `run`: `Application::new` is
/// the 700 ms-plus half of startup, and the first reader threads should already
/// be in flight while the window is created.
pub struct Boot {
    pub cache: PathBuf,
    pub quota: Option<QuotaWorker>,
}

impl Default for Boot {
    fn default() -> Self {
        Self {
            cache: PathBuf::new(),
            quota: None,
        }
    }
}

/// True when no CLI flag or env override moves the app off its live paths, so
/// the one-time legacy migration may touch the real user directories.
fn runs_on_live_paths(
    settings_path: Option<&Path>,
    single_instance: Option<&OsStr>,
    data_dir: Option<&OsStr>,
) -> bool {
    settings_path.is_none() && single_instance.is_none() && data_dir.is_none()
}

/// The helper legacy hooks should run: the installed one first, then the one
/// beside this exe.
fn helper_exe_path() -> Option<PathBuf> {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let installed = PathBuf::from(local)
            .join(tidemark_quota::legacy::APP_DIR)
            .join(tidemark_quota::legacy::HELPER_EXE);
        if installed.is_file() {
            return Some(installed);
        }
    }
    let beside = std::env::current_exe()
        .ok()?
        .with_file_name(tidemark_quota::legacy::HELPER_EXE);
    beside.is_file().then_some(beside)
}

/// One-time move of legacy user data and the autostart value. Runs before the
/// settings file is read and before any support dir is resolved, and only on
/// the default live paths: a capture or test run with an override must never
/// touch the operator's real folders or registry.
fn migrate_legacy_state(options: &RunOptions) {
    let single_instance = std::env::var_os(single_instance::OVERRIDE_ENV);
    let data_dir = std::env::var_os("TIDEMARK_DATA_DIR");
    if !runs_on_live_paths(
        options.settings_path.as_deref(),
        single_instance.as_deref(),
        data_dir.as_deref(),
    ) {
        return;
    }
    if let Some(env) = tidemark_quota::legacy::LegacyEnv::from_process() {
        let report = tidemark_quota::legacy::migrate(&env, helper_exe_path().as_deref());
        for step in &report.steps {
            eprintln!("legacy migration: {step}");
        }
        for error in &report.errors {
            eprintln!("legacy migration error: {error}");
        }
    }
    let (Ok(exe), Some(local)) = (std::env::current_exe(), std::env::var_os("LOCALAPPDATA")) else {
        return;
    };
    if autostart::migrate(&autostart::RegistryRun, &exe, Path::new(&local)).is_some() {
        eprintln!("autostart migrated");
    }
}

/// Starts Shape 1's in-process poller. Must be called before `Application::new`.
pub fn boot(options: &RunOptions) -> Boot {
    migrate_legacy_state(options);
    let cache = quota_cache_path(options.settings_path.as_deref());
    if options.quota_fixture.is_some() || options.no_quota_helper {
        return Boot { cache, quota: None };
    }
    let quota = QuotaWorker::spawn(cache.clone());
    let _ = QUOTA_COMMANDS.set(quota.commands());
    println!("quota_mode=in-process");
    Boot {
        cache,
        quota: Some(quota),
    }
}

/// The last-good snapshot beside the settings file. Keeping it next to
/// `--settings-path` is what stops a capture run from writing into the
/// operator's live `%APPDATA%\com.sehaz.tidemark`.
fn quota_cache_path(settings_path: Option<&Path>) -> PathBuf {
    match settings_path.and_then(|path| path.parent()) {
        Some(dir) => dir.join("quota-snapshot.json"),
        None => std::env::var_os("APPDATA")
            .map(|appdata| {
                PathBuf::from(appdata)
                    .join(tidemark_quota::legacy::APP_DIR)
                    .join("quota-snapshot.json")
            })
            .unwrap_or_else(|| std::env::temp_dir().join("tidemark-quota-snapshot.json")),
    }
}

/// Wall clock in milliseconds, the unit every tween is timed in.
pub fn unix_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// The view's typed callbacks. `ui/` may not reach services, the settings file,
/// or `platform/`, so every action a control performs is installed here.
fn pill_hooks(path: Option<PathBuf>, shared: SharedSettings) -> PillHooks {
    let pin_path = path.clone();
    let pin_shared = shared.clone();
    let settings_path = path;
    let settings_shared = shared;

    PillHooks {
        on_refresh: Some(std::rc::Rc::new(
            move |_window: &mut gpui::Window, _cx: &mut App| {
                refresh_quota(None);
            },
        )),
        // A popover open re-reads only stale providers: the poller skips
        // every reading fresher than its floor. The Refresh button keeps the
        // forced path above.
        on_popover_open: Some(std::rc::Rc::new(|| {
            refresh_stale();
        })),
        on_toggle_pin: Some(std::rc::Rc::new(move |pinned, _window, _cx| {
            persist_flag(&pin_shared, &pin_path, |settings| {
                settings.quota_pinned = pinned;
            });
        })),
        on_open_settings: Some(std::rc::Rc::new(move |_window, cx: &mut App| {
            let Some(pill) = PILL.get().cloned() else {
                return;
            };
            let Some(hwnd) = PILL_HANDLE.with(|cell| cell.get()) else {
                return;
            };
            let target = PillTarget { hwnd, pill };
            if let Err(err) =
                open_settings(cx, target, settings_shared.clone(), settings_path.clone())
            {
                eprintln!("Open Settings failed: {err}");
            }
        })),
        on_changed: Some(std::rc::Rc::new(|| {
            crate::platform::wake::wake();
        })),
        // The frame that solved the layout publishes it. Runs on the UI thread
        // inside `render`, so the window region can never be a frame behind the
        // paint, and the dedup keeps an animating pill free of Win32 calls.
        on_layout_sync: Some(std::rc::Rc::new(|state: &PillState| {
            let Some(hwnd) = PILL_HANDLE.with(|cell| cell.get()) else {
                return;
            };
            sync_region_if_changed(hwnd, state);
        })),
    }
}

/// Writes one flag into the shared settings and, when the run owns a file,
/// persists it immediately so the choice survives a restart.
fn persist_flag(shared: &SharedSettings, path: &Option<PathBuf>, edit: impl FnOnce(&mut Settings)) {
    let saved = match shared.lock() {
        Ok(mut settings) => {
            edit(&mut settings);
            settings.clone()
        }
        Err(_) => return,
    };
    if let Some(path) = path.as_deref() {
        if let Err(err) = settings_file::save_atomic(path, &saved) {
            eprintln!("settings save failed: {err}");
        }
    }
}

/// Asks the live in-process poller for a refresh. Shape 1 has no helper
/// process left to signal, so a missing command pipe is a no-op.
fn refresh_quota(id: Option<String>) {
    if let Some(commands) = QUOTA_COMMANDS.get() {
        let _ = commands.send(quota::QuotaCommand::Refresh(id));
    }
}

/// Asks the live poller to re-read stale providers. Floor-guarded inside the
/// poller, so this never forces a read past a cooldown floor.
fn refresh_stale() {
    if let Some(commands) = QUOTA_COMMANDS.get() {
        let _ = commands.send(quota::QuotaCommand::RefreshStale);
    }
}

/// Stops every long-lived service. Safe to call when nothing was started, and
/// the only place that may run after GPUI has returned.
pub fn shutdown() {
    RUNTIME.with(|slot| {
        let runtime = slot.borrow_mut().take();
        if let Some(mut runtime) = runtime {
            // Dropping the worker stops the poller and the local watch.
            if let Some(mut quota) = runtime.quota.take() {
                quota.shutdown();
            }
            // Dropping the watchers joins their threads.
            runtime.settings_watch.take();
            runtime.taskbar_watch.take();
        }
    });
}

/// The pill window plus the strip inside it. Settings edits reach the pill
/// through this handle, so `ui/` never learns about windows.
#[derive(Clone)]
struct PillTarget {
    hwnd: window::PillHandle,
    pill: Entity<TaskbarPill>,
}

/// The only owner of entities. Views do not own services.
pub struct Tidemark {
    pub pill: Entity<TaskbarPill>,
    pub adopted: AdoptedWindow,
}

/// Opens the pill, adopts its HWND, and starts the tray and hook loops.
pub fn run(cx: &mut App, options: RunOptions, boot: Boot) -> anyhow::Result<()> {
    crate::mark("app_new_ms");

    // Key bindings are app-global and registered once, before any field exists.
    TextField::bind_keys(cx);
    SettingsWindow::bind_keys(cx);
    crate::ui::assets::register_inter_fonts(cx);

    let settings_path = options
        .settings_path
        .clone()
        .or_else(settings_file::default_settings_path);
    let loaded = match settings_path.as_deref() {
        Some(path) => settings_file::load_at(path),
        None => settings_file::load_default(),
    };
    if let Some(error) = loaded.error.as_deref() {
        eprintln!("settings: {error}");
    }
    let settings = loaded.settings;
    let shared: SharedSettings = Arc::new(Mutex::new(settings.clone()));
    let _ = SHARED_SETTINGS.set(shared.clone());

    // Frame one paints the last-good snapshot; the live poller replaces it as
    // soon as its first reading settles.
    let initial_snapshot = load_snapshot_for(options.quota_fixture.as_deref(), &boot.cache);
    let utc_offset = clock::local_utc_offset_secs();

    let display = cx
        .primary_display()
        .ok_or_else(|| anyhow::anyhow!("no primary display"))?;
    let display_bounds = display.bounds();

    let mut pill_state = PillState::default();
    if let Some(snapshot) = initial_snapshot.as_ref() {
        pill_state.agents = snapshot.readings.clone();
        pill_state.selected_id = snapshot.readings.first().map(|agent| agent.id.clone());
    }
    pill_state.hidden = settings.hidden_agents();
    pill_state.pinned = settings.quota_pinned;
    pill_state.watch_enabled = settings.quota_watch_enabled;
    pill_state.utc_offset_secs = utc_offset;
    pill_state.now = snapshot_now(&pill_state.agents);
    pill_state.reduced_motion = window::reduced_motion();
    pill_state.now_ms = unix_millis();
    pill_state.host =
        crate::platform::taskbar::latest().unwrap_or_else(crate::platform::taskbar::observe);
    // Size the window to its fixed pill+popover envelope at creation time so
    // GPUI never allocates full-monitor swap-chain or MSAA surfaces.
    let initial_scale = if pill_state.host.scale.is_finite() && pill_state.host.scale > 0.0 {
        pill_state.host.scale
    } else {
        1.0
    };
    let initial_envelope = window_envelope(&pill_state, initial_scale);
    let initial_bounds = match initial_envelope {
        Some(env) => {
            pill_state.window_origin = (env.x.round() as i32, env.y.round() as i32);
            Bounds {
                origin: gpui::point(
                    gpui::px(env.x / initial_scale),
                    gpui::px(env.y / initial_scale),
                ),
                size: gpui::size(
                    gpui::px(env.w / initial_scale),
                    gpui::px(env.h / initial_scale),
                ),
            }
        }
        None => {
            pill_state.window_origin = (
                f32::from(display_bounds.origin.x) as i32,
                f32::from(display_bounds.origin.y) as i32,
            );
            Bounds {
                origin: display_bounds.origin,
                size: gpui::size(
                    display_bounds.size.width.min(gpui::px(POPOVER_W + 16.0)),
                    display_bounds
                        .size
                        .height
                        .min(gpui::px(POPOVER_MAX_H + 80.0)),
                ),
            }
        }
    };
    WINDOW_RECT.with(|slot| slot.set(initial_envelope));
    // Frame one starts settled: the first paint is a static pill, and only a
    // later snapshot or interaction starts a tween.
    pill_state.hover_t = crate::ui::taskbar::Tween::settled(0.0);
    pill_state.open_t =
        crate::ui::taskbar::Tween::settled(if pill_state.expanded { 1.0 } else { 0.0 });
    pill_state.fill_t = crate::ui::taskbar::Tween::settled(1.0);

    let hooks = pill_hooks(settings_path.clone(), shared.clone());
    let pill = cx.new(|_cx| TaskbarPill::with_hooks(pill_state.clone(), hooks));
    let _ = PILL.set(pill.clone());
    let handle = cx.open_window(pill_window_options(initial_bounds), |_window, _cx| {
        pill.clone()
    })?;
    crate::mark("window_open_ms");

    let adopted = handle.update(cx, |_pill, window, _cx| {
        window::adopt(window, AdoptOptions::default())
    })??;
    let pill_hwnd = adopted.hwnd;
    pill_state.host.scale = window::window_scale(pill_hwnd);
    PILL_HANDLE.with(|cell| cell.set(Some(pill_hwnd)));
    shot::set_target(pill_hwnd);
    // The region goes on while the window is still hidden, so the first
    // visible frame never covers the monitor with a click-eating surface.
    paint_region(pill_hwnd, &pill_state, false);
    // Sizing waits for the first turn of the event loop: boot runs inside an
    // app update, where GPUI drops the resize (see `reanchor_pill`). The
    // window stays hidden until it is on the monitor, so nothing ever shows
    // at GPUI's cascade position.
    {
        let target = PillTarget {
            hwnd: pill_hwnd,
            pill: pill.clone(),
        };
        cx.spawn(async move |cx| {
            reanchor_pill(pill_hwnd, &target, cx);
            if let Err(err) = window::reveal(pill_hwnd) {
                eprintln!("reveal failed: {err}");
            }
        })
        .detach();
    }

    let (settings_tx, settings_events) = flume::unbounded();
    let settings_watch = settings_path.as_ref().map(|path| {
        SettingsWatcher::start(
            path.clone(),
            Duration::from_millis(1_000),
            move |settings| {
                let _ = settings_tx.send(settings);
                crate::platform::wake::wake();
            },
        )
    });

    let taskbar_watch = TaskbarWatcher::start(Duration::from_millis(1_000));

    let tidemark = Tidemark {
        pill: pill.clone(),
        adopted,
    };

    RUNTIME.with(|slot| {
        *slot.borrow_mut() = Some(Runtime {
            _pill: tidemark.pill,
            quota_events: boot.quota.as_ref().map(|quota| quota.events().clone()),
            quota: boot.quota,
            settings_watch,
            settings_events,
            taskbar_watch: Some(taskbar_watch),
        });
    });

    hooks::install();
    if let Err(err) = tray::install(pill.read(cx).state().host.dark_taskbar) {
        eprintln!("tray icon unavailable: {err}");
    }

    let target = PillTarget {
        hwnd: pill_hwnd,
        pill,
    };
    spawn_action_loop(
        cx,
        pill_hwnd,
        target.clone(),
        shared.clone(),
        settings_path.clone(),
    );

    if let Some(dir) = options.shot_dir {
        cx.spawn(async move |cx| {
            // Two frames: one to commit the first paint, one to present it, then
            // the capture. 400 ms is far longer than either frame at 60 Hz.
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            match shot::capture(&dir) {
                Ok(path) => {
                    println!("pill.png={}", path.display());
                }
                Err(err) => {
                    eprintln!("--shot failed: {err}");
                    SHOT_FAILED.store(true, Ordering::SeqCst);
                }
            }
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    }

    if options.bench {
        // The first frame lands well inside this window; the plan asks for the
        // process to stay alive 2 s after it.
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(2_000))
                .await;
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    }

    if options.open_settings {
        match open_settings(cx, target.clone(), shared.clone(), settings_path.clone()) {
            Ok(()) => {
                if let Some(settings_target) = settings_target(cx) {
                    println!("settings_hwnd={}", settings_target.value());
                }
            }
            Err(err) => eprintln!("--open-settings failed: {err}"),
        }
    }

    if let Some(dir) = options.shot_settings {
        match open_settings(cx, target.clone(), shared.clone(), settings_path.clone()) {
            Err(err) => {
                eprintln!("--shot-settings failed: {err}");
                SHOT_FAILED.store(true, Ordering::SeqCst);
            }
            Ok(()) => cx
                .spawn(async move |cx| {
                    // 500 ms covers the first paint at 60 Hz with room for the
                    // window manager to finish placing a new top-level window.
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    let path = dir.join("settings.png");
                    let captured = cx.update(|cx| {
                        settings_target(cx).map(|target| shot::capture_target(target, &path))
                    });
                    report_capture("--shot-settings", captured.ok().flatten());
                    let _ = cx.update(|cx| cx.quit());
                })
                .detach(),
        }
    }

    if options.bench_settings {
        let shared = shared.clone();
        let target = target.clone();
        let path = settings_path.clone();
        cx.spawn(async move |cx| run_settings_bench(cx, target, shared, path).await)
            .detach();
    }

    if let Some(dir) = options.shot_all {
        let target = target.clone();
        let shared = shared.clone();
        let path = settings_path.clone();
        cx.spawn(async move |cx| run_shot_all(cx, dir, target, shared, path).await)
            .detach();
    }

    if options.bench_live_quota {
        let pill = PILL.get().cloned();
        cx.spawn(async move |cx| run_live_quota_probe(cx, pill).await)
            .detach();
    }

    if options.bench_tabs {
        let target = target.clone();
        let shared = shared.clone();
        let path = settings_path.clone();
        cx.spawn(async move |cx| run_tabs_bench(cx, target, shared, path).await)
            .detach();
    }

    if options.bench_taskbar {
        let pill_ref = PILL.get().cloned();
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(600))
                .await;
            let snapshot = crate::platform::taskbar::latest()
                .unwrap_or_else(crate::platform::taskbar::observe);
            println!("taskbar_edge={}", snapshot.edge.as_str());
            println!(
                "taskbar_bar={},{},{},{}",
                snapshot.bar_rect.x, snapshot.bar_rect.y, snapshot.bar_rect.w, snapshot.bar_rect.h
            );
            match snapshot.slot {
                Some(slot) => println!("taskbar_slot={},{},{},{}", slot.x, slot.y, slot.w, slot.h),
                None => println!("taskbar_slot=none"),
            }
            println!("taskbar_scale={}", snapshot.scale);
            println!("taskbar_dark={}", snapshot.dark_taskbar);
            println!("taskbar_auto_hide={}", snapshot.auto_hide);
            println!("taskbar_fullscreen={}", snapshot.fullscreen);
            let regions = cx
                .update(|cx| {
                    pill_ref
                        .as_ref()
                        .map(|pill| {
                            let state = pill.read(cx).state().clone();
                            crate::ui::taskbar::painted_regions(&state, snapshot.scale)
                        })
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            println!("pill_regions={}", regions.len());
            for region in regions {
                println!(
                    "pill_region={:.1},{:.1},{:.1},{:.1}",
                    region.x, region.y, region.w, region.h
                );
            }
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    }

    Ok(())
}

/// `cx.update` wraps the closure's own `Result`, so a failure inside the
/// closure would otherwise look like success to `if let Err`.
fn flatten<T>(result: anyhow::Result<anyhow::Result<T>>) -> anyhow::Result<T> {
    result.and_then(|inner| inner)
}

fn report_capture(flag: &str, result: Option<anyhow::Result<PathBuf>>) {
    match result {
        Some(Ok(path)) => println!(
            "{}={}",
            path.file_name().unwrap_or_default().to_string_lossy(),
            path.display()
        ),
        Some(Err(err)) => {
            eprintln!("{flag} failed: {err}");
            SHOT_FAILED.store(true, Ordering::SeqCst);
        }
        None => {
            eprintln!("{flag} failed: window is not open");
            SHOT_FAILED.store(true, Ordering::SeqCst);
        }
    }
}

/// Five warm open → first render → close cycles. The window is closed between
/// runs so every run measures a real first paint rather than a focus event.
async fn run_settings_bench(
    cx: &mut gpui::AsyncApp,
    target: PillTarget,
    shared: SharedSettings,
    path: Option<PathBuf>,
) {
    let mut runs: Vec<f64> = Vec::new();

    for run in 1..=5 {
        arm_first_paint();
        let opened = flatten(
            cx.update(|cx| open_settings(cx, target.clone(), shared.clone(), path.clone())),
        );
        if let Err(err) = opened {
            println!("settings_first_paint_ms_run_{run}=open_failed");
            eprintln!("--bench-settings: {err}");
            break;
        }

        let mut waited_ms = 0u32;
        let mut measured = None;
        while waited_ms <= 2_000 {
            if let Some(ms) = take_first_paint_ms() {
                measured = Some(ms);
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(8))
                .await;
            waited_ms += 8;
        }

        match measured {
            Some(ms) => {
                println!("settings_first_paint_ms_run_{run}={ms:.2}");
                runs.push(ms);
            }
            None => println!("settings_first_paint_ms_run_{run}=timeout"),
        }

        let _ = cx.update(close_settings);
        // Let the removed window drain before the next open.
        cx.background_executor()
            .timer(Duration::from_millis(150))
            .await;
    }

    if !runs.is_empty() {
        let mut sorted = runs.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let p50 = sorted[sorted.len() / 2];
        let max = *sorted.last().expect("non-empty");
        println!("settings_first_paint_ms_p50={p50:.2}");
        println!("settings_first_paint_ms_max={max:.2}");
    }

    let _ = cx.update(|cx| cx.quit());
}

/// Opens the single Settings window, or focuses the one already open. Only this
/// window is focusable; the pill is never activated.
fn open_settings(
    cx: &mut App,
    target: PillTarget,
    shared: SharedSettings,
    path: Option<PathBuf>,
) -> anyhow::Result<()> {
    if let Some(id) = SETTINGS_WINDOW.lock().ok().and_then(|slot| *slot) {
        let handle = WindowHandle::<SettingsWindow>::new(WindowId::from(id));
        if handle
            .update(cx, |view, window, _cx| {
                window.activate_window();
                view.focus_window(window);
            })
            .is_ok()
        {
            return Ok(());
        }
        if let Ok(mut slot) = SETTINGS_WINDOW.lock() {
            *slot = None;
        }
        drop_settings_a11y();
    }

    let latest = shared
        .lock()
        .map(|settings| settings.clone())
        .unwrap_or_default();
    let hooks = settings_hooks(target, shared, path);
    let options = settings_window_options(cx);
    let handle = cx.open_window(options, move |_window, cx| {
        cx.new(|cx| SettingsWindow::with_settings(latest, hooks, cx))
    })?;

    if let Ok(mut slot) = SETTINGS_WINDOW.lock() {
        *slot = Some(handle.window_id().as_u64());
    }

    // GPUI centers on the full monitor, taskbar included: recenter on the
    // work area before the first frame so first launch opens centered.
    handle.update(cx, |_view, window, _cx| {
        if let Some(hwnd) = window::window_hwnd(window) {
            window::center_on_work_area(hwnd);
        }
    })?;

    // The adapter goes on the already-visible HWND, which is the path
    // `accesskit_windows` supports for a window GPUI created with `show: true`.
    handle.update(cx, |view, window, cx| {
        if let Err(err) = window::set_app_icon(window) {
            eprintln!("settings icon unavailable: {err}");
        }
        view.focus_window(window);
        // Native chrome (red light, Alt+F4, taskbar close) destroys the
        // window without touching the slot: this runs outside any listener
        // dispatch, so it clears the slot and drops the a11y host directly
        // instead of re-resolving the window through `WindowHandle::update`.
        window.on_window_should_close(cx, |_window, _cx| {
            if let Ok(mut slot) = SETTINGS_WINDOW.lock() {
                *slot = None;
            }
            drop_settings_a11y();
            true
        });
        let mut snapshot =
            SettingsA11ySnapshot::from_settings(view.settings(), view.active_tab().label());
        snapshot.focused_index = view.focused_index();
        match SettingsA11yHost::install_for_window(window, &snapshot) {
            Ok(host) => SETTINGS_A11Y.with(|slot| *slot.borrow_mut() = Some(host)),
            Err(err) => eprintln!("settings accessibility unavailable: {err}"),
        }
    })?;
    Ok(())
}

fn drop_settings_a11y() {
    SETTINGS_A11Y.with(|slot| {
        let _ = slot.borrow_mut().take();
    });
}

fn update_settings_a11y(settings: &Settings, active_tab: SettingsTab, focused_index: usize) {
    let mut snapshot = SettingsA11ySnapshot::from_settings(settings, active_tab.label());
    snapshot.focused_index = focused_index;
    SETTINGS_A11Y.with(|slot| {
        if let Some(host) = slot.borrow_mut().as_mut() {
            host.update(&snapshot);
        }
    });
}

fn pump_settings_accessibility(cx: &mut App) {
    let Some(id) = SETTINGS_WINDOW.lock().ok().and_then(|slot| *slot) else {
        return;
    };
    let handle = WindowHandle::<SettingsWindow>::new(WindowId::from(id));
    loop {
        let queued = SETTINGS_A11Y.with(|slot| {
            slot.borrow()
                .as_ref()
                .and_then(SettingsA11yHost::take_action)
        });
        let Some((index, activate)) = queued else {
            break;
        };
        if handle
            .update(cx, |view, window, cx| {
                view.accessibility_action(index, activate, window, cx)
            })
            .is_err()
        {
            drop_settings_a11y();
            break;
        }
    }
}

fn close_settings(cx: &mut App) {
    let Some(id) = SETTINGS_WINDOW.lock().ok().and_then(|slot| *slot) else {
        return;
    };
    let handle = WindowHandle::<SettingsWindow>::new(WindowId::from(id));
    let _ = handle.update(cx, |_view, window, _cx| window.remove_window());
    if let Ok(mut slot) = SETTINGS_WINDOW.lock() {
        *slot = None;
    }
    drop_settings_a11y();
}

fn settings_target(cx: &mut App) -> Option<shot::Target> {
    let id = SETTINGS_WINDOW.lock().ok().and_then(|slot| *slot)?;
    let handle = WindowHandle::<SettingsWindow>::new(WindowId::from(id));
    handle
        .update(cx, |_view, window, _cx| shot::Target::of(window))
        .ok()
        .flatten()
}

/// Applies the whole typed `Settings`, keeps the latest one in shared state,
/// persists on Save only, and refreshes the AccessKit tree on every edit or
/// tab switch.
fn settings_hooks(
    target: PillTarget,
    shared: SharedSettings,
    path: Option<PathBuf>,
) -> SettingsWindowHooks {
    let apply_target = target.clone();
    let apply_shared = shared.clone();
    let save_target = target;
    let save_shared = shared;

    SettingsWindowHooks {
        actions: crate::ui::settings::SettingsActionHooks {
            on_quit: Some(Box::new(|cx| cx.quit())),
            on_restart: Some(Box::new(|cx| {
                RESTART_REQUESTED.store(true, Ordering::SeqCst);
                cx.quit();
            })),
        },
        on_apply_settings: Some(Box::new(move |settings, _window, cx| {
            if let Ok(mut slot) = apply_shared.lock() {
                *slot = settings.clone();
            }
            apply_settings(&apply_target, settings, cx);
            Ok(())
        })),
        on_save_settings: Some(Box::new(move |settings, _window, cx| {
            let path = path
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("settings folder unavailable"))?;
            settings_file::save_atomic(path, settings)?;
            if let Ok(mut slot) = save_shared.lock() {
                *slot = settings.clone();
            }
            apply_settings(&save_target, settings, cx);
            Ok(())
        })),
        on_change: Some(Box::new(|settings, tab, focused_index, _cx| {
            update_settings_a11y(settings, tab, focused_index);
        })),
    }
}

fn apply_settings(target: &PillTarget, settings: &Settings, cx: &mut App) {
    let hidden = settings.hidden_agents();
    let pinned = settings.quota_pinned;
    let watch = settings.quota_watch_enabled;
    target.pill.update(cx, |pill, cx| {
        pill.set_preferences(hidden, pinned, watch, cx);
    });
    let state = target.pill.read(cx).state().clone();
    if needs_reanchor(&state, window::window_scale(target.hwnd)) {
        REANCHOR_REQUESTED.store(true, Ordering::SeqCst);
        crate::platform::wake::wake();
    }
    apply_region(target, cx);
}

/// Re-publishes the window region from the pill's live state.
fn apply_region(target: &PillTarget, cx: &mut App) {
    let state = target.pill.read(cx).state().clone();
    paint_region(target.hwnd, &state, state.expanded);
}

/// Publishes the region only when the painted extent actually changed.
///
/// Called from `TaskbarPill::render` with the state that frame just painted.
/// Two things follow from that: the region is never a frame behind the paint
/// (which is what sliced the full card in half and left the acrylic stuck at
/// the old card's height), and a repaint that changes no rect - a tween, a
/// countdown tick, a pointer wash - costs nothing at all.
fn sync_region_if_changed(hwnd: window::PillHandle, state: &PillState) {
    let scale = window::window_scale(hwnd);
    let regions = painted_regions(state, scale);
    let next = PublishedRegion::of(&regions, state.expanded, scale);
    let unchanged = LAST_PUBLISHED_REGION.with(|slot| slot.borrow().as_ref() == Some(&next));
    if unchanged {
        // The published region deliberately holds still through a card-height
        // glide. The frost still has to follow the card's painted edge, so it
        // is synced separately and deduped against its own last rect.
        sync_glass(hwnd, state, state.expanded, &regions, scale);
        return;
    }
    paint_region(hwnd, state, state.expanded);
    let flipped = POPOVER_OPEN.swap(state.expanded, Ordering::SeqCst) != state.expanded;
    if flipped {
        // The action loop's own park decision reads this flag, so the popover
        // appearing or disappearing has to reach it the same way a tray click
        // would.
        crate::platform::wake::wake();
    }
}

/// `--settings-roundtrip PATH`: load, edit one control per editable tab, save
/// atomically, reload, and prove every key plus unknown extras survived. Runs
/// before GPUI so it can never touch a window or the live settings file unless
/// the caller names it.
pub fn settings_roundtrip(path: &Path) -> anyhow::Result<()> {
    use crate::ui::settings::tabs::{apply_edit, Control, EditValue, SettingsTab};

    fn edit_for(control: &Control) -> Option<EditValue> {
        match control {
            Control::Toggle { value, .. } => Some(EditValue::Toggle(!value)),
            Control::AgentToggle { agent, visible } => Some(EditValue::Agent {
                agent,
                visible: !*visible,
            }),
            Control::Choice { options, value, .. } => options
                .iter()
                .copied()
                .find(|option| option != value)
                .map(EditValue::Text),
            Control::Stepper {
                value,
                step,
                min,
                max,
                ..
            } => Some(EditValue::Number((value + step).clamp(*min, *max))),
            Control::Action { .. } => None,
        }
    }

    let loaded = settings_file::load_at(path);
    if let Some(error) = loaded.error.as_deref() {
        eprintln!("settings: {error}");
    }
    let mut settings = loaded.settings;
    let mut tabs_edited = 0;
    for tab in SettingsTab::ALL {
        let mut edited = false;
        for group in tab.groups(&settings.clone()) {
            for row in group.rows {
                let (Some(key), Some(edit)) = (row.control.setting_key(), edit_for(&row.control))
                else {
                    continue;
                };
                if apply_edit(&mut settings, key, edit) {
                    println!("settings_roundtrip_tab={} key={key}", tab.label());
                    edited = true;
                    break;
                }
            }
            if edited {
                break;
            }
        }
        if edited {
            tabs_edited += 1;
        }
    }

    settings_file::save_atomic(path, &settings)?;
    let reloaded = settings_file::load_at(path);
    let keys = reloaded
        .settings
        .to_json_value()
        .as_object()
        .map(|object| object.len())
        .unwrap_or(0);
    let equal = reloaded.settings.to_json_value() == settings.to_json_value();
    println!("settings_roundtrip_tabs={tabs_edited}");
    println!("settings_roundtrip_keys={keys}");
    println!(
        "settings_roundtrip_extras={}",
        reloaded.settings.extras.len()
    );
    println!("settings_roundtrip_equal={equal}");
    anyhow::ensure!(equal, "reloaded settings differ from the saved document");
    Ok(())
}

fn spawn_action_loop(
    cx: &mut App,
    hwnd: window::PillHandle,
    target: PillTarget,
    shared: SharedSettings,
    path: Option<PathBuf>,
) {
    cx.spawn(async move |cx| loop {
        // Park until something actually needs the action loop. An open popover
        // is the only thing with a deadline nobody else reports: its countdowns
        // tick a second at a time. A plain `timer(1_000).await` was the bug: it
        // blocked tray commands, quota arrivals, settings reloads, pointer-leave
        // and every `on_changed` wake for up to a second, so a compact toggle's
        // region change waited a full second behind a countdown nobody asked
        // for. Racing the wake against a one-second deadline keeps both.
        if POPOVER_OPEN.load(Ordering::SeqCst) {
            let deadline = cx.background_executor().timer(Duration::from_millis(1_000));
            let wake = crate::platform::wake::wait();
            futures_lite_race(wake, deadline).await;
            crate::platform::wake::take();
        } else {
            crate::platform::wake::wait().await;
        }
        run_action_pass(cx, hwnd, &target, &shared, &path).await;
    })
    .detach();
}

/// Completes as soon as either future does. `poll_fn` over two pinned futures
/// is the whole implementation: no executor, no new dependency, and the losing
/// future is simply dropped when this returns.
async fn futures_lite_race<A: Future, B: Future>(a: A, b: B) -> Either<A::Output, B::Output> {
    let mut a = std::pin::pin!(a);
    let mut b = std::pin::pin!(b);
    std::future::poll_fn(|context| {
        if let std::task::Poll::Ready(value) = Future::poll(a.as_mut(), context) {
            return std::task::Poll::Ready(Either::Left(value));
        }
        Future::poll(b.as_mut(), context).map(Either::Right)
    })
    .await
}

/// Which side of a [`futures_lite_race`] finished.
enum Either<A, B> {
    Left(A),
    Right(B),
}

/// One pass of service and shell work. The pill's own animation frames are
/// requested by the view (`Window::request_animation_frame`) and exist only
/// while a tween or the refresh spin is running, so an idle pill costs nothing.
async fn run_action_pass(
    cx: &mut gpui::AsyncApp,
    hwnd: window::PillHandle,
    target: &PillTarget,
    shared: &SharedSettings,
    path: &Option<PathBuf>,
) {
    let _ = cx.update(|cx| {
        if QUOTA_CLOSE_REQUEST.swap(false, Ordering::SeqCst) {
            target
                .pill
                .update(cx, |pill, cx| pill.set_expanded(false, cx));
            POPOVER_OPEN.store(false, Ordering::SeqCst);
            apply_region(target, cx);
        }
        if QUOTA_SETTINGS_REQUEST.swap(false, Ordering::SeqCst) {
            let _ = open_settings(cx, target.clone(), shared.clone(), path.clone());
        }
    });

    let mut quit = false;
    let _ = cx.update(pump_settings_accessibility);
    while let Some(command) = tray::take_command() {
        match command {
            tray::TrayCommand::OpenSettings => {
                crate::mark("tray_open_settings_ms");
                let opened =
                    cx.update(|cx| open_settings(cx, target.clone(), shared.clone(), path.clone()));
                if let Err(err) = opened {
                    eprintln!("Open Settings failed: {err}");
                }
            }
            tray::TrayCommand::Restart => {
                RESTART_REQUESTED.store(true, Ordering::SeqCst);
                quit = true;
            }
            tray::TrayCommand::Quit => quit = true,
        }
    }

    let events = hooks::take_events();
    let dpi_changed = window::take_dpi_changed();
    let reveal = single_instance::take_reveal();
    let raise_zorder = window::take_raise_requested();
    let mut reanchor = dpi_changed || REANCHOR_REQUESTED.swap(false, Ordering::SeqCst);
    for event in events {
        match event {
            hooks::HostEvent::TaskbarCreated => {
                crate::mark("taskbar_created_ms");
                // Explorer dropped every notification icon; rebuild ours.
                if let Err(err) = tray::reinstall() {
                    eprintln!("tray icon reinstall failed: {err}");
                }
                reanchor = true;
            }
            hooks::HostEvent::DisplayChanged => {
                crate::mark("display_changed_ms");
                reanchor = true;
            }
        }
    }
    if reanchor {
        reanchor_pill(hwnd, target, cx);
    }
    if reveal {
        if let Err(err) = window::reveal(hwnd) {
            eprintln!("reveal failed: {err}");
        }
    } else if raise_zorder {
        let should_raise = cx
            .update(|cx| !target.pill.read(cx).state().idle_hidden())
            .unwrap_or(false);
        if should_raise {
            if let Err(err) = window::raise_above_taskbar(hwnd) {
                eprintln!("raise above taskbar failed: {err}");
            }
            // Re-seat the acrylic backdrop directly under the raised pill.
            LAST_GLASS.with(|slot| slot.set(None));
        }
    }

    // Every service producer parked this loop; this is where its work becomes
    // a paint. A service change can alter the painted extent (a new reading
    // takes the banked-reset line away, a settings reload changes visible
    // agents, or the taskbar slot shifts), so publish from the same state the
    // next frame will paint. If the slot or visible agents moved outside our
    // fixed envelope, reanchor right after leaving `cx.update`.
    let mut post_pump_reanchor = false;
    if let Err(err) = cx.update(|cx| {
        pump_live(cx);
        let state = target.pill.read(cx).state().clone();
        if needs_reanchor(&state, window::window_scale(hwnd)) {
            post_pump_reanchor = true;
        } else {
            sync_region_if_changed(hwnd, &state);
        }
    }) {
        eprintln!("action pump stopped: {err}");
    }
    if post_pump_reanchor {
        reanchor_pill(hwnd, target, cx);
    }

    let expanded = cx
        .update(|cx| target.pill.read(cx).state().expanded)
        .unwrap_or(false);
    POPOVER_OPEN.store(expanded, Ordering::SeqCst);

    if quit {
        let _ = cx.update(|cx| cx.quit());
    }
}

/// True when the current pill window envelope cannot hold `state`'s worst-case
/// pill + popover rect, or holds significantly more slack than needed.
fn needs_reanchor(state: &PillState, scale: f32) -> bool {
    let Some(needed) = window_envelope(state, scale) else {
        return false;
    };
    let Some(current) = WINDOW_RECT.with(|slot| slot.get()) else {
        return true;
    };
    if !rect_contains(current, needed) {
        return true;
    }
    const SHRINK_HYSTERESIS_PX: f32 = 120.0;
    (current.w - needed.w) > SHRINK_HYSTERESIS_PX || (current.h - needed.h) > SHRINK_HYSTERESIS_PX
}

/// Re-solves the pill window's fixed tight envelope against the taskbar slot,
/// moves/sizes the HWND, and republishes the hit map.
///
/// `place` runs outside any `cx.update`. Its `SetWindowPos` delivers `WM_SIZE`
/// synchronously, and GPUI 0.2.2 can only apply the new viewport when the app
/// is not already borrowed; inside an update the resize is dropped and the
/// pill presents nothing until some later resize.
fn reanchor_pill(hwnd: window::PillHandle, target: &PillTarget, cx: &mut gpui::AsyncApp) {
    let mut host = crate::platform::taskbar::observe();
    host.scale = window::window_scale(hwnd);
    let state_for_envelope = cx
        .update(|cx| {
            let mut state = target.pill.read(cx).state().clone();
            state.host = host;
            state
        })
        .ok();
    let Some(rect) = state_for_envelope
        .as_ref()
        .and_then(|state| window_envelope(state, host.scale))
    else {
        // No taskbar slot right now (auto-hide or fullscreen): nothing paints,
        // so keep the current small window instead of expanding to the monitor.
        let _ = cx.update(|cx| {
            target.pill.update(cx, |pill, cx| pill.set_host(host, cx));
            LAST_PUBLISHED_REGION.with(|slot| *slot.borrow_mut() = None);
            LAST_GLASS.with(|slot| slot.set(None));
            apply_region(target, cx);
        });
        return;
    };
    if let Err(err) = window::place(hwnd, rect) {
        eprintln!("re-place failed: {err}");
    }
    WINDOW_RECT.with(|slot| slot.set(Some(rect)));
    host.scale = window::window_scale(hwnd);
    let origin = window::client_origin(hwnd);
    let _ = cx.update(|cx| {
        target.pill.update(cx, |pill, cx| {
            if let Some(origin) = origin {
                pill.set_window_origin(origin, cx);
            }
            pill.set_host(host, cx);
        });
        // The window was just moved and may now be on a monitor with another
        // DPI scale, so the same logical rects are a different window
        // coordinate frame. Forgetting the published region forces the next
        // publish to re-issue `SetWindowRgn` and reposition the acrylic
        // instead of trusting a rect set that belonged to the old frame.
        LAST_PUBLISHED_REGION.with(|slot| *slot.borrow_mut() = None);
        LAST_GLASS.with(|slot| slot.set(None));
        apply_region(target, cx);
    });
}

/// Publishes the clickable surface: the pill while collapsed, the pill plus the
/// popover card while open. Nothing is moved or resized here, so an expand
/// costs one `SetWindowRgn`.
fn paint_region(hwnd: window::PillHandle, state: &PillState, expanded: bool) {
    let scale = window::window_scale(hwnd);
    let regions = painted_regions(state, scale);
    // Windows 11's acrylic blurs its whole window rectangle and ignores the
    // region, so the frost lives on its own HWND whose rect *is* the card.
    // `regions[1]` is that card while the popover is open, already in screen
    // pixels, which is the space `SetWindowPos` wants. The radius is physical:
    // a logical 12 px on a 150% monitor is 18 px, and passing the logical value
    // left the frost's corners square against the card's rounded ones.
    sync_glass(hwnd, state, expanded, &regions, scale);
    window::publish_hit(HitMap::new(regions.clone(), MAX_HOVER_SEAM_PX));
    // Record what was just handed to Win32 so the next frame can skip it.
    let published = PublishedRegion::of(&regions, expanded, scale);
    LAST_PUBLISHED_REGION.with(|slot| *slot.borrow_mut() = Some(published));
}

/// The rect the acrylic frost covers: the card's painted height, not the
/// taller region a height glide reserves. Bottom-anchored when the card opens
/// upward, so the frost can never peek above a shrinking or growing card.
fn glass_popover_rect(state: &PillState, regions: &[Rect], scale: f32) -> Option<Rect> {
    let card = *regions.get(1)?;
    let logical = state.displayed_popover_height();
    let height = (logical * scale).clamp(1.0, card.h);
    let opens_up = regions
        .first()
        .is_none_or(|pill| card.bottom() <= pill.y + 0.5);
    let y = if opens_up {
        card.bottom() - height
    } else {
        card.y
    };
    Some(Rect::new(card.x, y, card.w, height))
}

/// Places or hides the frost, skipping the Win32 call when the rect did not
/// move. The region and the frost move on different clocks: `SetWindowRgn`
/// changes twice per height glide, the frost follows every painted frame.
fn sync_glass(
    hwnd: window::PillHandle,
    state: &PillState,
    expanded: bool,
    regions: &[Rect],
    scale: f32,
) {
    let next = if expanded {
        glass_popover_rect(state, regions, scale)
    } else {
        None
    };
    LAST_GLASS.with(|slot| {
        if slot.get() == next {
            return;
        }
        match next {
            Some(card) => crate::platform::glass::show_under(
                hwnd,
                card,
                crate::model::theme::RADIUS_CARD * scale,
            ),
            None => crate::platform::glass::hide(),
        }
        slot.set(next);
    });
}

/// Drains every service channel and repaints what changed. Runs on the UI thread
/// from the parked action loop.
fn pump_live(cx: &mut App) {
    pump_quota(cx);
    pump_settings(cx);
    pump_taskbar(cx);
    if window::take_pointer_left() {
        if let Some(pill) = PILL.get() {
            pill.update(cx, |pill, cx| pill.pointer_left(cx));
        }
    }
    if POPOVER_OPEN.load(Ordering::SeqCst) {
        if let Some(pill) = PILL.get() {
            let now = QuotaInstant::from_unix(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs() as i64),
            );
            let offset = clock::local_utc_offset_secs();
            pill.update(cx, |pill, cx| pill.set_now(now, offset, cx));
        }
    }
}

fn pump_quota(cx: &mut App) {
    let receiver = RUNTIME.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|rt| rt.quota_events.clone())
    });
    let Some(receiver) = receiver else {
        return;
    };
    let Some(pill) = PILL.get().cloned() else {
        return;
    };
    while let Ok(snapshot) = receiver.try_recv() {
        pill.update(cx, |pill, cx| pill.set_snapshot(&snapshot, cx));
    }
}

fn pump_settings(cx: &mut App) {
    let events = RUNTIME.with(|slot| slot.borrow().as_ref().map(|rt| rt.settings_events.clone()));
    let Some(events) = events else {
        return;
    };
    while let Ok(settings) = events.try_recv() {
        if let Some(shared) = SHARED_SETTINGS.get() {
            if let Ok(mut slot) = shared.lock() {
                *slot = settings.clone();
            }
        }
        if let Some(pill) = PILL.get().cloned() {
            if let Some(hwnd) = PILL_HANDLE.with(|cell| cell.get()) {
                let target = PillTarget { hwnd, pill };
                apply_settings(&target, &settings, cx);
            }
        }
        if let Some(id) = SETTINGS_WINDOW.lock().ok().and_then(|slot| *slot) {
            let handle = WindowHandle::<SettingsWindow>::new(WindowId::from(id));
            let _ = handle.update(cx, |view, _window, cx| {
                view.set_settings(settings.clone(), cx)
            });
        }
    }
}

fn pump_taskbar(cx: &mut App) {
    let Some(mut host) = crate::platform::taskbar::latest() else {
        return;
    };
    if let Err(err) = tray::set_taskbar_theme(host.dark_taskbar) {
        eprintln!("{err}");
    }
    let Some(pill) = PILL.get().cloned() else {
        return;
    };
    let hwnd = PILL_HANDLE.with(|cell| cell.get());
    if let Some(hwnd) = hwnd {
        host.scale = window::window_scale(hwnd);
    }
    if pill.read(cx).state().host == host {
        return;
    }
    pill.update(cx, |pill, cx| pill.set_host(host, cx));
    if let Some(hwnd) = hwnd {
        let target = PillTarget { hwnd, pill };
        apply_region(&target, cx);
    }
}

// MARK: Quota data

fn load_snapshot_for(fixture: Option<&Path>, cache: &Path) -> Option<QuotaSnapshot> {
    if let Some(path) = fixture {
        return quota::load_cached_snapshot(path);
    }
    quota::load_cached_snapshot(cache)
}

/// Fixture timestamps are historical; countdowns only make sense against a
/// clock a little after the newest observation.
fn snapshot_now(agents: &[crate::model::quota::QuotaAgent]) -> QuotaInstant {
    agents
        .iter()
        .filter_map(|agent| agent.observed_instant())
        .max()
        .map(|at| QuotaInstant::from_unix(at.unix + 120))
        .unwrap_or(QuotaInstant::from_unix(0))
}

// MARK: Verification flags

async fn run_shot_all(
    cx: &mut gpui::AsyncApp,
    dir: PathBuf,
    target: PillTarget,
    shared: SharedSettings,
    path: Option<PathBuf>,
) {
    let _ = std::fs::create_dir_all(&dir);
    cx.background_executor()
        .timer(Duration::from_millis(400))
        .await;

    // 1. The resting pill with every visible provider.
    capture_proof(cx, &target, &dir, "01-pill-rest.png", None).await;

    // 2. One hover capsule expanded. Hover is state, not an OS event, so the
    //    proof drives it the same way a pointer would and no input is injected.
    let hovered = proof_hover_id(cx, &target);
    if let Some(id) = hovered {
        let _ = cx.update(|cx| {
            target
                .pill
                .update(cx, |pill, cx| pill.set_hovered(Some(id.clone()), cx));
        });
        settle(cx, 320).await;
        capture_proof(cx, &target, &dir, "02-pill-hover-codex.png", None).await;
        let _ = cx.update(|cx| {
            target
                .pill
                .update(cx, |pill, cx| pill.set_hovered(None, cx));
        });
        // Let the 126 ms capsule close settle, so the popover proof starts from
        // the resting pill instead of a mid-collapse width.
        settle(cx, 220).await;
    }

    // 3. The upward popover on Codex.
    open_selected(cx, &target, Some("codex".to_string()));
    settle(cx, 420).await;
    capture_proof(cx, &target, &dir, "03-popover-codex.png", Some(8.0)).await;

    // 3b. The list disclosure on the same Codex card. 03 is the collapsed
    //     strip (selected row plus `+N more`); unfold, catch a mid-glide
    //     frame, then the settled full roster. The mid frame skips
    //     `capture_proof`'s own 220 ms settle, or the 150 ms glide would be
    //     over before the pixels land.
    {
        let _ = cx.update(|cx| {
            target
                .pill
                .update(cx, |pill, cx| pill.set_list_expanded(true, cx));
            apply_region(&target, cx);
        });
        cx.background_executor()
            .timer(Duration::from_millis(70))
            .await;
        let path = dir.join("08-popover-list-mid.png");
        let regions = cx
            .update(|cx| {
                let state = target.pill.read(cx).state().clone();
                crate::ui::taskbar::painted_regions(
                    &state,
                    crate::platform::window::window_scale(target.hwnd),
                )
            })
            .unwrap_or_default();
        report_capture(
            "--shot-all",
            Some(shot::capture_painted(target.hwnd, &regions, 8.0, &path)),
        );
        settle(cx, 300).await;
        capture_proof(cx, &target, &dir, "09-popover-list-expanded.png", Some(8.0)).await;
        let _ = cx.update(|cx| {
            target
                .pill
                .update(cx, |pill, cx| pill.set_list_expanded(false, cx));
        });
        settle(cx, 300).await;
    }

    // 4. Antigravity: two grouped model headers over their `Week`/`5h` rows,
    //    with the clock on exact times so the reset column is longest.
    if select_for_proof(cx, &target, "antigravity") {
        let _ = cx.update(|cx| {
            target.pill.update(cx, |pill, cx| {
                if pill.state().clock_mode == crate::model::quota::ResetClockMode::Countdown {
                    pill.toggle_clock(cx);
                }
            });
        });
        settle(cx, 420).await;
    }
    capture_proof(cx, &target, &dir, "04-popover-antigravity.png", Some(8.0)).await;

    // 5. Open Design: meter rows plus its two `credits remaining` key/value
    //    lines, so the non-meter row layout is in the proof.
    select_for_proof(cx, &target, "opendesign");
    settle(cx, 420).await;
    capture_proof(cx, &target, &dir, "05-popover-opendesign.png", Some(8.0)).await;

    // 6. Claude with the Quota-Ready Watch focus stage open. The stage is
    //    enabled for the capture only and never persisted.
    let _ = cx.update(|cx| {
        target.pill.update(cx, |pill, cx| {
            pill.select("claude", cx);
            let hidden = pill.state().hidden.clone();
            let pinned = pill.state().pinned;
            pill.set_preferences(hidden, pinned, true, cx);
            if !pill.state().watch_stage_open {
                pill.toggle_watch_stage_for_proof(cx);
            }
        });
    });
    settle(cx, 420).await;
    capture_proof(cx, &target, &dir, "06-popover-claude-watch.png", Some(8.0)).await;

    // Back, re-open mid-close, then Back again. A recording of this path
    // exercises the same state transitions without moving the user's pointer.
    for delay in [70, 90, 280] {
        let _ = cx.update(|cx| {
            target
                .pill
                .update(cx, |pill, cx| pill.toggle_watch_stage_for_proof(cx))
        });
        settle(cx, delay).await;
    }

    let degraded = cx
        .update(|cx| {
            target
                .pill
                .read(cx)
                .state()
                .visible()
                .into_iter()
                .find(|agent| agent.state.is_degraded())
                .map(|agent| agent.id.clone())
        })
        .ok()
        .flatten();
    if let Some(id) = degraded {
        select_for_proof(cx, &target, &id);
        settle(cx, 300).await;
        capture_proof(cx, &target, &dir, "07-popover-degraded.png", Some(8.0)).await;
    }

    let _ = cx.update(|cx| {
        target
            .pill
            .update(cx, |pill, cx| pill.set_expanded(false, cx));
        apply_region(&target, cx);
    });
    POPOVER_OPEN.store(false, Ordering::SeqCst);

    match cx.update(|cx| open_settings(cx, target, shared, path)) {
        Ok(Ok(())) => {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            for (tab, file) in [
                (SettingsTab::General, "settings-general.png"),
                (SettingsTab::Agents, "settings-agents.png"),
                (SettingsTab::About, "settings-about.png"),
            ] {
                let switched = cx.update(|cx| {
                    let id = SETTINGS_WINDOW.lock().ok().and_then(|slot| *slot)?;
                    WindowHandle::<SettingsWindow>::new(WindowId::from(id))
                        .update(cx, |view, window, cx| view.switch_tab(tab, window, cx))
                        .ok()
                });
                if switched.ok().flatten().is_none() {
                    SHOT_FAILED.store(true, Ordering::SeqCst);
                    break;
                }
                settle(cx, 220).await;
                let path = dir.join(file);
                let captured = cx.update(|cx| {
                    settings_target(cx).map(|target| shot::capture_target(target, &path))
                });
                report_capture("--shot-all", captured.ok().flatten());
            }
            let _ = cx.update(close_settings);
        }
        Ok(Err(err)) | Err(err) => {
            eprintln!("--shot-all settings failed: {err}");
            SHOT_FAILED.store(true, Ordering::SeqCst);
        }
    }

    let _ = cx.update(|cx| cx.quit());
}

/// One proof frame: re-publish the region, let the frame land, then crop the
/// window around every painted rect so the PNG is all content.
async fn capture_proof(
    cx: &mut gpui::AsyncApp,
    target: &PillTarget,
    dir: &std::path::Path,
    name: &str,
    margin: Option<f32>,
) {
    let regions = cx
        .update(|cx| {
            apply_region(target, cx);
            let state = target.pill.read(cx).state().clone();
            crate::ui::taskbar::painted_regions(
                &state,
                crate::platform::window::window_scale(target.hwnd),
            )
        })
        .unwrap_or_default();
    cx.background_executor()
        .timer(Duration::from_millis(220))
        .await;
    let path = dir.join(name);
    report_capture(
        "--shot-all",
        Some(shot::capture_painted(
            target.hwnd,
            &regions,
            margin.unwrap_or(10.0),
            &path,
        )),
    );
}

/// The provider the hover proof expands: Codex when it is visible, else the
/// first visible reading.
fn proof_hover_id(cx: &mut gpui::AsyncApp, target: &PillTarget) -> Option<String> {
    cx.update(|cx| {
        let state = target.pill.read(cx).state();
        let visible = state.visible();
        visible
            .iter()
            .find(|agent| agent.id == "codex")
            .or_else(|| visible.first())
            .map(|agent| agent.id.clone())
    })
    .ok()
    .flatten()
}

/// Selects `wanted` for the proof, falling back to the first visible reading
/// when the capture machine does not have that agent enabled.
fn select_for_proof(cx: &mut gpui::AsyncApp, target: &PillTarget, wanted: &str) -> bool {
    let selected = cx
        .update(|cx| {
            target.pill.update(cx, |pill, cx| {
                let fallback = pill.state().visible().first().map(|agent| agent.id.clone());
                let id = pill
                    .state()
                    .visible()
                    .iter()
                    .find(|agent| agent.id == wanted)
                    .map(|agent| agent.id.clone())
                    .or(fallback);
                match id {
                    Some(id) => {
                        pill.select(&id, cx);
                        true
                    }
                    None => false,
                }
            })
        })
        .unwrap_or(false);
    selected
}

fn open_selected(cx: &mut gpui::AsyncApp, target: &PillTarget, id: Option<String>) {
    let _ = cx.update(|cx| {
        target.pill.update(cx, |pill, cx| {
            if let Some(id) = id {
                pill.select(&id, cx);
            }
            pill.set_expanded(true, cx);
        });
        apply_region(target, cx);
    });
    POPOVER_OPEN.store(true, Ordering::SeqCst);
}

async fn settle(cx: &mut gpui::AsyncApp, millis: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(millis))
        .await;
}

async fn run_live_quota_probe(cx: &mut gpui::AsyncApp, pill: Option<Entity<TaskbarPill>>) {
    let mut waited = 0u32;
    let mut snapshot = (0usize, 0usize, Vec::new());
    while waited <= 30_000 {
        snapshot = cx
            .update(|cx| {
                pill.as_ref().map_or((0, 0, Vec::new()), |pill| {
                    let state = pill.read(cx).state();
                    let ready = state
                        .agents
                        .iter()
                        .filter(|agent| crate::model::quota::is_agent_quota_ready(agent))
                        .count();
                    (
                        state.agents.len(),
                        ready,
                        state.agents.iter().map(|agent| agent.id.clone()).collect(),
                    )
                })
            })
            .unwrap_or((0, 0, Vec::new()));
        // A roster alone is the waiting snapshot; a reading is proof a real
        // agent answered through the in-process poller.
        if snapshot.1 > 0 {
            break;
        }
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
        waited += 100;
    }

    println!("quota_mode=in-process");
    println!("live_quota_wait_ms={waited}");
    println!("live_quota_ms={:.2}", crate::elapsed_ms());
    println!("live_quota_agents={}", snapshot.0);
    println!("live_quota_readings={}", snapshot.1);
    println!("live_quota_ids={}", snapshot.2.join(","));
    let helpers = crate::platform::procinfo::child_process_names()
        .iter()
        .filter(|name| tidemark_quota::legacy::is_helper_exe_name(name.as_str()))
        .count();
    println!("child_quota_helpers={helpers}");
    let _ = cx.update(|cx| cx.quit());
}

async fn run_tabs_bench(
    cx: &mut gpui::AsyncApp,
    target: PillTarget,
    shared: SharedSettings,
    path: Option<PathBuf>,
) {
    if let Err(err) = flatten(cx.update(|cx| open_settings(cx, target, shared, path))) {
        println!("tab_switch_ms_run_1=open_failed");
        eprintln!("--bench-tabs: {err}");
        let _ = cx.update(|cx| cx.quit());
        return;
    }
    cx.background_executor()
        .timer(Duration::from_millis(300))
        .await;

    let tabs = SettingsTab::ALL;
    let mut runs: Vec<f64> = Vec::new();
    for run in 1..=10usize {
        let tab = tabs[run % tabs.len()];
        arm_tab_paint();
        let switched = cx.update(|cx| {
            let id = SETTINGS_WINDOW.lock().ok().and_then(|slot| *slot)?;
            let handle = WindowHandle::<SettingsWindow>::new(WindowId::from(id));
            handle
                .update(cx, |view, window, cx| view.switch_tab(tab, window, cx))
                .ok()
                .map(|_| ())
        });
        if switched.ok().flatten().is_none() {
            println!("tab_switch_ms_run_{run}=no_window");
            continue;
        }

        let mut waited_ms = 0u32;
        let mut measured = None;
        while waited_ms <= 1_000 {
            if let Some(ms) = take_tab_paint_ms() {
                measured = Some(ms);
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(4))
                .await;
            waited_ms += 4;
        }
        match measured {
            Some(ms) => {
                println!("tab_switch_ms_run_{run}={ms:.2}");
                runs.push(ms);
            }
            None => println!("tab_switch_ms_run_{run}=timeout"),
        }
    }

    if !runs.is_empty() {
        let mut sorted = runs.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let p50 = sorted[sorted.len() / 2];
        let p95 = sorted[((sorted.len() as f64 * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(sorted.len() - 1)];
        let max = *sorted.last().expect("non-empty");
        println!("tab_switch_ms_p50={p50:.2}");
        println!("tab_switch_ms_p95={p95:.2}");
        println!("tab_switch_ms_max={max:.2}");
    }

    let _ = cx.update(close_settings);
    let _ = cx.update(|cx| cx.quit());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_runs_only_on_live_paths() {
        assert!(runs_on_live_paths(None, None, None));
        assert!(!runs_on_live_paths(
            Some(Path::new("settings.json")),
            None,
            None
        ));
        assert!(!runs_on_live_paths(None, Some(OsStr::new("probe")), None));
        assert!(!runs_on_live_paths(None, None, Some(OsStr::new("dir"))));
    }
}
