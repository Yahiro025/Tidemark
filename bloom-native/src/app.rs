//! Bloom entity, window wiring, and the action loop.
//!
//! This is the only place that constructs windows and entities. Views receive
//! snapshots; services and platform are reached through their typed entry
//! points, never from `ui/`.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use gpui::{
    point, px, size, App, AppContext, Bounds, Entity, Pixels, SharedString, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowId, WindowKind, WindowOptions,
};
use smallvec::SmallVec;

use crate::model::host::HostSurface;
use crate::model::layout::{HitMap, NotchLayout, Rect, MAX_HOVER_SEAM_PX};
use crate::model::notch::{ContentExtent, NotchMode};
use crate::model::quota::{QuotaInstant, QuotaPanelState, QuotaSnapshot};
use crate::model::settings::{PanelKind, Settings};
use crate::notify::NotifyBus;
use crate::platform::accessibility::{SettingsA11yHost, SettingsA11ySnapshot};
use crate::platform::audio::{self, LoopbackCapture};
use crate::platform::hud_trigger::{self, HudTrigger};
use crate::platform::ole::{self, OleDropEvent, OlePayload};
use crate::platform::settings_file::{self, SettingsWatcher};
use crate::platform::single_instance;
use crate::platform::window::{self, AdoptOptions, AdoptedWindow, ZOrderStack};
use crate::platform::{brightness, clock, hooks, power, shot, smtc, sysinfo, tray};
use crate::services::quota::{self, QuotaEvent, QuotaWorker};
use crate::ui::hud::{
    arm_hud_paint, take_hud_paint_ms, HudAction, HudKind, HudLifecycle, HudView, HudZOrderDecision,
};
use crate::ui::notch::panels::music::MusicPanelSnapshot;
use crate::ui::notch::panels::pet::{PetDockSnapshot, PetSlotState};
use crate::ui::notch::panels::quotas::QuotasPanel;
use crate::ui::notch::panels::status::StatusSnapshot;
use crate::ui::notch::strip::{MaterialPreview, NotchPanelTab, EXPANDED_H, EXPANDED_W};
use crate::ui::notch::NotchStrip;
use crate::ui::settings::tabs::SettingsTab;
use crate::ui::settings::window::{
    arm_first_paint, arm_tab_paint, take_first_paint_ms, take_tab_paint_ms,
    window_options as settings_window_options, SettingsWindow, SettingsWindowCallbacks,
    SettingsWindowHooks,
};
use crate::ui::text_field::TextField;

static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);
static SHOT_FAILED: AtomicBool = AtomicBool::new(false);
/// The notch mode every re-anchor reads. One value per process, set at startup
/// and again whenever Settings applies a change.
static NOTCH_MODE: AtomicU8 = AtomicU8::new(0);
/// Live `bloom-corners-enabled` and `bloom-scale`, read by every re-anchor so
/// the window region matches the pill's top-only rounding.
static NOTCH_CORNERS: AtomicBool = AtomicBool::new(false);
static NOTCH_SCALE: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(1.0f32.to_bits());
/// Window id of the open Settings window, so a second request focuses the
/// existing one instead of stacking another.
static SETTINGS_WINDOW: Mutex<Option<u64>> = Mutex::new(None);

/// Label of the tab the Settings window is currently showing. The external
/// settings reload rebuilds the AccessKit tree, and that tree has to keep
/// describing the tab the user is on instead of snapping back to General.
static SETTINGS_ACTIVE_TAB: Mutex<&'static str> = Mutex::new("General");

/// The latest persisted settings. Every open window reads this, and every
/// typed edit writes it back, so a close and reopen never resurrects the
/// values the process booted with.
type SharedSettings = Arc<Mutex<Settings>>;

/// Set by `--shot-all`: the fullscreen suppression probe is skipped so a
/// capture run does not depend on the operator's foreground app being windowed.
/// The HUD itself still refuses to appear over fullscreen in a normal run.
static CAPTURE_MODE: AtomicBool = AtomicBool::new(false);
/// The drawer is open. Read on every action-loop iteration to decide whether a
/// one-second panel tick has to exist at all: collapsed means no timer.
static PANEL_EXPANDED: AtomicBool = AtomicBool::new(false);
/// The active drawer tab, as [`tab_code`]. Same clock as `PANEL_EXPANDED`.
static PANEL_TAB: AtomicIsize = AtomicIsize::new(0);

/// The mounted strip. Set once, so the drag, drop, settings, and HUD handlers
/// never have to carry an `Entity` through a closure.
static STRIP: OnceLock<Entity<NotchStrip>> = OnceLock::new();
/// The notch window. A drawer expand needs `Window::resize`, which only the
/// window handle can do, and the expand callback runs inside the strip's own
/// update — so the resize is deferred to the action loop.
static NOTCH_WINDOW: OnceLock<WindowHandle<NotchStrip>> = OnceLock::new();
/// Set by the expand hook, cleared by the action loop once it has resized.
static PENDING_RESIZE: AtomicBool = AtomicBool::new(false);
/// The live settings every window and every hook reads.
static SHARED_SETTINGS: OnceLock<SharedSettings> = OnceLock::new();
/// The helper's command pipe, so a tab switch can ask for one fresh agent
/// without borrowing the whole runtime.
static QUOTA_COMMANDS: OnceLock<flume::Sender<quota::ServiceCommand>> = OnceLock::new();

thread_local! {
    /// AccessKit adapter for the Settings HWND. It is not `Send`, so it lives
    /// on the thread that owns the window instead of a `static Mutex`.
    static SETTINGS_A11Y: RefCell<Option<SettingsA11yHost>> = const { RefCell::new(None) };
    static HUD_RUNTIME: RefCell<HudRuntime> = RefCell::new(HudRuntime::default());
    /// Everything that must outlive `run`. `run` returns as soon as the windows
    /// are wired, so a local owner would be dropped there and take the helper,
    /// the watcher, the drop target, and the hook with it.
    static RUNTIME: RefCell<Option<Runtime>> = const { RefCell::new(None) };
    /// The notch HWND. HWND is not `Send`, so it cannot live in a `OnceLock`.
    static NOTCH_HANDLE: Cell<Option<window::NotchHandle>> = const { Cell::new(None) };
    /// The WASAPI loopback capture, alive only while the Music tab is open.
    static PANEL_AUDIO: RefCell<Option<LoopbackCapture>> = const { RefCell::new(None) };
    /// Shelf item id -> dropped path, so drag-out can hand Explorer a file.
    static SHELF_PATHS: RefCell<Vec<(u64, String)>> = const { RefCell::new(Vec::new()) };
}

#[derive(Default)]
struct HudRuntime {
    lifecycle: HudLifecycle,
    handle: Option<WindowHandle<HudView>>,
}

/// Long-lived services. Dropping this is the whole shutdown: the helper is
/// asked to close and killed, the watcher thread is joined, the drop target is
/// revoked, and the keyboard hook is removed.
struct Runtime {
    /// The notch's entity and z-order handles. Held, not read: dropping them
    /// while the process runs would leave the strip's owner unrooted.
    _bloom: Option<Bloom>,
    quota: Option<QuotaWorker>,
    quota_events: Option<flume::Receiver<QuotaEvent>>,
    settings_watch: Option<SettingsWatcher>,
    settings_events: flume::Receiver<Settings>,
    ole_events: Option<flume::Receiver<OleDropEvent>>,
    hud_events: Option<flume::Receiver<HudTrigger>>,
    hud_hook: Option<hud_trigger::HudTriggerGuard>,
    audio_frames: Option<flume::Receiver<SmallVec<[f32; 64]>>>,
    /// Previous CPU and network counters, so a rate needs two samples.
    cpu: Option<sysinfo::CpuTimes>,
    net: Option<sysinfo::NetCounters>,
    /// Last spectrum handed to the Music panel.
    bars: SmallVec<[f32; 64]>,
    /// The last media session read and when it was read, so the Music tab
    /// polls the system at most once a second.
    track: Option<smtc::NowPlaying>,
    media_poll_ms: u64,
    /// Printed once per helper death instead of once per event.
    degraded_logged: bool,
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
    pub material_shots: Option<PathBuf>,
    pub bench_settings: bool,
    /// P6: pill, HUD, Settings, and Quotas captures in one run.
    pub shot_all: Option<PathBuf>,
    /// P6: ten HUD open → first paint → destroy cycles.
    pub bench_hud: bool,
    /// P6: ten Settings tab-switch paints.
    pub bench_tabs: bool,
    /// P6: deterministic quota snapshot for captures and the data-complete mark.
    pub quota_fixture: Option<PathBuf>,
    /// P7.5: explicit `agentquota.exe` for the live helper.
    pub quota_helper: Option<PathBuf>,
    /// P7.5: never spawn the live helper, independent of the fixture.
    pub no_quota_helper: bool,
    /// P7.5: wait for the first real helper snapshot and print it.
    pub bench_live_quota: bool,
}

