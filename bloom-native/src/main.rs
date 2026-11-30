//! Process entry: parse flags, claim the single-instance mutex, run GPUI.
//!
//! `--shot DIR` writes `DIR/pill.png` of the notch and exits.
//! `--bench` prints `main_start_ms`, `app_new_ms`, `window_open_ms`, and
//! `first_render_ms`, stays alive 2 s, then exits.
//! `--settings-path PATH` reads and writes Settings at `PATH` instead of
//! `%APPDATA%\com.sehaz.bloom\settings.json`, so a test run never touches the
//! operator's live file.
//! `--open-settings` opens Settings next to the notch and keeps running.
//! `--shot-settings DIR` writes `DIR/settings.png` and exits.
//! `--material-shots DIR` writes `DIR/material-comparison.png` and exits.
//! `--bench-settings` prints five `settings_first_paint_ms` runs, `p50`, and
//! `max`, then exits.

use std::path::PathBuf;

use bloom_native::app::{self, RunOptions};
use bloom_native::platform::legacy_recovery::{self, RecoveryOutcome};
use bloom_native::platform::single_instance::Claim;
use bloom_native::platform::{single_instance, tray};

#[derive(Debug, Default)]
struct Cli {
    shot_dir: Option<PathBuf>,
    bench: bool,
    settings_path: Option<PathBuf>,
    open_settings: bool,
    shot_settings: Option<PathBuf>,
    material_shots: Option<PathBuf>,
    bench_settings: bool,
}

fn parse_args() -> Cli {
    let mut cli = Cli::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--shot" => match args.next() {
                Some(dir) => cli.shot_dir = Some(PathBuf::from(dir)),
                None => {
                    eprintln!("usage: bloom-native --shot <DIR>");
                    std::process::exit(2);
                }
            },
            "--settings-path" => match args.next() {
                Some(path) => cli.settings_path = Some(PathBuf::from(path)),
                None => {
                    eprintln!("usage: bloom-native --settings-path <FILE>");
                    std::process::exit(2);
                }
            },
            "--shot-settings" => match args.next() {
                Some(dir) => cli.shot_settings = Some(PathBuf::from(dir)),
                None => {
                    eprintln!("usage: bloom-native --shot-settings <DIR>");
                    std::process::exit(2);
                }
            },
            "--material-shots" => match args.next() {
                Some(dir) => cli.material_shots = Some(PathBuf::from(dir)),
                None => {
                    eprintln!("usage: bloom-native --material-shots <DIR>");
                    std::process::exit(2);
                }
            },
            "--bench" => cli.bench = true,
            "--bench-settings" => cli.bench_settings = true,
            "--open-settings" => cli.open_settings = true,
            other => eprintln!("ignoring unknown flag: {other}"),
        }
    }
    cli
}

fn main() {
    let cli = parse_args();
    bloom_native::start_clock();
    if cli.bench || cli.bench_settings {
        bloom_native::enable_bench_marks();
        bloom_native::mark("main_start_ms");
    }

    let claim = match single_instance::claim_default() {
        Ok(claim) => claim,
        Err(err) => {
            eprintln!("single-instance guard failed: {err}");
            std::process::exit(1);
        }
    };
    if let Some(code) = single_instance::exit_code(&claim) {
        // A second launch reveals the running notch and exits 0.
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
        material_shots: cli.material_shots,
        bench_settings: cli.bench_settings,
    };

    gpui::Application::new().run(move |cx: &mut gpui::App| {
        if let Err(err) = app::run(cx, options) {
            eprintln!("bloom-native failed: {err}");
            cx.quit();
        }
    });

    tray::shutdown();

    if app::shot_failed() {
        std::process::exit(1);
    }
    if app::restart_requested() {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).spawn();
        }
    }

    // Keep the guard alive to this point so the mutex covers the whole run.
    drop(claim);
}
