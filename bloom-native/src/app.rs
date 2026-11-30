//! Bloom entity, window wiring, and the action loop.
//!
//! This is the only place that constructs windows and entities. Views receive
//! snapshots; services and platform are reached through their typed entry
//! points, never from `ui/`.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    point, px, size, App, AppContext, Bounds, Entity, Pixels, SharedString, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowId, WindowKind, WindowOptions,
};

use crate::model::host::HostSurface;
use crate::model::layout::{HitMap, LayoutInput, NotchLayout, Rect, MAX_HOVER_SEAM_PX};
use crate::model::notch::{ContentExtent, NotchMode};
use crate::model::quota::{QuotaInstant, QuotaPanelState, QuotaSnapshot};
use crate::model::settings::Settings;
use crate::model::theme;
use crate::notify::NotifyBus;
use crate::platform::accessibility::{SettingsA11yHost, SettingsA11ySnapshot};
use crate::platform::settings_file;
use crate::platform::single_instance;
use crate::platform::window::{self, AdoptOptions, AdoptedWindow, ZOrderStack};
use crate::platform::{hooks, shot, sysinfo, tray};
use crate::services::quota;
use crate::ui::hud::{
    arm_hud_paint, take_hud_paint_ms, HudAction, HudKind, HudLifecycle, HudView, HudZOrderDecision,
};
use crate::ui::notch::panels::quotas::QuotasPanel;
use crate::ui::notch::strip::MaterialPreview;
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

/// The latest persisted settings. Every open window reads this, and every
/// typed edit writes it back, so a close and reopen never resurrects the
/// values the process booted with.
type SharedSettings = Arc<Mutex<Settings>>;

thread_local! {
    /// AccessKit adapter for the Settings HWND. It is not `Send`, so it lives
    /// on the thread that owns the window instead of a `static Mutex`.
    static SETTINGS_A11Y: RefCell<Option<SettingsA11yHost>> = const { RefCell::new(None) };
    static HUD_RUNTIME: RefCell<HudRuntime> = RefCell::new(HudRuntime::default());
}