/// Work that has to happen before GPUI exists.
///
/// The Go helper starts here, not inside `run`: `Application::new` is the
/// 700 ms-plus half of startup, and the helper's first snapshot should already
/// be in flight while the window is created.
pub struct Boot {
    pub helper: Option<PathBuf>,
    pub cache: PathBuf,
    pub quota: Option<QuotaWorker>,
}

impl Default for Boot {
    fn default() -> Self {
        Self {
            helper: None,
            cache: PathBuf::new(),
            quota: None,
        }
    }
}

/// Resolves the helper and starts it. Must be called before `Application::new`.
pub fn boot(options: &RunOptions) -> Boot {
    let cache = quota_cache_path(options.settings_path.as_deref());
    if options.quota_fixture.is_some() || options.no_quota_helper {
        return Boot {
            helper: None,
            cache,
            quota: None,
        };
    }
    let Some(helper) = resolve_helper(options.quota_helper.as_deref()) else {
        eprintln!("quota helper not found; the notch shows the cached snapshot only");
        return Boot {
            helper: None,
            cache,
            quota: None,
        };
    };
    println!("quota_helper={}", helper.display());
    let quota = QuotaWorker::spawn(helper.clone(), cache.clone());
    let _ = QUOTA_COMMANDS.set(quota.commands());
    Boot {
        helper: Some(helper),
        cache,
        quota: Some(quota),
    }
}

/// Explicit flag, then a sibling `agentquota.exe`, then the installed Bloom
/// helper. A name that does not exist is skipped with a reason rather than
/// spawned and left failing in a restart loop.
pub fn resolve_helper(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Some(path.to_path_buf());
        }
        eprintln!("--quota-helper {} does not exist", path.display());
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        let sibling = dir.join("agentquota.exe");
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    std::env::var_os("LOCALAPPDATA").and_then(|local| {
        let installed = PathBuf::from(local)
            .join("com.sehaz.bloom")
            .join("agentquota.exe");
        installed.is_file().then_some(installed)
    })
}

/// The last-good snapshot beside the settings file. Keeping it next to
/// `--settings-path` is what stops a capture run from writing into the
/// operator's live `%APPDATA%\agent-quota`.
fn quota_cache_path(settings_path: Option<&Path>) -> PathBuf {
    match settings_path.and_then(|path| path.parent()) {
        Some(dir) => dir.join("quota-snapshot.json"),
        None => std::env::var_os("APPDATA")
            .map(|appdata| {
                PathBuf::from(appdata)
                    .join("agent-quota")
                    .join("quota-snapshot.json")
            })
            .unwrap_or_else(|| std::env::temp_dir().join("bloom-quota-snapshot.json")),
    }
}

/// Stops every long-lived service. Safe to call when nothing was started, and
/// the only place that may run after GPUI has returned.
pub fn shutdown() {
    RUNTIME.with(|slot| {
        let runtime = slot.borrow_mut().take();
        if let Some(mut runtime) = runtime {
            // Dropping the worker sends `shutdown` and kills a wedged helper.
            if let Some(mut quota) = runtime.quota.take() {
                quota.shutdown();
            }
            // Dropping the watcher joins its thread.
            runtime.settings_watch.take();
            runtime.hud_hook.take();
            if let Some(hwnd) = NOTCH_HANDLE.with(|handle| handle.get()) {
                ole::revoke_drop_target(hwnd);
            }
        }
    });
    PANEL_AUDIO.with(|slot| {
        slot.borrow_mut().take();
    });
}

/// The notch window plus the strip inside it. Settings edits reach the pill
/// through this handle, so `ui/` never learns about windows.
#[derive(Clone)]
struct NotchTarget {
    hwnd: window::NotchHandle,
    strip: Entity<NotchStrip>,
}

/// The only owner of entities. Views do not own services.
pub struct Bloom {
    pub strip: Entity<NotchStrip>,
    pub layout: NotchLayout,
    pub adopted: AdoptedWindow,
    pub notify: NotifyBus,
    pub z_order: ZOrderStack,
}

