//! Bloom entity, window wiring, and the action loop.
//!
//! This is the only place that constructs windows and entities. Views receive
//! snapshots; services and platform are reached through their typed entry
//! points, never from `ui/`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use gpui::{
    point, px, size, App, AppContext, Bounds, Entity, Pixels, SharedString, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowId, WindowKind, WindowOptions,
};

use crate::model::host::HostSurface;
use crate::model::layout::{LayoutInput, NotchLayout, Rect};
use crate::model::notch::{ContentExtent, NotchMode};
use crate::model::settings::Settings;
use crate::model::theme;
use crate::notify::NotifyBus;
use crate::platform::settings_file;
use crate::platform::single_instance;
use crate::platform::window::{self, AdoptOptions, AdoptedWindow, ZOrderStack};
use crate::platform::{hooks, shot, tray};
use crate::ui::notch::strip::MaterialPreview;
use crate::ui::notch::NotchStrip;
use crate::ui::settings::window::{
    arm_first_paint, take_first_paint_ms, window_options as settings_window_options,
    NotchModeChoice, SettingsFormState, SettingsWindow, SettingsWindowCallbacks,
    ThemeOpacityChoice,
};
use crate::ui::text_field::TextField;

static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);
static SHOT_FAILED: AtomicBool = AtomicBool::new(false);
/// The notch mode every re-anchor reads. One value per process, set at startup
/// and again whenever Settings applies a change.
static NOTCH_MODE: AtomicU8 = AtomicU8::new(0);
/// Window id of the open Settings window, so a second request focuses the
/// existing one instead of stacking another.
static SETTINGS_WINDOW: Mutex<Option<u64>> = Mutex::new(None);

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
    strip.update(cx, |strip, cx| {
        strip.set_mode(settings.notch_mode, cx);
        strip.set_opacity(settings.theme_opacity as f32, cx);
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
    window::publish_hit(layout.hit.clone());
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
        settings.clone(),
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
        match open_settings(cx, target.clone(), settings.clone(), settings_path.clone()) {
            Ok(()) => {
                if let Some(settings_target) = settings_target(cx) {
                    println!("settings_hwnd={}", settings_target.value());
                }
            }
            Err(err) => eprintln!("--open-settings failed: {err}"),
        }
    }

    if let Some(dir) = options.shot_settings {
        match open_settings(cx, target.clone(), settings.clone(), settings_path.clone()) {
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
        cx.spawn(async move |cx| run_settings_bench(cx, target, settings, settings_path).await)
            .detach();
    }

    Ok(())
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
    settings: Settings,
    path: Option<PathBuf>,
) {
    let mut runs: Vec<f64> = Vec::new();

    for run in 1..=5 {
        arm_first_paint();
        let opened =
            cx.update(|cx| open_settings(cx, target.clone(), settings.clone(), path.clone()));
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
    settings: Settings,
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
    }

    let form = SettingsFormState {
        notch_label: target.strip.read(cx).label().to_string(),
        notch_mode: mode_choice(settings.notch_mode),
        theme_opacity: opacity_choice(settings.theme_opacity),
    };
    let callbacks = settings_callbacks(target, settings, path);
    let options = settings_window_options(cx);
    let handle = cx.open_window(options, move |_window, cx| {
        cx.new(|cx| SettingsWindow::new(form, callbacks, cx))
    })?;

    if let Ok(mut slot) = SETTINGS_WINDOW.lock() {
        *slot = Some(handle.window_id().as_u64());
    }
    Ok(())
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
}

fn settings_target(cx: &mut App) -> Option<shot::Target> {
    let id = SETTINGS_WINDOW.lock().ok().and_then(|slot| *slot)?;
    let handle = WindowHandle::<SettingsWindow>::new(WindowId::from(id));
    handle
        .update(cx, |_view, window, _cx| shot::Target::of(window))
        .ok()
        .flatten()
}

fn settings_callbacks(
    target: NotchTarget,
    settings: Settings,
    path: Option<PathBuf>,
) -> SettingsWindowCallbacks {
    let apply_target = target.clone();
    let apply_base = settings.clone();
    let save_target = target;
    let save_base = settings;

    SettingsWindowCallbacks {
        on_apply: Some(Box::new(move |form, _window, cx| {
            let next = form_settings(&apply_base, form);
            apply_settings(&apply_target, &next, Some(&form.notch_label), cx);
        })),
        on_save: Some(Box::new(move |form, _window, cx| {
            let next = form_settings(&save_base, form);
            apply_settings(&save_target, &next, Some(&form.notch_label), cx);
            match path.as_deref() {
                Some(path) => {
                    if let Err(err) = settings_file::save_atomic(path, &next) {
                        eprintln!("settings save failed: {err}");
                    }
                }
                // A machine with no APPDATA has nothing to save to; the notch
                // still took the change, which is the part the user sees.
                None => eprintln!("settings save skipped: no settings path"),
            }
        })),
    }
}

/// The typed settings the form describes, keeping every key the form does not
/// touch (all 39 others, plus `extras`).
fn form_settings(base: &Settings, form: &SettingsFormState) -> Settings {
    let mut next = base.clone();
    next.notch_mode = notch_mode(form.notch_mode);
    next.theme_opacity = f64::from(form.theme_opacity.value());
    next
}

fn apply_settings(target: &NotchTarget, settings: &Settings, label: Option<&str>, cx: &mut App) {
    NOTCH_MODE.store(mode_code(settings.notch_mode), Ordering::SeqCst);
    target.strip.update(cx, |strip, cx| {
        strip.set_mode(settings.notch_mode, cx);
        strip.set_opacity(settings.theme_opacity as f32, cx);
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

fn mode_choice(mode: NotchMode) -> NotchModeChoice {
    match mode {
        NotchMode::Fixed => NotchModeChoice::Fixed,
        NotchMode::Smart => NotchModeChoice::Smart,
        NotchMode::Peek => NotchModeChoice::Peek,
    }
}

fn notch_mode(choice: NotchModeChoice) -> NotchMode {
    match choice {
        NotchModeChoice::Fixed => NotchMode::Fixed,
        NotchModeChoice::Smart => NotchMode::Smart,
        NotchModeChoice::Peek => NotchMode::Peek,
    }
}

/// The four chips are coarse; pick the nearest one so the form reflects the
/// stored value instead of resetting it to a default.
fn opacity_choice(opacity: f64) -> ThemeOpacityChoice {
    let opacity = opacity as f32;
    if opacity >= 0.98 {
        ThemeOpacityChoice::P100
    } else if opacity >= 0.93 {
        ThemeOpacityChoice::P96
    } else if opacity >= 0.85 {
        ThemeOpacityChoice::P90
    } else {
        ThemeOpacityChoice::P80
    }
}

fn spawn_action_loop(
    cx: &mut App,
    hwnd: window::NotchHandle,
    target: NotchTarget,
    settings: Settings,
    path: Option<PathBuf>,
) {
    cx.spawn(async move |cx| loop {
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;

        let mut quit = false;
        while let Some(command) = tray::take_command() {
            match command {
                tray::TrayCommand::OpenSettings => {
                    crate::mark("tray_open_settings_ms");
                    let opened = cx.update(|cx| {
                        open_settings(cx, target.clone(), settings.clone(), path.clone())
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
    window::publish_hit(layout.hit.clone());
}
