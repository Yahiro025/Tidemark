//! `tidemark-quota`: the headless quota helper.
//!
//! - `--print` reads every agent once and prints the same 11 rows as Go's
//!   `main.go` (`%-8s %-5s %s`), exiting 1 when any reader has no percentage.
//! - `--quota-service` speaks the v1 JSONL protocol on stdin/stdout.
//! - `--replay-fixture PATH` (or `TIDEMARK_QUOTA_REPLAY_FIXTURE`) feeds captured Go
//!   readings, so parity runs before any reader is ported.
//! - The five Claude hook flags dispatch to the P13 stubs.
//! - `--antigravity-statusline` snapshots agy's status-line quota buckets and
//!   relays the user's original statusLine renderer.
//! - `--install-antigravity-feed` points agy's `statusLine` at this exe.
//!
//! This is a console binary: no `windows_subsystem`, so a parent that sets
//! `CREATE_NO_WINDOW` gets readable pipes and no window flash.

use std::sync::mpsc::RecvTimeoutError;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;

use tidemark_quota::model::{QuotaReader, Reading};
use tidemark_quota::num::custom;
use tidemark_quota::protocol::Service;
use tidemark_quota::readers::default_readers;
use tidemark_quota::replay::ReplayFixture;
use tidemark_quota::roster::ITEM_ALL;
use tidemark_quota::schedule::{visibility_on, Poller, Visibility};
use tidemark_quota::{antigravity_feed, core_io, hooks_activity, hooks_statusline};

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let mut print = false;
    let mut service = false;
    let mut replay_path: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--print" => print = true,
            "--quota-service" => service = true,
            "--replay-fixture" => match args.next() {
                Some(path) => replay_path = Some(path),
                None => {
                    eprintln!("tidemark-quota: --replay-fixture needs a path");
                    return 2;
                }
            },
            "--claude-statusline" => return hooks_statusline::run_statusline(),
            "--install-claude-feed" => return hooks_statusline::install_claude_feed(),
            "--claude-activity-bridge" => return hooks_activity::run_activity_bridge(),
            "--install-claude-activity" => return hooks_activity::install_claude_activity(),
            "--uninstall-claude-activity" => return hooks_activity::uninstall_claude_activity(),
            "--antigravity-statusline" => return antigravity_feed::run_antigravity_statusline(),
            "--install-antigravity-feed" => return antigravity_feed::install_antigravity_feed(),
            other => {
                eprintln!("tidemark-quota: unknown flag {other}");
                return 2;
            }
        }
    }
    if replay_path.is_none() {
        replay_path = std::env::var("TIDEMARK_QUOTA_REPLAY_FIXTURE")
            .ok()
            .filter(|path| !path.is_empty());
    }
    let fixture = match replay_path {
        Some(path) => match ReplayFixture::load(std::path::Path::new(&path)) {
            Ok(fixture) => Some(fixture),
            Err(error) => {
                eprintln!("tidemark-quota: {error}");
                return 2;
            }
        },
        None => None,
    };
    if print {
        return print_once(fixture.as_ref());
    }
    if service {
        return run_service(fixture);
    }
    eprintln!("tidemark-quota: choose --print or --quota-service");
    2
}

/// Go's `printOnce`: 11 rows, no header, no colours, no timestamps.
fn print_once(fixture: Option<&ReplayFixture>) -> i32 {
    let mut failed = false;
    if let Some(fixture) = fixture {
        for row in &fixture.print {
            let used = match row.used {
                Some(used) => format!("{}%", custom(used, 0)),
                None => {
                    failed = true;
                    "\u{2014}".to_string()
                }
            };
            println!("{:<8} {:<5} {}", row.id, used, row.detail);
        }
        return fixture
            .print_exit_code
            .unwrap_or(if failed { 1 } else { 0 });
    }
    for reader in default_readers() {
        let reading = tidemark_quota::renew::read_renewing(reader.as_ref(), Utc::now());
        let used = match reading.used {
            Some(used) => format!("{}%", custom(used, 0)),
            None => {
                failed = true;
                "\u{2014}".to_string()
            }
        };
        // `detail` is the display line the notch shows: plan labels,
        // percentages, reset times, and literal failure text. The bearer token
        // and account identity live in other `Reading` fields and never reach
        // it, so the rust/cleartext-logging alert for this line is a false
        // positive and is dismissed as one.
        println!("{:<8} {:<5} {}", reader.id(), used, reading.detail);
    }
    if failed {
        1
    } else {
        0
    }
}

/// The headless session: snapshots on stdout, requests on stdin, a 30-second
/// tick, and no window.
fn run_service(fixture: Option<ReplayFixture>) -> i32 {
    let live = fixture.is_none();
    let visible = Visibility::new();
    let poller = match fixture {
        Some(fixture) => {
            let fixture = Arc::new(fixture);
            let for_read = Arc::clone(&fixture);
            let poller = Poller::new(
                move |id| {
                    for_read
                        .reading(id)
                        .unwrap_or_else(|| Reading::fail("No replayed reading for this agent."))
                },
                visibility_on(&visible),
                || {},
            );
            // Replay is a static snapshot source: no scheduled or forced read
            // may race the scripted transcript.
            poller.freeze_reads();
            fixture.seed(&poller);
            poller
        }
        None => {
            let readers: Arc<Vec<Box<dyn QuotaReader>>> = Arc::new(default_readers());
            Poller::new(
                move |id| {
                    readers
                        .iter()
                        .find(|reader| reader.id() == id)
                        .map(|reader| {
                            tidemark_quota::renew::read_renewing(reader.as_ref(), Utc::now())
                        })
                        .unwrap_or_else(|| Reading::fail("Unknown quota agent."))
                },
                visibility_on(&visible),
                || {},
            )
        }
    };
    let service = Service::with_visibility(Arc::clone(&poller), visible);

    // A live session runs the local watch: provider files and the status-line
    // relays push readings, and its tick starts whatever is due. Replay reads
    // are frozen, so a watch would only add host noise there.
    let watchers =
        live.then(|| tidemark_quota::local_watch::start_local_watch(Arc::clone(&poller)));

    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let ticker = {
        let poller = Arc::clone(&poller);
        std::thread::spawn(move || loop {
            match stopped.recv_timeout(Duration::from_secs(30)) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => poller.refresh(false),
            }
        })
    };
    let result = service.serve(std::io::stdin(), std::io::stdout());
    drop(stop);
    let _ = ticker.join();
    if let Some(mut watchers) = watchers {
        watchers.stop();
    }
    match result {
        Ok(()) => 0,
        Err(error) => {
            core_io::logf(&format!("quota service: {error}"));
            1
        }
    }
}

/// The roster order the binary prints, for the integration tests.
pub fn roster() -> [&'static str; 11] {
    ITEM_ALL
}