/// Opens the notch, adopts its HWND, and starts the tray and hook loops.
pub fn run(cx: &mut App, options: RunOptions, boot: Boot) -> anyhow::Result<()> {
    crate::mark("app_new_ms");

    // Key bindings are app-global and registered once, before any field exists.
    TextField::bind_keys(cx);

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
    NOTCH_MODE.store(mode_code(settings.notch_mode), Ordering::SeqCst);
    NOTCH_CORNERS.store(settings.corners_enabled, Ordering::SeqCst);
    NOTCH_SCALE.store((settings.scale as f32).to_bits(), Ordering::SeqCst);
    let shared: SharedSettings = Arc::new(Mutex::new(settings.clone()));
    let _ = SHARED_SETTINGS.set(shared.clone());
    let restored_tab = settings
        .notch_last_panel
        .and_then(panel_tab_for)
        .unwrap_or_default();
    PANEL_TAB.store(tab_code(restored_tab), Ordering::SeqCst);
    // Frame one paints the last-good snapshot; the live helper replaces it as
    // soon as its first `snapshot` line lands.
    let initial_snapshot = load_snapshot_for(options.quota_fixture.as_deref(), &boot.cache);
    let utc_offset = clock::local_utc_offset_secs();

    let display = cx
        .primary_display()
        .ok_or_else(|| anyhow::anyhow!("no primary display"))?;
    let display_bounds = display.bounds();
    // The window is drawer-sized from the first frame. Expanding only changes
    // the window region, so a click never resizes (and never repaints) the
    // whole surface; the resting pill is a crop of this window's top band.
    let window_bounds = Bounds {
        origin: point(
            display_bounds.origin.x + (display_bounds.size.width - px(EXPANDED_W)) / 2.0,
            display_bounds.origin.y,
        ),
        size: size(px(EXPANDED_W), px(EXPANDED_H)),
    };

    // The mounted strip, not the bare one: the drawer's five panels have to
    // exist before the first expand, because the app sizes the window from
    // `content_extent()` on the same frame.
    let strip = cx.new(NotchStrip::new_mounted);
    let _ = STRIP.set(strip.clone());
    let mode = settings.notch_mode;
    let opacity = settings.theme_opacity as f32;
    let corners = settings.corners_enabled;
    let scale = settings.scale as f32;
    strip.update(cx, move |strip, cx| {
        strip.set_mode(mode, cx);
        strip.set_opacity(opacity, cx);
        strip.set_corners_enabled(corners, cx);
        strip.set_scale(scale, cx);
        // Restores the tab without firing the tab hook, so startup does not
        // request a refresh for a drawer nobody opened.
        strip.set_active_tab(restored_tab, cx);
        match initial_snapshot.as_ref() {
            Some(snapshot) => strip.set_quota_snapshot(snapshot.clone(), utc_offset, cx),
            None => strip.set_quota("--", cx),
        }
    });
    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(window_bounds)),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |_window, _cx| strip.clone(),
    )?;
    crate::mark("window_open_ms");
    let _ = NOTCH_WINDOW.set(handle);

    let adopted = handle.update(cx, |_strip, window, _cx| {
        window::adopt(window, AdoptOptions::default())
    })??;
    let notch_hwnd = adopted.hwnd;

    let layout = solve_drawer_notch(notch_hwnd, Some(physical_bounds(&window_bounds)))
        .ok_or_else(|| anyhow::anyhow!("no work area for the notch"))?;
    window::place(notch_hwnd, layout.frame)?;
    window::publish_hit(notch_hit(
        &layout,
        settings.corners_enabled,
        settings.scale as f32,
    ));
    shot::set_target(notch_hwnd);
    NOTCH_HANDLE.with(|handle| handle.set(Some(notch_hwnd)));

    // The drawer callbacks. They are installed after the HWND exists because
    // an expand has to re-solve and re-region the very window the click landed
    // on, without ever activating it.
    strip.update(cx, |strip, cx| {
        strip.set_callbacks(
            Some(Box::new(|expanded, tab, _cx| {
                PANEL_EXPANDED.store(expanded, Ordering::SeqCst);
                PANEL_TAB.store(tab_code(tab), Ordering::SeqCst);
                // Deferred: this closure runs inside the strip's update, and a
                // `Window::resize` from there would re-enter the same entity.
                PENDING_RESIZE.store(true, Ordering::SeqCst);
                sync_panel_audio(expanded && tab == NotchPanelTab::Music);
                // A drawer that just opened needs its first tick now, not on
                // the next unrelated wake.
                crate::platform::wake::wake();
            })),
            Some(Box::new(|tab, cx| {
                PANEL_TAB.store(tab_code(tab), Ordering::SeqCst);
                record_last_panel(tab);
                refresh_tab(tab, cx);
                sync_panel_audio(
                    tab == NotchPanelTab::Music && PANEL_EXPANDED.load(Ordering::SeqCst),
                );
                crate::platform::wake::wake();
            })),
            Some(Box::new(|id, _window, _cx| start_shelf_drag_out(id))),
            cx,
        );
    });

    // Drop target: registered on the notch HWND and every child it has now.
    let (drop_tx, drop_rx) = flume::unbounded();
    let drop_installed = ole::install_drop_target(notch_hwnd, drop_tx);
    if !drop_installed {
        eprintln!("drop target unavailable; the shelf will not accept files");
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

    let (hud_tx, hud_events) = flume::unbounded();
    let hud_hook = hud_trigger::install(hud_tx);

    let mut z_order = ZOrderStack::new();
    z_order.register_notch(notch_hwnd);

    let bloom = Bloom {
        strip: strip.clone(),
        layout,
        adopted,
        notify: NotifyBus::new(),
        z_order,
    };

    RUNTIME.with(|slot| {
        *slot.borrow_mut() = Some(Runtime {
            _bloom: Some(bloom),
            quota_events: boot.quota.as_ref().map(|quota| quota.events().clone()),
            quota: boot.quota,
            settings_watch,
            settings_events,
            ole_events: Some(drop_rx),
            hud_events: hud_hook.as_ref().map(|_| hud_events),
            hud_hook,
            audio_frames: None,
            cpu: None,
            net: None,
            bars: SmallVec::new(),
            track: None,
            media_poll_ms: 0,
            degraded_logged: false,
        });
    });

    hooks::install();
    if let Err(err) = tray::install() {
        eprintln!("tray icon unavailable: {err}");
    }

    let target = NotchTarget {
        hwnd: notch_hwnd,
        strip,
    };
    spawn_action_loop(
        cx,
        notch_hwnd,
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

    if let Some(dir) = options.material_shots {
        let preview = cx.new(|_cx| MaterialPreview);
        match open_material_preview(cx, preview) {
            Err(err) => {
                eprintln!("--material-shots failed: {err}");
                SHOT_FAILED.store(true, Ordering::SeqCst);
            }
            Ok(target) => cx
                .spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    let path = dir.join("material-comparison.png");
                    report_capture(
                        "--material-shots",
                        Some(shot::capture_target(target, &path)),
                    );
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
        CAPTURE_MODE.store(true, Ordering::SeqCst);
        let target = target.clone();
        let shared = shared.clone();
        let path = settings_path.clone();
        let fixture_state = initial_quota_state(options.quota_fixture.as_deref(), &boot.cache);
        cx.spawn(async move |cx| {
            run_shot_all(cx, dir, target, notch_hwnd, shared, path, fixture_state).await
        })
        .detach();
    }

    if options.bench_live_quota {
        let strip = STRIP.get().cloned();
        cx.spawn(async move |cx| run_live_quota_probe(cx, strip).await)
            .detach();
    }

    if options.bench_hud {
        cx.spawn(async move |cx| run_hud_bench(cx, notch_hwnd).await)
            .detach();
    }

    if options.bench_tabs {
        let target = target.clone();
        let shared = shared.clone();
        let path = settings_path.clone();
        cx.spawn(async move |cx| run_tabs_bench(cx, target, shared, path).await)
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
    target: NotchTarget,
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

fn open_material_preview(
    cx: &mut App,
    preview: Entity<MaterialPreview>,
) -> anyhow::Result<shot::Target> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(80.0), px(80.0)),
            size: size(px(1180.0), px(400.0)),
        })),
        titlebar: Some(TitlebarOptions {
            title: Some(SharedString::from("Bloom material comparison")),
            ..Default::default()
        }),
        kind: WindowKind::Normal,
        focus: true,
        show: true,
        is_resizable: false,
        ..Default::default()
    };
    let handle = cx.open_window(options, move |_window, _cx| preview)?;
    handle
        .update(cx, |_view, window, _cx| shot::Target::of(window))
        .ok()
        .flatten()
        .ok_or_else(|| anyhow::anyhow!("material preview window exposed no HWND"))
}

/// Opens the single Settings window, or focuses the one already open. Only this
/// window is focusable; the notch is never activated.
fn open_settings(
    cx: &mut App,
    target: NotchTarget,
    shared: SharedSettings,
    path: Option<PathBuf>,
) -> anyhow::Result<()> {
    if let Some(id) = SETTINGS_WINDOW.lock().ok().and_then(|slot| *slot) {
        let handle = WindowHandle::<SettingsWindow>::new(WindowId::from(id));
        if handle
            .update(cx, |_view, window, _cx| window.activate_window())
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
    // A freshly opened window starts on General, so the tracked label must not
    // carry over from the last session.
    set_active_tab(SettingsTab::General.label());
    let callbacks = settings_callbacks(target.clone());
    let hooks = settings_hooks(target, shared, path);
    let options = settings_window_options(cx);
    let a11y_settings = latest.clone();
    let handle = cx.open_window(options, move |_window, cx| {
        cx.new(|cx| SettingsWindow::with_settings(latest, callbacks, hooks, cx))
    })?;

    if let Ok(mut slot) = SETTINGS_WINDOW.lock() {
        *slot = Some(handle.window_id().as_u64());
    }

    // The adapter goes on the already-visible HWND, which is the path
    // `accesskit_windows` supports for a window GPUI created with `show: true`.
    let snapshot = SettingsA11ySnapshot::from_settings(&a11y_settings, active_tab());
    let installed =
        handle.update(
            cx,
            move |_view, window, _cx| match SettingsA11yHost::install_for_window(window, &snapshot)
            {
                Ok(host) => {
                    SETTINGS_A11Y.with(|slot| *slot.borrow_mut() = Some(host));
                    true
                }
                Err(err) => {
                    eprintln!("settings accessibility unavailable: {err}");
                    false
                }
            },
        );
    let _ = installed;
    Ok(())
}

fn drop_settings_a11y() {
    SETTINGS_A11Y.with(|slot| {
        let _ = slot.borrow_mut().take();
    });
}

/// Records the tab a user landed on, so a later external reload can keep the
/// AccessKit tree on that tab.
fn set_active_tab(label: &'static str) {
    if let Ok(mut slot) = SETTINGS_ACTIVE_TAB.lock() {
        *slot = label;
    }
}

/// The tab label the Settings window last reported.
fn active_tab() -> &'static str {
    SETTINGS_ACTIVE_TAB
        .lock()
        .map(|slot| *slot)
        .unwrap_or(SettingsTab::General.label())
}

