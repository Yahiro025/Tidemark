//! Process entry: parse flags, claim the single-instance mutex, run GPUI.
//!
//! `--shot DIR` writes `DIR/pill.png` of the pill and exits.
//! `--bench` prints `main_start_ms`, `app_new_ms`, `window_open_ms`, and
//! `first_render_ms`, stays alive 2 s, then exits.
//! `--settings-path PATH` reads and writes Settings at `PATH` instead of
//! `%APPDATA%\com.sehaz.tidemark\settings.json`, so a test run never touches the
//! operator's live file.
//! `--open-settings` opens Settings next to the pill and keeps running.
//! `--shot-settings DIR` writes `DIR/settings.png` and exits.
//! `--bench-settings` prints five `settings_first_paint_ms` runs, `p50`, and
//! `max`, then exits.
//! `--shot-all DIR` writes `pill.png`, `popover.png`, and `settings-general.png`,
//! then exits.
//! `--bench-tabs` prints ten `tab_switch_ms` runs plus `p50`/`p95`/`max`, then
//! exits.
//! `--quota-fixture PATH` loads a quota snapshot for deterministic captures and
//! the data-complete startup mark.
//! `--no-quota-helper` (alias `--no-live-quota`) never starts live polling.
//! `--bench-live-quota` waits for the in-process poller's first real snapshot
//! and prints it, proving Shape 1 spawns no child quota daemon.
//! `--quota-helper PATH` is obsolete and accepted only so old scripts run; the
//! value is ignored.

// A release build has no console window, so a Startup or double-click launch never
// flashes a console or spawns conhost.exe. Debug builds keep the console for logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use tidemark_native::app::{self, RunOptions};
use tidemark_native::platform::legacy_recovery::{self, RecoveryOutcome};
use tidemark_native::platform::single_instance::Claim;
use tidemark_native::platform::{single_instance, tray};
use tidemark_native::ui::assets::Assets;

#[derive(Debug, Default)]
struct Cli {
    shot_dir: Option<PathBuf>,
    bench: bool,
    settings_path: Option<PathBuf>,
    open_settings: bool,
    shot_settings: Option<PathBuf>,
    bench_settings: bool,
    shot_all: Option<PathBuf>,
    bench_tabs: bool,
    quota_fixture: Option<PathBuf>,
    no_quota_helper: bool,
    bench_live_quota: bool,
    bench_taskbar: bool,
    settings_roundtrip: Option<PathBuf>,
}

fn parse_args() -> Cli {
    let mut cli = Cli::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--shot" => match args.next() {
                Some(dir) => cli.shot_dir = Some(PathBuf::from(dir)),
                None => {
                    eprintln!("usage: tidemark --shot <DIR>");
                    std::process::exit(2);
                }
            },
            "--settings-path" => match args.next() {
                Some(path) => cli.settings_path = Some(PathBuf::from(path)),
                None => {
                    eprintln!("usage: tidemark --settings-path <FILE>");
                    std::process::exit(2);
                }
            },
            "--shot-settings" => match args.next() {
                Some(dir) => cli.shot_settings = Some(PathBuf::from(dir)),
                None => {
                    eprintln!("usage: tidemark --shot-settings <DIR>");
                    std::process::exit(2);
                }
            },
            "--bench" => cli.bench = true,
            "--bench-settings" => cli.bench_settings = true,
            "--bench-tabs" => cli.bench_tabs = true,
            "--shot-all" => match args.next() {
                Some(dir) => cli.shot_all = Some(PathBuf::from(dir)),
                None => {
                    eprintln!("usage: tidemark --shot-all <DIR>");
                    std::process::exit(2);
                }
            },
            "--quota-fixture" => match args.next() {
                Some(path) => cli.quota_fixture = Some(PathBuf::from(path)),
                None => {
                    eprintln!("usage: tidemark --quota-fixture <FILE>");
                    std::process::exit(2);
                }
            },
            "--settings-roundtrip" => match args.next() {
                Some(path) => cli.settings_roundtrip = Some(PathBuf::from(path)),
                None => {
                    eprintln!("usage: tidemark --settings-roundtrip <FILE>");
                    std::process::exit(2);
                }
            },
            "--quota-helper" => {
                let ignored = args.next();
                eprintln!(
                    "--quota-helper is obsolete; the quota poller runs in-process{}",
                    ignored
                        .as_deref()
                        .map(|path| format!(" (ignored {path})"))
                        .unwrap_or_default()
                );
            }
            "--no-quota-helper" | "--no-live-quota" => cli.no_quota_helper = true,
            "--bench-live-quota" => cli.bench_live_quota = true,
            "--bench-taskbar" => cli.bench_taskbar = true,
            "--open-settings" => cli.open_settings = true,
            other => eprintln!("ignoring unknown flag: {other}"),
        }
    }
    cli
}

