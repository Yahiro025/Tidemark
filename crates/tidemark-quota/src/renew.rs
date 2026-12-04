//! Sign-in renewal for readers whose stored credential has expired.
//!
//! Credentials stay read-only (AGENTS.md): Tidemark never writes, refreshes, logs,
//! or caches them. So a reader that finds an expired or refused sign-in only
//! reports it (`Reading::sign_in_expired`). Tidemark then asks the agent's OWN
//! program to renew the sign-in it owns: a CLI runs with a command that makes
//! it refresh, or a desktop app starts hidden and refreshes on startup. The
//! agent writes its own credential file, and Tidemark reads once more. A missing
//! program, a blocked cooldown, or a failed run leaves the first reading in
//! place.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

use crate::model::{QuotaReader, Reading};
use crate::proc_win::{start_hidden, ProcRunner};

/// How one agent renews the sign-in it owns.
pub enum Renewal<'a> {
    /// The agent's own CLI renews the credential it owns. Tidemark runs it hidden,
    /// under a deadline, and job-killed on timeout.
    Cli {
        /// The executable looked up on `PATH`.
        program: &'a str,
        args: &'a [&'a str],
        /// `(bytes written to stdin, stdout marker that closes stdin)`.
        stdin: Option<(&'a [u8], &'a [u8])>,
        timeout: Duration,
    },
    /// The agent's desktop app refreshes its sign-in on startup and writes the
    /// credential file it owns. Tidemark starts it in the background and waits for
    /// that file to change.
    App {
        /// The app's executable, already resolved to a full path.
        exe: PathBuf,
        /// Arguments that start the app without showing its window.
        args: &'a [&'a str],
        /// The exe name to look for first. A running app already refreshes
        /// itself, and a second launch is forwarded to it, which may surface
        /// its window, so Tidemark must not launch then.
        process: &'a str,
        /// The file whose mtime proves the app refreshed: Tidemark's wait marker
        /// and never written by Tidemark.
        credential: PathBuf,
        /// How long to wait for the credential file to change.
        timeout: Duration,
    },
}

/// One row per agent id. Add an agent only with a proven command: it must
/// renew the agent's own sign-in without spending a model turn.
///
/// Measured on Claude Code 2.1.334: `claude -p /usage` refreshed an expired
/// token in ~10 s with no model turn, while `claude auth status` did not.
///
/// Measured on Codex: `account/read` with `refreshToken: true` makes Codex
/// rewrite its own `auth.json` (new access token, +10 days) in ~2.9 s with no
/// model turn; `codex login status` did not refresh. `codex app-server` exits
/// on stdin EOF and drops an in-flight request (writing the requests and
/// closing at once exited in 0.37 s without refreshing), so the stdin writer
/// holds until the `id: 2` response is seen.
///
/// Grok Bot has no CLI. Its desktop app refreshes the sign-in it owns on
/// startup, so `renew.rs` starts `Grok Bot.exe --opened-at-login` on a private
/// desktop in a kill-on-close job. The flag alone is not enough: measured on
/// the real signed-in profile, the app still showed its window within 3 s.
/// On the private desktop it rewrote `sand-secrets.json` 2.4 s after start
/// with zero windows on the user's screen, and terminating the job removed
/// every process.
///
/// The eight agents with no row:
/// - Kiro, Open Design, Antigravity, and OpenCode renew inside their own CLI on
///   every read already.
/// - Copilot (`gh` token), Devin, and Command Code use static API keys that
///   never expire.
/// - Qoder is refreshed only by its desktop app, and that app has no
///   background start; launching a GUI window unasked is not acceptable.
pub fn renewal(id: &str) -> Option<Renewal<'static>> {
    match id {
        "claude" => Some(Renewal::Cli {
            program: "claude",
            args: &["-p", "--no-session-persistence", "/usage"],
            stdin: None,
            timeout: Duration::from_secs(30),
        }),
        "codex" => Some(Renewal::Cli {
            program: "codex",
            args: &["app-server"],
            stdin: Some((CODEX_RENEW_STDIN, br#"{"id":2,"#)),
            timeout: Duration::from_secs(30),
        }),
        "grokbot" => grok_bot_renewal(),
        _ => None,
    }
}

/// Codex's three JSON-RPC lines: initialize, initialized, then the account
/// read that forces Codex to refresh and rewrite `auth.json`.
const CODEX_RENEW_STDIN: &[u8] = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"tidemark","version":"1.0.0"}}}
{"jsonrpc":"2.0","method":"initialized"}
{"jsonrpc":"2.0","id":2,"method":"account/read","params":{"refreshToken":true}}
"#;

/// The App row, built at runtime: the installed app path and the credential
/// path both come from this machine. No row when the app or the signed-in
/// profile is missing, since there is then nothing to start or wait for.
fn grok_bot_renewal() -> Option<Renewal<'static>> {
    Some(Renewal::App {
        exe: grok_bot_exe()?,
        args: &["--opened-at-login"],
        process: "Grok Bot.exe",
        credential: crate::readers::grokbot::grok_bot_secrets()?,
        timeout: Duration::from_secs(45),
    })
}