fn update_settings_a11y(settings: &Settings, active_tab: &'static str) {
    let snapshot = SettingsA11ySnapshot::from_settings(settings, active_tab);
    SETTINGS_A11Y.with(|slot| {
        if let Some(host) = slot.borrow_mut().as_mut() {
            host.update(&snapshot);
        }
    });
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
    // The next open starts on General again.
    set_active_tab(SettingsTab::General.label());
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

/// Legacy form callbacks stay wired for the notch label, which is not one of
/// the 41 typed keys. Everything else travels through the typed hooks.
fn settings_callbacks(target: NotchTarget) -> SettingsWindowCallbacks {
    let apply_target = target.clone();
    let save_target = target;

    SettingsWindowCallbacks {
        on_apply: Some(Box::new(move |form, _window, cx| {
            apply_label(&apply_target, &form.notch_label, cx);
        })),
        on_save: Some(Box::new(move |form, _window, cx| {
            apply_label(&save_target, &form.notch_label, cx);
        })),
    }
}

/// Applies the whole typed `Settings`, keeps the latest one in shared state,
/// persists on Save only, and refreshes the AccessKit tree on every edit or
/// tab switch.
fn settings_hooks(
    target: NotchTarget,
    shared: SharedSettings,
    path: Option<PathBuf>,
) -> SettingsWindowHooks {
    let apply_target = target.clone();
    let apply_shared = shared.clone();
    let save_target = target;
    let save_shared = shared;

    SettingsWindowHooks {
        actions: Default::default(),
        on_apply_settings: Some(Box::new(move |settings, _window, cx| {
            if let Ok(mut slot) = apply_shared.lock() {
                *slot = settings.clone();
            }
            apply_settings(&apply_target, settings, None, cx);
        })),
        on_save_settings: Some(Box::new(move |settings, _window, cx| {
            if let Ok(mut slot) = save_shared.lock() {
                *slot = settings.clone();
            }
            apply_settings(&save_target, settings, None, cx);
            match path.as_deref() {
                Some(path) => {
                    if let Err(err) = settings_file::save_atomic(path, settings) {
                        eprintln!("settings save failed: {err}");
                    }
                }
                // A machine with no APPDATA has nothing to save to; the notch
                // still took the change, which is the part the user sees.
                None => eprintln!("settings save skipped: no settings path"),
            }
        })),
        on_change: Some(Box::new(|settings, tab, _window, _cx| {
            update_settings_a11y(settings, tab.label());
        })),
        on_tab_change: Some(Box::new(|settings, tab, _window, _cx| {
            set_active_tab(tab.label());
            update_settings_a11y(settings, tab.label());
        })),
    }
}

fn apply_label(target: &NotchTarget, label: &str, cx: &mut App) {
    // An empty field keeps the previous label: a zero-width pill has no
    // plausible meaning and the user may still be mid-edit.
    if label.is_empty() {
        return;
    }
    target.strip.update(cx, |strip, cx| {
        strip.set_label(label.to_string(), cx);
    });
}

fn apply_settings(target: &NotchTarget, settings: &Settings, label: Option<&str>, cx: &mut App) {
    NOTCH_MODE.store(mode_code(settings.notch_mode), Ordering::SeqCst);
    NOTCH_CORNERS.store(settings.corners_enabled, Ordering::SeqCst);
    NOTCH_SCALE.store((settings.scale as f32).to_bits(), Ordering::SeqCst);
    target.strip.update(cx, |strip, cx| {
        strip.set_mode(settings.notch_mode, cx);
        strip.set_opacity(settings.theme_opacity as f32, cx);
        strip.set_corners_enabled(settings.corners_enabled, cx);
        strip.set_scale(settings.scale as f32, cx);
        // An empty field keeps the previous label: a zero-width pill has no
        // plausible meaning and the user may still be mid-edit.
        if let Some(label) = label.filter(|label| !label.is_empty()) {
            strip.set_label(label.to_string(), cx);
        }
    });
    reanchor_notch(target.hwnd);
}

fn mode_code(mode: NotchMode) -> u8 {
    match mode {
        NotchMode::Fixed => 0,
        NotchMode::Smart => 1,
        NotchMode::Peek => 2,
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
            Control::Action { .. } | Control::Readout { .. } | Control::Deferred { .. } => None,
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
    hwnd: window::NotchHandle,
    target: NotchTarget,
    shared: SharedSettings,
    path: Option<PathBuf>,
) {
    cx.spawn(async move |cx| loop {
        // Park until something actually needs the action loop.
        //
        // This used to be a 100 ms timer, so an idle desktop paid ten wakeups a
        // second plus a `DwmGetWindowAttribute` fullscreen probe on each one
        // (P7 idle-CPU finding). Every producer now signals `wake` instead. A
        // visible HUD is the only thing with a deadline nobody else reports, so
        // only that state keeps a timer, and it ticks a second at a time.
        let hud_visible = HUD_RUNTIME.with(|slot| slot.borrow().lifecycle.is_visible());
        // A second timer exists only for the two states with a deadline nobody
        // else reports: a visible HUD's 60 s teardown, and an open drawer whose
        // status, media, pet, and timer panels tick once a second.
        let panel_ticking = PANEL_EXPANDED.load(Ordering::SeqCst);
        if hud_visible || panel_ticking {
            cx.background_executor()
                .timer(Duration::from_millis(1_000))
                .await;
            crate::platform::wake::take();
        } else {
            crate::platform::wake::wait().await;
        }

        let mut quit = false;
        while let Some(command) = tray::take_command() {
            match command {
                tray::TrayCommand::OpenSettings => {
                    crate::mark("tray_open_settings_ms");
                    let opened = cx.update(|cx| {
                        open_settings(cx, target.clone(), shared.clone(), path.clone())
                    });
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

        for event in hooks::take_events() {
            match event {
                hooks::HostEvent::TaskbarCreated => {
                    crate::mark("taskbar_created_ms");
                    // Explorer dropped every notification icon; rebuild ours.
                    if let Err(err) = tray::reinstall() {
                        eprintln!("tray icon reinstall failed: {err}");
                    }
                    reanchor_notch(hwnd);
                }
                hooks::HostEvent::DisplayChanged => {
                    crate::mark("display_changed_ms");
                    reanchor_notch(hwnd);
                }
            }
        }

        if window::take_dpi_changed() {
            crate::mark("dpi_changed_ms");
            reanchor_notch(hwnd);
        }

        if single_instance::take_reveal() {
            if let Err(err) = window::reveal(hwnd) {
                eprintln!("reveal failed: {err}");
            }
        }

        // Every service producer parked this loop; this is where its work
        // becomes a paint.
        if let Err(err) = cx.update(pump_live) {
            eprintln!("action pump stopped: {err}");
        }

        // Idle HUD teardown. A no-op while no HUD window exists.
        let action =
            HUD_RUNTIME.with(|slot| slot.borrow_mut().lifecycle.tick(crate::elapsed_ms() as u64));
        if matches!(action, HudAction::DestroyWindow) {
            let _ = cx.update(destroy_hud);
        }
        // Suppression only matters while a HUD window exists: the probe is a
        // `DwmGetWindowAttribute` round trip plus monitor lookups, so it must
        // never run on an idle wake.
        if !CAPTURE_MODE.load(Ordering::SeqCst)
            && HUD_RUNTIME.with(|slot| slot.borrow().lifecycle.is_visible())
            && sysinfo::is_foreground_fullscreen()
        {
            let _ = cx.update(destroy_hud);
        }

        if quit {
            let _ = cx.update(|cx| cx.quit());
            break;
        }
    })
    .detach();
}

fn physical_bounds(bounds: &Bounds<Pixels>) -> Rect {
    Rect::new(
        f32::from(bounds.origin.x),
        f32::from(bounds.origin.y),
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
    )
}

/// Solves the drawer-sized notch frame against the monitor's current work area
/// and scale. `fallback` covers the first call, before the HWND has a monitor.
///
/// The frame never changes size: the window is drawer-sized for the life of the
/// process, and only its region switches between the pill and pill-plus-drawer.
fn solve_drawer_notch(hwnd: window::NotchHandle, fallback: Option<Rect>) -> Option<NotchLayout> {
    let work_area = window::work_area(hwnd).or(fallback)?;
    Some(NotchLayout::solve_drawer(
        work_area,
        ContentExtent {
            w: EXPANDED_W,
            h: EXPANDED_H,
        },
        window::window_scale(hwnd),
        HostSurface::from_marker("mydockfinder"),
    ))
}

/// Re-solves the notch geometry against the monitor's current work area and
/// scale, moves the HWND, and republishes the hit map. The strip does not read
/// layout state, so this is the whole response to a display, Explorer, or mode
/// change.
fn reanchor_notch(hwnd: window::NotchHandle) {
    let Some(layout) = solve_drawer_notch(hwnd, None) else {
        return;
    };
    if let Err(err) = window::place(hwnd, layout.frame) {
        eprintln!("re-place failed: {err}");
    }
    publish_region(hwnd, &layout, PANEL_EXPANDED.load(Ordering::SeqCst));
}

/// Publishes the clickable surface: the pill alone while collapsed, the pill
/// plus the drawer body while open. Nothing is moved or resized here, so an
/// expand costs one `SetWindowRgn`.
fn publish_region(hwnd: window::NotchHandle, layout: &NotchLayout, expanded: bool) {
    let hit = if expanded {
        layout.hit.clone()
    } else {
        notch_hit(
            layout,
            NOTCH_CORNERS.load(Ordering::SeqCst),
            window::window_scale(hwnd),
        )
    };
    window::publish_hit(hit);
}

/// The painted pill silhouette, as the rect union the Win32 window region
/// needs. A plain rectangle would make DWM paint the pill's rounded top
/// corners square, so the top arcs are approximated in 1 px bands. The bottom
/// stays full width: only the top corners ever round.
fn notch_hit(layout: &NotchLayout, corners_enabled: bool, scale: f32) -> HitMap {
    let pill = layout.pill;
    let scale = if scale.is_finite() { scale } else { 1.0 };
    let radius = if corners_enabled {
        (layout.radius * scale).clamp(0.0, pill.h * 0.5)
    } else {
        0.0
    };
    if radius < 0.5 {
        return HitMap::new(vec![pill], MAX_HOVER_SEAM_PX);
    }

    let mut rects = Vec::with_capacity(radius.ceil() as usize + 1);
    let mut y = 0.0f32;
    while y < radius {
        let h = (radius - y).min(1.0);
        // Sample the arc at the band's centre, so the region edge sits on the
        // same curve the shader antialiases.
        let dy = radius - (y + h * 0.5);
        let inset = radius - (radius * radius - dy * dy).max(0.0).sqrt();
        rects.push(Rect::new(
            pill.x + inset,
            pill.y + y,
            (pill.w - 2.0 * inset).max(0.0),
            h,
        ));
        y += h;
    }
    if pill.h > radius {
        rects.push(Rect::new(pill.x, pill.y + radius, pill.w, pill.h - radius));
    }
    HitMap::new(rects, MAX_HOVER_SEAM_PX)
}

// MARK: Runtime wiring

/// `bloom-notch-last-panel` is a 3.11 key with two values, so only the two
/// panels that existed then round-trip. The timer is the Overview panel; every
/// other tab remembers as Quotas rather than inventing a key 3.11 cannot read.
fn panel_tab_for(kind: PanelKind) -> Option<NotchPanelTab> {
    match kind {
        PanelKind::Quotas => Some(NotchPanelTab::Quotas),
        PanelKind::Timer => Some(NotchPanelTab::Overview),
    }
}

fn panel_kind_for(tab: NotchPanelTab) -> PanelKind {
    match tab {
        NotchPanelTab::Overview => PanelKind::Timer,
        _ => PanelKind::Quotas,
    }
}

fn tab_code(tab: NotchPanelTab) -> isize {
    match tab {
        NotchPanelTab::Quotas => 0,
        NotchPanelTab::Music => 1,
        NotchPanelTab::Overview => 2,
        NotchPanelTab::Status => 3,
        NotchPanelTab::Pet => 4,
    }
}

fn tab_from_code(code: isize) -> NotchPanelTab {
    match code {
        1 => NotchPanelTab::Music,
        2 => NotchPanelTab::Overview,
        3 => NotchPanelTab::Status,
        4 => NotchPanelTab::Pet,
        _ => NotchPanelTab::Quotas,
    }
}

/// Collapsed keeps the pill's painted silhouette; expanded publishes the pill
/// plus the drawer body, so a click inside the open drawer lands and a click
/// beside it still reaches the desktop. The window is never activated, moved,
/// or resized, so the pill cannot jump when the drawer opens.
fn resize_notch(hwnd: window::NotchHandle, expanded: bool) {
    let Some(layout) = solve_drawer_notch(hwnd, None) else {
        return;
    };
    if CAPTURE_MODE.load(Ordering::SeqCst) {
        println!(
            "notch_frame expanded={expanded} x={:.1} y={:.1} w={:.1} h={:.1} scale={}",
            layout.frame.x,
            layout.frame.y,
            layout.frame.w,
            layout.frame.h,
            window::window_scale(hwnd)
        );
    }
    publish_region(hwnd, &layout, expanded);
}

/// Remembers the tab in memory only. `Save` is the only writer of the file, so a
/// tab click never rewrites settings behind the Settings window.
fn record_last_panel(tab: NotchPanelTab) {
    if let Some(shared) = SHARED_SETTINGS.get() {
        if let Ok(mut settings) = shared.lock() {
            settings.notch_last_panel = Some(panel_kind_for(tab));
        }
    }
}

/// A tab switch asks for the data that tab paints right now, instead of waiting
/// for the next unrelated wake.
fn refresh_tab(tab: NotchPanelTab, cx: &mut App) {
    if tab == NotchPanelTab::Quotas {
        if let Some(commands) = QUOTA_COMMANDS.get() {
            let _ = commands.send(quota::ServiceCommand::refresh(None));
        }
    }
    refresh_panes(cx);
}

/// Starts loopback capture when the Music tab opens and stops it the moment the
/// tab closes or the drawer collapses. A closed drawer must not run an FFT.
fn sync_panel_audio(enabled: bool) {
    let running = PANEL_AUDIO.with(|slot| slot.borrow().is_some());
    if enabled && !running {
        let (sender, frames) = flume::unbounded();
        let capture = audio::start_loopback_capture(Box::new(move |bins| {
            let _ = sender.send(bins);
            crate::platform::wake::wake();
        }));
        PANEL_AUDIO.with(|slot| *slot.borrow_mut() = Some(capture));
        RUNTIME.with(|slot| {
            if let Some(runtime) = slot.borrow_mut().as_mut() {
                runtime.audio_frames = Some(frames);
            }
        });
    } else if !enabled && running {
        PANEL_AUDIO.with(|slot| {
            slot.borrow_mut().take();
        });
        RUNTIME.with(|slot| {
            if let Some(runtime) = slot.borrow_mut().as_mut() {
                runtime.audio_frames = None;
            }
        });
    }
}

/// Hands one shelf item to Explorer's drag loop.
fn start_shelf_drag_out(id: u64) {
    let path = SHELF_PATHS.with(|slot| {
        slot.borrow()
            .iter()
            .find(|(item, _)| *item == id)
            .map(|(_, path)| path.clone())
    });
    let Some(path) = path else {
        return;
    };
    if let Err(err) = ole::start_single_file_drag_out(path) {
        eprintln!("drag out failed: {err}");
    }
}

fn remember_shelf_path(id: Option<u64>, path: &str) {
    let Some(id) = id else {
        return;
    };
    SHELF_PATHS.with(|slot| {
        let mut paths = slot.borrow_mut();
        paths.retain(|(other, _)| *other != id);
        paths.push((id, path.to_string()));
    });
}

/// Drains every service channel and repaints what changed. Runs on the UI thread
/// from the parked action loop, so the drawer's lazy tick and the helper's
/// snapshot land in the same frame.
fn pump_live(cx: &mut App) {
    if PENDING_RESIZE.swap(false, Ordering::SeqCst) {
        apply_notch_size(cx);
    }
    pump_quota(cx);
    pump_settings(cx);
    pump_drops(cx);
    pump_hud(cx);
    pump_audio(cx);
    if PANEL_EXPANDED.load(Ordering::SeqCst) {
        refresh_panes(cx);
    }
}

/// Grow or shrink the notch surface, then re-place and re-region it.
///
/// `Window::resize` is what makes the drawer's 460x520 body actually lay out:
/// moving the HWND alone leaves GPUI painting into the old 360x48 surface, and
/// the drawer would be clipped to the pill.
fn apply_notch_size(cx: &mut App) {
    let expanded = PANEL_EXPANDED.load(Ordering::SeqCst);
    let Some(hwnd) = NOTCH_HANDLE.with(|handle| handle.get()) else {
        return;
    };
    // The window surface is drawer-sized from the start, so this is only the
    // region change: no resize, no move, and no re-layout on expand.
    resize_notch(hwnd, expanded);
    let _ = cx;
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
    let Some(strip) = STRIP.get().cloned() else {
        return;
    };
    let utc_offset = clock::local_utc_offset_secs();
    while let Ok(event) = receiver.try_recv() {
        match event {
            QuotaEvent::Snapshot(snapshot) => {
                strip.update(cx, |strip, cx| {
                    strip.set_quota_snapshot(snapshot, utc_offset, cx)
                });
            }
            QuotaEvent::Degraded(reason) => {
                // One line per death: a helper that keeps failing would
                // otherwise flood stderr with the same restart reason.
                let first = RUNTIME.with(|slot| {
                    slot.borrow_mut()
                        .as_mut()
                        .map(|rt| std::mem::replace(&mut rt.degraded_logged, true))
                        .unwrap_or(false)
                });
                if !first {
                    eprintln!("quota: {reason}");
                }
            }
        }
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
        if let Some(strip) = STRIP.get().cloned() {
            if let Some(hwnd) = NOTCH_HANDLE.with(|handle| handle.get()) {
                let target = NotchTarget { hwnd, strip };
                apply_settings(&target, &settings, None, cx);
            }
        }
        if let Some(id) = SETTINGS_WINDOW.lock().ok().and_then(|slot| *slot) {
            let handle = WindowHandle::<SettingsWindow>::new(WindowId::from(id));
            let _ = handle.update(cx, |view, _window, cx| {
                view.set_settings(settings.clone(), cx)
            });
        }
        // Keep the active tab: an external reload must not yank a reader back
        // to General in the accessibility tree.
        update_settings_a11y(&settings, active_tab());
        sync_panel_audio(
            PANEL_EXPANDED.load(Ordering::SeqCst)
                && tab_from_code(PANEL_TAB.load(Ordering::SeqCst)) == NotchPanelTab::Music,
        );
    }
}

fn pump_drops(cx: &mut App) {
    let events = RUNTIME.with(|slot| slot.borrow().as_ref().and_then(|rt| rt.ole_events.clone()));
    let Some(events) = events else {
        return;
    };
    while let Ok(event) = events.try_recv() {
        let OleDropEvent::Drop(payload) = event else {
            continue;
        };
        let Some(strip) = STRIP.get().cloned() else {
            return;
        };
        let mut added = 0usize;
        match payload {
            OlePayload::Files(paths) => {
                for path in paths {
                    let id = strip.update(cx, |strip, cx| {
                        strip.overview_panel().and_then(|panel| {
                            panel.update(cx, |panel, cx| panel.add_shelf_path(&path, cx))
                        })
                    });
                    if id.is_some() {
                        remember_shelf_path(id, &path);
                        added += 1;
                    }
                }
            }
            OlePayload::Text(text) => {
                let id = strip.update(cx, |strip, cx| {
                    strip.overview_panel().and_then(|panel| {
                        panel.update(cx, |panel, cx| panel.add_shelf_text(&text, cx))
                    })
                });
                if id.is_some() {
                    added += 1;
                }
            }
        }
        if added == 0 {
            continue;
        }
        // A drop lands where the user can see it: the overview shelf.
        strip.update(cx, |strip, cx| {
            strip.set_active_tab(NotchPanelTab::Overview, cx);
            if !strip.is_expanded() {
                strip.set_expanded(true, cx);
            }
        });
        PANEL_TAB.store(tab_code(NotchPanelTab::Overview), Ordering::SeqCst);
    }
}

fn pump_hud(cx: &mut App) {
    let events = RUNTIME.with(|slot| slot.borrow().as_ref().and_then(|rt| rt.hud_events.clone()));
    let Some(events) = events else {
        return;
    };
    let settings = SHARED_SETTINGS
        .get()
        .and_then(|shared| shared.lock().ok().map(|settings| settings.clone()))
        .unwrap_or_default();
    let Some(notch) = NOTCH_HANDLE.with(|handle| handle.get()) else {
        return;
    };
    while let Ok(trigger) = events.try_recv() {
        let kind = match trigger {
            HudTrigger::Volume if settings.volume_overlay_enabled => {
                let (percent, muted) = audio::read_master_volume().unwrap_or((0, false));
                HudKind::Volume { percent, muted }
            }
            HudTrigger::Brightness if settings.brightness_overlay_enabled => {
                let percent = brightness::read_primary_brightness()
                    .map(|reading| reading.percent)
                    .unwrap_or(0);
                HudKind::Brightness { percent }
            }
            // The setting is off: the key still changes the system value, but
            // Bloom is not allowed to paint an overlay for it.
            _ => continue,
        };
        let fullscreen = sysinfo::is_foreground_fullscreen();
        if let Err(err) = show_hud(cx, notch, kind, fullscreen) {
            eprintln!("hud: {err}");
        }
    }
}

fn pump_audio(cx: &mut App) {
    let frames = RUNTIME.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|rt| rt.audio_frames.clone())
    });
    let Some(frames) = frames else {
        return;
    };
    let mut latest = None;
    while let Ok(bins) = frames.try_recv() {
        latest = Some(bins);
    }
    let Some(bins) = latest else {
        return;
    };
    RUNTIME.with(|slot| {
        if let Some(runtime) = slot.borrow_mut().as_mut() {
            runtime.bars = bins;
        }
    });
    refresh_music(cx);
}

/// Paints whatever the open tab shows. Called from the one-second lazy tick and
/// from a tab switch, never while the drawer is closed.
fn refresh_panes(cx: &mut App) {
    match tab_from_code(PANEL_TAB.load(Ordering::SeqCst)) {
        NotchPanelTab::Music => refresh_music(cx),
        NotchPanelTab::Overview => refresh_overview(cx),
        NotchPanelTab::Status => refresh_status(cx),
        NotchPanelTab::Pet => refresh_pet(cx),
        NotchPanelTab::Quotas => {}
    }
}

fn refresh_music(cx: &mut App) {
    let Some(strip) = STRIP.get().cloned() else {
        return;
    };
    let now = crate::elapsed_ms() as u64;
    let (bars, track) = RUNTIME.with(|slot| {
        let mut borrowed = slot.borrow_mut();
        let Some(runtime) = borrowed.as_mut() else {
            return (SmallVec::new(), None);
        };
        // One SMTC read per second at most: it is a blocking WinRT call on the
        // UI thread, and the panel does not paint faster than that.
        if now.saturating_sub(runtime.media_poll_ms) >= 900 {
            runtime.media_poll_ms = now;
            runtime.track = smtc::read_now_playing();
        }
        (runtime.bars.clone(), runtime.track.clone())
    });

    let snapshot = match track {
        Some(track) => MusicPanelSnapshot {
            title: track.title,
            artist: track.artist,
            album: track.album,
            source_label: track.source,
            playing: track.playing,
            position_ms: track.position_ms,
            duration_ms: track.duration_ms,
            bars,
            ..Default::default()
        },
        None => MusicPanelSnapshot {
            bars,
            ..Default::default()
        },
    };
    strip.update(cx, |strip, cx| {
        if let Some(panel) = strip.music_panel() {
            panel.update(cx, |panel, cx| panel.set_snapshot(snapshot, cx));
        }
    });
}

fn refresh_overview(cx: &mut App) {
    let Some(strip) = STRIP.get().cloned() else {
        return;
    };
    let now = crate::elapsed_ms() as u64;
    strip.update(cx, |strip, cx| {
        if let Some(panel) = strip.overview_panel() {
            panel.update(cx, |panel, cx| {
                panel.tick(now, cx);
                panel.set_host(HostSurface::from_marker("mydockfinder"), cx);
            });
        }
    });
}

fn refresh_status(cx: &mut App) {
    let Some(strip) = STRIP.get().cloned() else {
        return;
    };
    let settings = SHARED_SETTINGS
        .get()
        .and_then(|shared| shared.lock().ok().map(|settings| settings.clone()))
        .unwrap_or_default();
    let threshold = settings.low_battery_threshold.min(u8::MAX as u32) as u8;
    let power = power::read_power(threshold);
    let memory = sysinfo::read_memory();
    let (cpu_percent, net_rate) = RUNTIME.with(|slot| {
        let mut borrowed = slot.borrow_mut();
        let Some(runtime) = borrowed.as_mut() else {
            return (None, None);
        };
        let cpu_now = sysinfo::read_cpu_times();
        let cpu_percent = match (runtime.cpu, cpu_now) {
            (Some(previous), Some(current)) => Some(sysinfo::cpu_percent(previous, current)),
            _ => None,
        };
        runtime.cpu = cpu_now;
        let net_now = sysinfo::read_net_counters();
        let net_rate = match (runtime.net, net_now) {
            (Some(previous), Some(current)) => {
                sysinfo::net_rate(previous, current, crate::elapsed_ms() as u64)
            }
            _ => None,
        };
        runtime.net = net_now;
        (cpu_percent, net_rate)
    });
    let snapshot = StatusSnapshot {
        cpu_percent,
        memory_percent: memory.map(|reading| reading.percent),
        memory_text: memory.map(|reading| {
            format!(
                "{:.1} / {:.1} GB",
                reading.used_bytes as f64 / 1_073_741_824.0,
                reading.total_bytes as f64 / 1_073_741_824.0
            )
        }),
        disk_text: None,
        net_text: net_rate.map(|rate| {
            format!(
                "{} / {} pkt/s",
                rate.received_per_second, rate.sent_per_second
            )
        }),
        battery_percent: power.percent,
        on_battery: power.on_battery,
        charging: power.charging,
        low_battery: power.low_battery,
        brightness_percent: brightness::read_primary_brightness().map(|reading| reading.percent),
        presentation_privacy: settings.presentation_enabled,
    };
    strip.update(cx, |strip, cx| {
        if let Some(panel) = strip.status_panel() {
            panel.update(cx, |panel, cx| panel.set_snapshot(snapshot, cx));
        }
    });
}

fn refresh_pet(cx: &mut App) {
    let Some(strip) = STRIP.get().cloned() else {
        return;
    };
    let now = crate::elapsed_ms() as u64;
    let slots: Vec<PetSlotState> = sysinfo::read_pet_state(now)
        .into_iter()
        .map(|(agent, state)| PetSlotState {
            agent,
            docked: state.docked,
            drop_hot: state.drop_hot,
            ring_pop: state.ring_pop,
        })
        .collect();
    let snapshot = PetDockSnapshot::from_agents(slots);
    strip.update(cx, |strip, cx| {
        if let Some(panel) = strip.pet_panel() {
            panel.update(cx, |panel, cx| panel.set_snapshot(snapshot, cx));
        }
    });
}

// MARK: On-demand HUD

const HUD_VIEW_W: f32 = 244.0;
const HUD_VIEW_H: f32 = 140.0;

/// Creates or updates the on-demand HUD. A fullscreen foreground suppresses it
/// immediately; otherwise the window is a no-activate popup above the notch,
/// managed by `HudLifecycle` so it dies 60 s after the last event.
fn show_hud(
    cx: &mut App,
    notch: window::NotchHandle,
    kind: HudKind,
    fullscreen: bool,
) -> anyhow::Result<shot::Target> {
    let decision = HudZOrderDecision::rule();
    if !decision.should_show(fullscreen) {
        destroy_hud(cx);
        anyhow::bail!("hud suppressed while fullscreen");
    }

    let now = crate::elapsed_ms() as u64;
    HUD_RUNTIME.with(|slot| {
        slot.borrow_mut()
            .lifecycle
            .on_event(kind.clone(), now, fullscreen);
    });
    // The action loop parks with no timer while no HUD is visible, so a new
    // event has to tell it that a 60 s teardown deadline now exists.
    crate::platform::wake::wake();

    if let Some(handle) = HUD_RUNTIME.with(|slot| slot.borrow().handle) {
        let target = handle
            .update(cx, |view, window, cx| {
                view.set_kind(kind.clone(), cx);
                let mut stack = ZOrderStack::new();
                stack.register_notch(notch);
                if let Some(hud) = window::window_hwnd(window) {
                    stack.register_hud(hud);
                    let _ = stack.raise_hud();
                }
                shot::Target::of(window)
            })
            .ok()
            .flatten();
        if let Some(target) = target {
            return Ok(target);
        }
        destroy_hud(cx);
    }

    let display = cx
        .primary_display()
        .ok_or_else(|| anyhow::anyhow!("no primary display"))?;
    let bounds = display.bounds();
    let window_bounds = Bounds {
        origin: point(
            bounds.origin.x + (bounds.size.width - px(HUD_VIEW_W)) / 2.0,
            bounds.origin.y + px(96.0),
        ),
        size: size(px(HUD_VIEW_W), px(HUD_VIEW_H)),
    };
    let view = cx.new(|_cx| HudView::new(kind));
    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(window_bounds)),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |_window, _cx| view,
    )?;

    let target = handle
        .update(cx, |_view, window, _cx| {
            let _ = window::adopt(window, AdoptOptions::default());
            // The HUD is not the primary window: `publish_hit`, `place`, and
            // `reveal` must keep resolving to the notch.
            window::set_primary(notch);
            let mut stack = ZOrderStack::new();
            stack.register_notch(notch);
            if let Some(hud) = window::window_hwnd(window) {
                stack.register_hud(hud);
                let _ = stack.raise_hud();
            }
            shot::Target::of(window)
        })
        .ok()
        .flatten()
        .ok_or_else(|| anyhow::anyhow!("hud window exposed no HWND"))?;

    HUD_RUNTIME.with(|slot| slot.borrow_mut().handle = Some(handle));
    Ok(target)
}