fn main() {
    let cli = parse_args();
    tidemark_native::start_clock();
    if let Some(path) = cli.settings_roundtrip.as_deref() {
        match app::settings_roundtrip(path) {
            Ok(()) => std::process::exit(0),
            Err(err) => {
                eprintln!("--settings-roundtrip failed: {err}");
                std::process::exit(1);
            }
        }
    }
    if cli.bench
        || cli.bench_settings
        || cli.bench_tabs
        || cli.bench_live_quota
        || cli.bench_taskbar
        || cli.shot_all.is_some()
    {
        tidemark_native::enable_bench_marks();
        tidemark_native::mark("main_start_ms");
    }
    // The passive proof crops the pill the shell's geometry names, even while
    // a Start or Search pane holds the bar's yield. Shipping runs keep it.
    if cli.shot_all.is_some() {
        tidemark_native::platform::taskbar::proof_ignores_start_menu();
    }

    let claim = match single_instance::claim_default() {
        Ok(claim) => claim,
        Err(err) => {
            eprintln!("single-instance guard failed: {err}");
            std::process::exit(1);
        }
    };
    if let Some(code) = single_instance::exit_code(&claim) {
        // A second launch reveals the running pill and exits 0.
        single_instance::reveal_default();
        std::process::exit(code);
    }
    if let Claim::Primary(guard) = &claim {
        single_instance::watch_reveal(guard);
    }

    match legacy_recovery::run_legacy_recovery() {
        Ok(RecoveryOutcome::NothingToDo) => {}
        Ok(outcome) => println!("legacy_recovery={outcome:?}"),
        Err(err) => eprintln!("legacy recovery skipped: {err}"),
    }

    let options = RunOptions {
        shot_dir: cli.shot_dir,
        bench: cli.bench,
        settings_path: cli.settings_path,
        open_settings: cli.open_settings,
        shot_settings: cli.shot_settings,
        bench_settings: cli.bench_settings,
        shot_all: cli.shot_all,
        bench_tabs: cli.bench_tabs,
        quota_fixture: cli.quota_fixture,
        no_quota_helper: cli.no_quota_helper,
        bench_live_quota: cli.bench_live_quota,
        bench_taskbar: cli.bench_taskbar,
    };

    // Shape 1's in-process poller starts here: `Application::new` is the slow
    // half of startup, and the first reader threads should already be running
    // while the pill window is created.
    let boot = app::boot(&options);

    gpui::Application::new()
        .with_assets(Assets)
        .run(move |cx: &mut gpui::App| {
            if let Err(err) = app::run(cx, options, boot) {
                eprintln!("tidemark failed: {err}");
                cx.quit();
            }
        });

    // Stops the quota poller and its watchers, the settings watcher, the
    // taskbar observer, and the hook. No child quota process exists to outlive
    // the app.
    app::shutdown();
    tray::shutdown();

    if app::shot_failed() {
        std::process::exit(1);
    }
    if app::restart_requested() {
        // Release `TidemarkSingleInstance` before spawning the replacement, or it
        // would see the mutex held and exit as a duplicate launch.
        drop(claim);
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).spawn();
        }
        return;
    }

    // Keep the guard alive to this point so the mutex covers the whole run.
    drop(claim);
}