#[derive(Default)]
struct HudRuntime {
    lifecycle: HudLifecycle,
    handle: Option<WindowHandle<HudView>>,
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
pub fn run(cx: &mut App, options: RunOptions) -> anyhow::Result<()> {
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
    let initial_quota = load_initial_quota(options.quota_fixture.as_deref());

    let display = cx
        .primary_display()
        .ok_or_else(|| anyhow::anyhow!("no primary display"))?;
    let display_bounds = display.bounds();
    let window_bounds = Bounds {
        origin: point(
            display_bounds.origin.x + (display_bounds.size.width - px(theme::NOTCH_FRAME_W)) / 2.0,
            display_bounds.origin.y,
        ),
        size: size(px(theme::NOTCH_FRAME_W), px(theme::NOTCH_FRAME_H)),
    };

    let strip = cx.new(|_cx| NotchStrip::new());
    let mode = settings.notch_mode;
    let opacity = settings.theme_opacity as f32;
    let corners = settings.corners_enabled;
    let scale = settings.scale as f32;
    strip.update(cx, move |strip, cx| {
        strip.set_mode(mode, cx);
        strip.set_opacity(opacity, cx);
        strip.set_corners_enabled(corners, cx);
        strip.set_scale(scale, cx);
        if let Some(quota) = initial_quota.as_deref() {
            strip.set_quota(quota.to_string(), cx);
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

    let adopted = handle.update(cx, |_strip, window, _cx| {
        window::adopt(window, AdoptOptions::default())
    })??;
    let notch_hwnd = adopted.hwnd;

    let layout = solve_notch(
        notch_hwnd,
        settings.notch_mode,
        Some(physical_bounds(&window_bounds)),
    )
    .ok_or_else(|| anyhow::anyhow!("no work area for the notch"))?;
    window::place(notch_hwnd, layout.frame)?;
    window::publish_hit(notch_hit(
        &layout,
        settings.corners_enabled,
        settings.scale as f32,
    ));
    shot::set_target(notch_hwnd);

    let mut z_order = ZOrderStack::new();
    z_order.register_notch(notch_hwnd);

    let _bloom = Bloom {
        strip: strip.clone(),
        layout,
        adopted,
        notify: NotifyBus::new(),
        z_order,
    };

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
        let target = target.clone();
        let shared = shared.clone();
        let path = settings_path.clone();
        let fixture_state = initial_quota_state(options.quota_fixture.as_deref());
        cx.spawn(async move |cx| {
            run_shot_all(cx, dir, target, notch_hwnd, shared, path, fixture_state).await
        })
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
    let snapshot =
        SettingsA11ySnapshot::from_settings(&a11y_settings, SettingsTab::General.label());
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

fn mode_from_code(code: u8) -> NotchMode {
    match code {
        1 => NotchMode::Smart,
        2 => NotchMode::Peek,
        _ => NotchMode::Fixed,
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
        if hud_visible {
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

        // Idle HUD teardown. A no-op while no HUD window exists.
        let action =
            HUD_RUNTIME.with(|slot| slot.borrow_mut().lifecycle.tick(crate::elapsed_ms() as u64));
        if matches!(action, HudAction::DestroyWindow) {
            let _ = cx.update(destroy_hud);
        }
        // Suppression only matters while a HUD window exists: the probe is a
        // `DwmGetWindowAttribute` round trip plus monitor lookups, so it must
        // never run on an idle wake.
        if HUD_RUNTIME.with(|slot| slot.borrow().lifecycle.is_visible())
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

/// Solves the notch geometry against the monitor's current work area and scale.
/// `fallback` covers the first call, before the HWND has a monitor to report.
fn solve_notch(
    hwnd: window::NotchHandle,
    mode: NotchMode,
    fallback: Option<Rect>,
) -> Option<NotchLayout> {
    let work_area = window::work_area(hwnd).or(fallback)?;
    Some(NotchLayout::solve(LayoutInput {
        work_area,
        mode,
        content: ContentExtent {
            w: theme::NOTCH_FRAME_W,
            h: theme::NOTCH_FRAME_H,
        },
        scale: window::window_scale(hwnd),
        host: HostSurface::from_marker("mydockfinder"),
    }))
}

/// Re-solves the notch geometry against the monitor's current work area and
/// scale, moves the HWND, and republishes the hit map. The strip does not read
/// layout state, so this is the whole response to a display, Explorer, or mode
/// change.
fn reanchor_notch(hwnd: window::NotchHandle) {
    let mode = mode_from_code(NOTCH_MODE.load(Ordering::SeqCst));
    let Some(layout) = solve_notch(hwnd, mode, None) else {
        return;
    };
    if let Err(err) = window::place(hwnd, layout.frame) {
        eprintln!("re-place failed: {err}");
    }
    window::publish_hit(notch_hit(
        &layout,
        NOTCH_CORNERS.load(Ordering::SeqCst),
        f32::from_bits(NOTCH_SCALE.load(Ordering::SeqCst)),
    ));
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

fn quota_cache_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|appdata| {
        PathBuf::from(appdata)
            .join("agent-quota")
            .join("quota-snapshot.json")
    })
}

fn load_snapshot_for(fixture: Option<&Path>) -> Option<QuotaSnapshot> {
    if let Some(path) = fixture {
        return quota::load_cached_snapshot(path);
    }
    let path = quota_cache_path()?;
    quota::load_cached_snapshot(&path)
}

fn load_initial_quota(fixture: Option<&Path>) -> Option<String> {
    let snapshot = load_snapshot_for(fixture)?;
    let busiest = snapshot
        .readings
        .iter()
        .filter_map(|agent| agent.used_percent())
        .fold(None, |acc: Option<f64>, value| {
            Some(acc.map_or(value, |current| current.max(value)))
        })?;
    Some(format!("{}%", busiest.round() as i64))
}

fn initial_quota_state(fixture: Option<&Path>) -> QuotaPanelState {
    let mut state = QuotaPanelState::waiting_roster();
    if let Some(snapshot) = load_snapshot_for(fixture) {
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
    report_capture("--shot-all", Some(shot::capture_hwnd(notch, &pill)));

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