/// The first Grok Bot install: the machine-wide Program Files copy, then the
/// per-user one under Local AppData.
fn grok_bot_exe() -> Option<PathBuf> {
    let candidates = [
        ("ProgramFiles", "Grok Bot/Grok Bot.exe"),
        ("LOCALAPPDATA", "Programs/Grok Bot/Grok Bot.exe"),
    ];
    candidates
        .into_iter()
        .filter_map(|(variable, tail)| Some(Path::new(&std::env::var_os(variable)?).join(tail)))
        .find(|candidate| candidate.is_file())
}

/// One attempt per agent id per window: a login that keeps failing must not
/// spawn a program on every poll tick.
const COOLDOWN: Duration = Duration::from_secs(30 * 60);

static LAST_ATTEMPT: LazyLock<Mutex<HashMap<String, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Read once, then renew through the agent's own program when the first
/// reading says the stored sign-in expired.
pub fn read_renewing(reader: &dyn QuotaReader, now: DateTime<Utc>) -> Reading {
    read_renewing_with(reader, now, renewal(reader.id()).as_ref(), &LAST_ATTEMPT)
}

/// [`read_renewing`] with the command and cooldown passed in, so a test can
/// replace both.
pub fn read_renewing_with(
    reader: &dyn QuotaReader,
    now: DateTime<Utc>,
    renewal: Option<&Renewal<'_>>,
    last_attempt: &Mutex<HashMap<String, Instant>>,
) -> Reading {
    let first = reader.read(now);
    if !first.sign_in_expired {
        return first;
    }
    let Some(renewal) = renewal else {
        return first;
    };
    {
        // ponytail: one process-wide map keyed by agent id, forgotten on
        // restart. Persist per-agent backoff if a CLI ever hot-loops.
        let mut attempts = last_attempt
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let id = reader.id();
        if attempts.get(id).is_some_and(|at| at.elapsed() < COOLDOWN) {
            return first;
        }
        attempts.insert(id.to_string(), Instant::now());
    }
    match renewal {
        Renewal::Cli {
            program,
            args,
            stdin,
            timeout,
        } => {
            let Some(exe) = crate::proc_win::find_exe(program) else {
                return first;
            };
            let mut runner = ProcRunner::new(&exe, args)
                .timeout(*timeout)
                .output_cap(64 << 10)
                .current_dir(std::env::temp_dir());
            if let Some((bytes, close_after)) = stdin {
                runner = runner.stdin_until(bytes, close_after);
            }
            let outcome = runner.run();
            // Log the outcome only: the CLI's output can hold credential material.
            match outcome {
                Ok(output) if output.timed_out => crate::logf!(
                    "{}: sign-in renewal timed out after {}s",
                    reader.id(),
                    timeout.as_secs()
                ),
                Ok(output) => {
                    crate::logf!("{}: sign-in renewal exited {}", reader.id(), output.code)
                }
                Err(error) => {
                    crate::logf!("{}: sign-in renewal could not start: {error}", reader.id())
                }
            }
            reader.read(Utc::now())
        }
        Renewal::App {
            exe,
            args,
            process,
            credential,
            timeout,
        } => {
            if crate::local_watch::process_running(process) {
                return first;
            }
            let before = credential_mtime(credential);
            let app = match start_hidden(exe, args) {
                Ok(app) => app,
                Err(error) => {
                    crate::logf!(
                        "{}: starting {process} on a hidden desktop failed: {error}",
                        reader.id()
                    );
                    return first;
                }
            };
            crate::logf!(
                "{}: renewing through {process} on a hidden desktop",
                reader.id()
            );
            // ponytail: while the hidden instance runs (up to the timeout) the
            // app's single-instance lock forwards a launch by the user to it,
            // and nothing shows; the user may need to open it again.
            let deadline = Instant::now() + *timeout;
            let mut seen = before;
            let (reading, timed_out) = loop {
                let current = credential_mtime(credential);
                if current != seen {
                    let reading = reader.read(Utc::now());
                    if !reading.sign_in_expired {
                        break (reading, false);
                    }
                    // The app may write the file on startup before its refresh
                    // lands; wait for the next write instead of reading once.
                    seen = current;
                }
                if Instant::now() >= deadline {
                    break (reader.read(Utc::now()), true);
                }
                std::thread::sleep(Duration::from_millis(250));
            };
            // The app was not running before this attempt, so close every tree
            // it started; nothing is left running on the private desktop.
            drop(app);
            if timed_out {
                crate::logf!(
                    "{}: renewal timed out after {}s",
                    reader.id(),
                    timeout.as_secs()
                );
            } else {
                crate::logf!("{}: renewal finished", reader.id());
            }
            reading
        }
    }
}

/// The credential file's mtime, or `None` while it is missing. Only the
/// timestamp leaves this function; the file is never read.
fn credential_mtime(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}