fn destroy_hud(cx: &mut App) {
    let handle = HUD_RUNTIME.with(|slot| slot.borrow_mut().handle.take());
    if let Some(handle) = handle {
        let _ = handle.update(cx, |_view, window, _cx| window.remove_window());
    }
    HUD_RUNTIME.with(|slot| {
        let _ = slot.borrow_mut().lifecycle.tick(u64::MAX);
    });
}

// MARK: Quota data

fn load_snapshot_for(fixture: Option<&Path>, cache: &Path) -> Option<QuotaSnapshot> {
    if let Some(path) = fixture {
        return quota::load_cached_snapshot(path);
    }
    quota::load_cached_snapshot(cache)
}

fn initial_quota_state(fixture: Option<&Path>, cache: &Path) -> QuotaPanelState {
    let mut state = QuotaPanelState::waiting_roster();
    if let Some(snapshot) = load_snapshot_for(fixture, cache) {
        state.replace(&snapshot);
    }
    state
}

/// Fixture timestamps are historical; countdowns only make sense against a
/// clock a little after the newest observation.
fn quota_now(state: &QuotaPanelState) -> QuotaInstant {
    state
        .agents
        .iter()
        .filter_map(|agent| agent.observed_instant())
        .max()
        .map(|at| QuotaInstant::from_unix(at.unix + 120))
        .unwrap_or(QuotaInstant::from_unix(0))
}

