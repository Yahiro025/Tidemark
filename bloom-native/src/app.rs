//! Bloom entity, window wiring, and the action loop.
//!
//! This is the only place that constructs windows and entities. Views receive
//! snapshots; services and platform are reached through their typed entry
//! points, never from `ui/`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    point, px, size, App, AppContext, Bounds, Entity, Pixels, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions,
};

use crate::model::host::HostSurface;
use crate::model::layout::{LayoutInput, NotchLayout, Rect};
use crate::model::notch::{ContentExtent, NotchMode};
use crate::model::theme;
use crate::notify::NotifyBus;
use crate::platform::single_instance;
use crate::platform::window::{self, AdoptOptions, AdoptedWindow, ZOrderStack};
use crate::platform::{hooks, shot, tray};
use crate::ui::notch::NotchStrip;

static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);
static SHOT_FAILED: AtomicBool = AtomicBool::new(false);

/// True when the tray asked for a restart. `main` re-execs after the loop exits.
pub fn restart_requested() -> bool {
    RESTART_REQUESTED.load(Ordering::SeqCst)
}

/// True when `--shot` could not produce `pill.png`.
pub fn shot_failed() -> bool {
    SHOT_FAILED.load(Ordering::SeqCst)
}

#[derive(Clone, Debug, Default)]
pub struct RunOptions {
    pub shot_dir: Option<PathBuf>,
    pub bench: bool,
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

    let work_area =
        window::work_area(notch_hwnd).unwrap_or_else(|| physical_bounds(&window_bounds));
    let layout = NotchLayout::solve(LayoutInput {
        work_area,
        mode: NotchMode::Fixed,
        content: ContentExtent {
            w: theme::NOTCH_FRAME_W,
            h: theme::NOTCH_FRAME_H,
        },
        scale: window::window_scale(notch_hwnd),
        host: HostSurface::from_marker("mydockfinder"),
    });
    window::place(notch_hwnd, layout.frame)?;
    window::publish_hit(layout.hit.clone());
    shot::set_target(notch_hwnd);

    let mut z_order = ZOrderStack::new();
    z_order.register_notch(notch_hwnd);

    let _bloom = Bloom {
        strip,
        layout,
        adopted,
        notify: NotifyBus::new(),
        z_order,
    };

    hooks::install();
    if let Err(err) = tray::install() {
        eprintln!("tray icon unavailable: {err}");
    }

    spawn_action_loop(cx, notch_hwnd);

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

    Ok(())
}

fn spawn_action_loop(cx: &mut App, hwnd: window::NotchHandle) {
    cx.spawn(async move |cx| loop {
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;

        let mut quit = false;
        while let Some(command) = tray::take_command() {
            match command {
                tray::TrayCommand::OpenSettings => crate::mark("tray_open_settings_ms"),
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

/// Re-solves the notch geometry against the monitor's current work area and
/// scale, moves the HWND, and republishes the hit map. The strip does not read
/// layout state, so this is the whole response to a display or Explorer change.
fn reanchor_notch(hwnd: window::NotchHandle) {
    let Some(work_area) = window::work_area(hwnd) else {
        return;
    };
    let layout = NotchLayout::solve(LayoutInput {
        work_area,
        mode: NotchMode::Fixed,
        content: ContentExtent {
            w: theme::NOTCH_FRAME_W,
            h: theme::NOTCH_FRAME_H,
        },
        scale: window::window_scale(hwnd),
        host: HostSurface::from_marker("mydockfinder"),
    });
    if let Err(err) = window::place(hwnd, layout.frame) {
        eprintln!("re-place failed: {err}");
    }
    window::publish_hit(layout.hit.clone());
}
