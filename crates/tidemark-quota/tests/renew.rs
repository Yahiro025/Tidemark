//! Renewal wrapper checks: an expired sign-in runs the agent's own CLI or
//! starts its app once, and nothing else does.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};

use tidemark_quota::model::{QuotaReader, Reading};
use tidemark_quota::proc_win::{process_alive, system32};
use tidemark_quota::renew::{read_renewing_with, Renewal};

/// A reader that turns good once `ok_marker` exists, so the marker proves the
/// CLI ran. `always_expired` simulates a renewal that did not take.
struct FakeReader {
    ok_marker: PathBuf,
    always_expired: bool,
    reads: AtomicUsize,
}

impl FakeReader {
    fn new(ok_marker: &Path, always_expired: bool) -> Self {
        FakeReader {
            ok_marker: ok_marker.to_path_buf(),
            always_expired,
            reads: AtomicUsize::new(0),
        }
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl QuotaReader for FakeReader {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn present(&self) -> bool {
        true
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if !self.always_expired && self.ok_marker.exists() {
            let mut reading = Reading::new(50.0, "live");
            reading.observed_at = Some(now);
            reading
        } else {
            Reading::expired_sign_in("Claude Code’s sign-in has expired — run claude to renew it.")
        }
    }
}

/// A reader that turns good only after `credential`'s mtime moves past the
/// value captured when it was built: exactly what the app's own rewrite looks
/// like. `always_expired` simulates an app that never touches the file.
struct CredentialReader {
    credential: PathBuf,
    before: Option<SystemTime>,
    always_expired: bool,
    reads: AtomicUsize,
}

impl CredentialReader {
    fn new(credential: &Path, always_expired: bool) -> Self {
        CredentialReader {
            credential: credential.to_path_buf(),
            before: credential_mtime(credential),
            always_expired,
            reads: AtomicUsize::new(0),
        }
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl QuotaReader for CredentialReader {
    fn id(&self) -> &'static str {
        "grokbot"
    }

    fn present(&self) -> bool {
        true
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let changed = credential_mtime(&self.credential) != self.before;
        if !self.always_expired && changed {
            let mut reading = Reading::new(50.0, "live");
            reading.observed_at = Some(now);
            reading
        } else {
            Reading::expired_sign_in("Grok Bot’s sign-in has expired — open Grok Bot to renew it.")
        }
    }
}

fn credential_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// `cmd /c copy /y nul <marker>` creates the marker.
fn cmd_command(marker: &Path) -> String {
    format!("copy /y nul {}", marker.display())
}

fn cooldown() -> Mutex<HashMap<String, Instant>> {
    Mutex::new(HashMap::new())
}

#[test]
fn expired_sign_in_renews_through_the_cli_once() {
    let dir = tempfile::tempdir().expect("temp dir");
    let marker = dir.path().join("renewed");
    let reader = FakeReader::new(&marker, false);
    let command = cmd_command(&marker);
    let args = ["/c", command.as_str()];
    let renewal = Renewal::Cli {
        program: "cmd",
        args: &args,
        stdin: None,
        timeout: Duration::from_secs(10),
    };
    let reading = read_renewing_with(&reader, Utc::now(), Some(&renewal), &cooldown());
    assert!(reading.ok(), "the second read should be good: {reading:?}");
    assert!(!reading.sign_in_expired);
    assert!(marker.exists(), "the CLI did not run");
    assert_eq!(reader.reads(), 2, "one read before, one after");
}

#[test]
fn the_cooldown_blocks_a_second_renewal() {
    let dir = tempfile::tempdir().expect("temp dir");
    let marker = dir.path().join("renewed");
    let reader = FakeReader::new(&marker, true);
    let command = cmd_command(&marker);
    let args = ["/c", command.as_str()];
    let renewal = Renewal::Cli {
        program: "cmd",
        args: &args,
        stdin: None,
        timeout: Duration::from_secs(10),
    };
    let cooldown = cooldown();
    read_renewing_with(&reader, Utc::now(), Some(&renewal), &cooldown);
    assert_eq!(reader.reads(), 2, "the first attempt re-read once");
    let second = read_renewing_with(&reader, Utc::now(), Some(&renewal), &cooldown);
    assert!(second.sign_in_expired);
    assert_eq!(reader.reads(), 3, "the cooldown must skip the re-read");
}

#[test]
fn a_reading_without_the_flag_never_runs_the_cli() {
    let dir = tempfile::tempdir().expect("temp dir");
    let ok_marker = dir.path().join("already-good");
    let cli_marker = dir.path().join("must-not-exist");
    std::fs::write(&ok_marker, b"ok").expect("marker");
    let reader = FakeReader::new(&ok_marker, false);
    let command = cmd_command(&cli_marker);
    let args = ["/c", command.as_str()];
    let renewal = Renewal::Cli {
        program: "cmd",
        args: &args,
        stdin: None,
        timeout: Duration::from_secs(10),
    };
    let reading = read_renewing_with(&reader, Utc::now(), Some(&renewal), &cooldown());
    assert!(reading.ok());
    assert!(!cli_marker.exists(), "the CLI ran for a live reading");
    assert_eq!(reader.reads(), 1);
}

#[test]
fn a_missing_program_leaves_the_first_reading() {
    let dir = tempfile::tempdir().expect("temp dir");
    let reader = FakeReader::new(&dir.path().join("renewed"), true);
    let renewal = Renewal::Cli {
        program: "tidemark-no-such-cli",
        args: &[],
        stdin: None,
        timeout: Duration::from_secs(5),
    };
    let reading = read_renewing_with(&reader, Utc::now(), Some(&renewal), &cooldown());
    assert!(reading.sign_in_expired);
    assert!(reading.detail.contains("sign-in has expired"));
    assert_eq!(reader.reads(), 1, "no CLI means no second read");
}

#[test]
fn app_renewal_starts_the_app_and_waits_for_the_credential() {
    let dir = tempfile::tempdir().expect("temp dir");
    let credential = dir.path().join("sand-secrets.json");
    let pid_file = dir.path().join("app-pid");
    std::fs::write(&credential, b"stale").expect("credential");
    let reader = CredentialReader::new(&credential, false);
    // A fake app that leaves its pid, rewrites the credential the way the real
    // app would, then stays alive: the wrapper must have ended it on return.
    let script = format!(
        "$PID | Set-Content -NoNewline '{}'; 'fresh' | Set-Content -NoNewline '{}'; Start-Sleep -Seconds 30",
        pid_file.display(),
        credential.display()
    );
    let args = ["-NoProfile", "-NonInteractive", "-Command", script.as_str()];
    let renewal = Renewal::App {
        exe: system32().join("WindowsPowerShell/v1.0/powershell.exe"),
        args: &args,
        process: "tidemark-not-running-app.exe",
        credential: credential.clone(),
        timeout: Duration::from_secs(20),
    };
    let reading = read_renewing_with(&reader, Utc::now(), Some(&renewal), &cooldown());
    assert!(reading.ok(), "the second read should be good: {reading:?}");
    assert!(!reading.sign_in_expired);
    assert_eq!(reader.reads(), 2, "one read before, one after");
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .expect("the app left no pid")
        .trim()
        .parse()
        .expect("pid");
    let deadline = Instant::now() + Duration::from_secs(2);
    while process_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!process_alive(pid), "the app is still running: pid {pid}");
}

#[test]
fn a_running_app_is_not_started_again() {
    let dir = tempfile::tempdir().expect("temp dir");
    let credential = dir.path().join("sand-secrets.json");
    std::fs::write(&credential, b"stale").expect("credential");
    let reader = CredentialReader::new(&credential, true);
    let process = std::env::current_exe()
        .expect("current exe")
        .file_name()
        .expect("exe name")
        .to_string_lossy()
        .into_owned();
    let command = cmd_command(&credential);
    let args = ["/c", command.as_str()];
    let renewal = Renewal::App {
        exe: PathBuf::from(r"C:\Windows\System32\cmd.exe"),
        args: &args,
        process: &process,
        credential: credential.clone(),
        timeout: Duration::from_secs(10),
    };
    let reading = read_renewing_with(&reader, Utc::now(), Some(&renewal), &cooldown());
    assert!(reading.sign_in_expired);
    assert_eq!(reader.reads(), 1, "a running app is never launched");
    assert_eq!(
        std::fs::read(&credential).expect("credential"),
        b"stale",
        "the launch command must not run"
    );
}

#[test]
fn an_app_that_never_updates_the_credential_returns_the_flagged_reread() {
    let dir = tempfile::tempdir().expect("temp dir");
    let credential = dir.path().join("sand-secrets.json");
    std::fs::write(&credential, b"stale").expect("credential");
    let reader = CredentialReader::new(&credential, true);
    let args = ["/c", "exit"];
    let renewal = Renewal::App {
        exe: PathBuf::from(r"C:\Windows\System32\cmd.exe"),
        args: &args,
        process: "tidemark-not-running-app.exe",
        credential: credential.clone(),
        timeout: Duration::from_secs(1),
    };
    let started = Instant::now();
    let reading = read_renewing_with(&reader, Utc::now(), Some(&renewal), &cooldown());
    assert!(reading.sign_in_expired);
    assert_eq!(reader.reads(), 2, "the app warrants one re-read");
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "the wait must last the timeout"
    );
}