fn open_quotas_preview(cx: &mut App, state: QuotaPanelState) -> anyhow::Result<shot::Target> {
    let now = quota_now(&state);
    let panel = cx.new(|_cx| QuotasPanel::new(state, now));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(80.0), px(80.0)),
            size: size(px(420.0), px(640.0)),
        })),
        titlebar: Some(TitlebarOptions {
            title: Some(SharedString::from("Bloom Quotas")),
            ..Default::default()
        }),
        kind: WindowKind::Normal,
        focus: false,
        show: true,
        is_resizable: false,
        ..Default::default()
    };
    let handle = cx.open_window(options, move |_window, _cx| panel)?;
    handle
        .update(cx, |_view, window, _cx| shot::Target::of(window))
        .ok()
        .flatten()
        .ok_or_else(|| anyhow::anyhow!("quota preview window exposed no HWND"))
}

// MARK: P6 verification flags

async fn run_shot_all(
    cx: &mut gpui::AsyncApp,
    dir: PathBuf,
    target: NotchTarget,
    notch: window::NotchHandle,
    shared: SharedSettings,
    path: Option<PathBuf>,
    quota_state: QuotaPanelState,
) {
    let _ = std::fs::create_dir_all(&dir);
    cx.background_executor()
        .timer(Duration::from_millis(400))
        .await;

    let pill = dir.join("pill-100.png");
    report_capture(
        "--shot-all",
        Some(shot::capture_area(
            notch,
            shot::resting_pill_area(notch),
            &pill,
        )),
    );

    // The mounted drawer, expanded on the real notch window: the operator sees
    // the same five tabs and eleven agents a click produces, not a mock.
    let expanded = cx.update(|cx| {
        STRIP.get().cloned().map(|strip| {
            strip.update(cx, |strip, cx| {
                strip.set_active_tab(NotchPanelTab::Quotas, cx);
                strip.set_expanded(true, cx);
            });
        })
    });
    if expanded.ok().flatten().is_some() {
        cx.background_executor()
            .timer(Duration::from_millis(500))
            .await;
        let expanded_path = dir.join("expanded-quotas.png");
        report_capture(
            "--shot-all",
            Some(shot::capture_hwnd(notch, &expanded_path)),
        );
        let _ = cx.update(|cx| {
            if let Some(strip) = STRIP.get().cloned() {
                strip.update(cx, |strip, cx| strip.set_expanded(false, cx));
            }
        });
        cx.background_executor()
            .timer(Duration::from_millis(200))
            .await;
    } else {
        eprintln!("--shot-all expanded capture skipped: the strip is not mounted");
        SHOT_FAILED.store(true, Ordering::SeqCst);
    }

    match cx.update(|cx| {
        show_hud(
            cx,
            notch,
            HudKind::Volume {
                percent: 64,
                muted: false,
            },
            false,
        )
    }) {
        Ok(Ok(hud)) => {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let hud_path = dir.join("hud.png");
            report_capture("--shot-all", Some(shot::capture_target(hud, &hud_path)));
            let _ = cx.update(destroy_hud);
        }
        Ok(Err(err)) | Err(err) => {
            eprintln!("--shot-all hud failed: {err}");
            SHOT_FAILED.store(true, Ordering::SeqCst);
        }
    }

    match cx.update(|cx| open_settings(cx, target, shared, path)) {
        Ok(Ok(())) => {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let settings_path = dir.join("settings-general.png");
            let captured = cx.update(|cx| {
                settings_target(cx).map(|target| shot::capture_target(target, &settings_path))
            });
            report_capture("--shot-all", captured.ok().flatten());
            let _ = cx.update(close_settings);
        }
        Ok(Err(err)) | Err(err) => {
            eprintln!("--shot-all settings failed: {err}");
            SHOT_FAILED.store(true, Ordering::SeqCst);
        }
    }

    match cx.update(|cx| open_quotas_preview(cx, quota_state)) {
        Ok(Ok(preview)) => {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let quotas_path = dir.join("quotas.png");
            report_capture(
                "--shot-all",
                Some(shot::capture_target(preview, &quotas_path)),
            );
        }
        Ok(Err(err)) | Err(err) => {
            eprintln!("--shot-all quotas failed: {err}");
            SHOT_FAILED.store(true, Ordering::SeqCst);
        }
    }

    let _ = cx.update(|cx| cx.quit());
}

async fn run_live_quota_probe(cx: &mut gpui::AsyncApp, strip: Option<Entity<NotchStrip>>) {
    let mut waited = 0u32;
    let mut snapshot = (0usize, 0usize, Vec::new());
    while waited <= 30_000 {
        snapshot = cx
            .update(|cx| {
                strip.as_ref().map_or((0, 0, Vec::new()), |strip| {
                    let strip = strip.read(cx);
                    (
                        strip.agent_count(),
                        strip.ready_agent_count(),
                        strip.agent_ids().into_iter().map(str::to_string).collect(),
                    )
                })
            })
            .unwrap_or((0, 0, Vec::new()));
        // A roster alone is the helper's `hello` snapshot; a reading is proof a
        // real agent answered through the live session.
        if snapshot.1 > 0 {
            break;
        }
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
        waited += 100;
    }

    println!("live_quota_wait_ms={waited}");
    println!("live_quota_ms={:.2}", crate::elapsed_ms());
    println!("live_quota_agents={}", snapshot.0);
    println!("live_quota_readings={}", snapshot.1);
    println!("live_quota_ids={}", snapshot.2.join(","));
    let _ = cx.update(|cx| cx.quit());
}

async fn run_hud_bench(cx: &mut gpui::AsyncApp, notch: window::NotchHandle) {
    let volume = |percent: u8| HudKind::Volume {
        percent,
        muted: false,
    };

    // Warm-up: driver-side allocations and the first shader compile land in the
    // baseline, not in run 1. Three cycles is what the compositor needs before
    // its buffers stop growing.
    for _ in 0..3 {
        if flatten(cx.update(|cx| show_hud(cx, notch, volume(40), false))).is_err() {
            println!("hud_show_ms_run_1=open_failed");
            let _ = cx.update(|cx| cx.quit());
            return;
        }
        cx.background_executor()
            .timer(Duration::from_millis(150))
            .await;
        let _ = cx.update(destroy_hud);
        cx.background_executor()
            .timer(Duration::from_millis(200))
            .await;
    }
    cx.background_executor()
        .timer(Duration::from_millis(2_500))
        .await;

    // The wrapper samples Private WS, handle count, and the foreground HWND at
    // these markers; App.rs cannot name Win32.
    println!("hud_probe_before");
    cx.background_executor()
        .timer(Duration::from_millis(1_200))
        .await;

    let mut runs: Vec<f64> = Vec::new();
    for run in 1..=10u8 {
        arm_hud_paint();
        let opened = flatten(cx.update(|cx| show_hud(cx, notch, volume(40 + run * 3), false)));
        if let Err(err) = opened {
            println!("hud_show_ms_run_{run}=open_failed");
            eprintln!("--bench-hud: {err}");
            break;
        }

        let mut waited_ms = 0u32;
        let mut measured = None;
        while waited_ms <= 2_000 {
            if let Some(ms) = take_hud_paint_ms() {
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
                println!("hud_show_ms_run_{run}={ms:.2}");
                runs.push(ms);
            }
            None => println!("hud_show_ms_run_{run}=timeout"),
        }

        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
        let _ = cx.update(destroy_hud);
        cx.background_executor()
            .timer(Duration::from_millis(120))
            .await;
    }

    if !runs.is_empty() {
        let mut sorted = runs.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let p50 = sorted[sorted.len() / 2];
        let p95 = sorted[((sorted.len() as f64 * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(sorted.len() - 1)];
        let max = *sorted.last().expect("non-empty");
        println!("hud_show_ms_p50={p50:.2}");
        println!("hud_show_ms_p95={p95:.2}");
        println!("hud_show_ms_max={max:.2}");
    }

    // Hold one HUD open so the wrapper can prove the foreground never moved.
    let _ = cx.update(|cx| show_hud(cx, notch, HudKind::Brightness { percent: 70 }, false));
    println!("hud_probe_during_open");
    cx.background_executor()
        .timer(Duration::from_millis(1_000))
        .await;
    let _ = cx.update(destroy_hud);

    println!("hud_probe_after");
    cx.background_executor()
        .timer(Duration::from_millis(3_000))
        .await;

    println!(
        "fullscreen_suppressed={}",
        !HudZOrderDecision::rule().should_show(true)
    );
    let _ = cx.update(|cx| cx.quit());
}

async fn run_tabs_bench(
    cx: &mut gpui::AsyncApp,
    target: NotchTarget,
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

    let tabs = [
        SettingsTab::General,
        SettingsTab::Appearance,
        SettingsTab::Notch,
        SettingsTab::Overlays,
        SettingsTab::About,
    ];
    let mut runs: Vec<f64> = Vec::new();

    for run in 0..10usize {
        let tab = tabs[(run + 1) % tabs.len()];
        arm_tab_paint();
        let switched = cx.update(|cx| {
            let id = SETTINGS_WINDOW.lock().ok().and_then(|slot| *slot);
            let Some(id) = id else {
                return false;
            };
            let handle = WindowHandle::<SettingsWindow>::new(WindowId::from(id));
            handle
                .update(cx, |view, window, cx| view.switch_tab(tab, window, cx))
                .is_ok()
        });

        if !switched.unwrap_or(false) {
            println!("tab_switch_ms_run_{}=switch_failed", run + 1);
            continue;
        }

        let mut waited_ms = 0u32;
        let mut measured = None;
        while waited_ms <= 2_000 {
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
                println!("tab_switch_ms_run_{}={ms:.2}", run + 1);
                runs.push(ms);
            }
            None => println!("tab_switch_ms_run_{}=timeout", run + 1),
        }

        cx.background_executor()
            .timer(Duration::from_millis(40))
            .await;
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

    let _ = cx.update(|cx| cx.quit());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_reload_keeps_the_active_settings_tab_label() {
        // `pump_settings` refreshes the AccessKit tree on every external
        // settings edit. It must describe the tab the user is on, not General.
        set_active_tab(SettingsTab::Overlays.label());
        assert_eq!(active_tab(), "Overlays");

        set_active_tab(SettingsTab::About.label());
        assert_eq!(active_tab(), "About");

        // Reopening Settings starts on General again.
        set_active_tab(SettingsTab::General.label());
        assert_eq!(active_tab(), SettingsTab::General.label());
    }
}
