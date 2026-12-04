//! P12 CLI reader checks: every CLI goes through `ProcRunner`, each reader is
//! driven by a fake `.cmd` on disk, and the process runner's timeout, output cap
//! and batch quoting are proven against real children.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeZone, Utc};

use tidemark_quota::proc_win::{bat_command_line, process_alive, quote_bat_arg, ProcRunner};
use tidemark_quota::readers::{antigravity, copilot, kiro, opencode, opendesign};
use tidemark_quota::time_parse::format_local;

fn cli_fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/cli")
        .join(name)
}

fn matrix_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 13, 12, 0, 0).unwrap()
}

fn opencode_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 19, 12, 0, 0).unwrap()
}

fn type_line(path: &Path) -> String {
    format!("type \"{}\"", path.display())
}

fn write_script(dir: &Path, name: &str, lines: &[String]) -> PathBuf {
    let path = dir.join(name);
    let mut body = String::from("@echo off\r\n");
    for line in lines {
        body.push_str(line);
        body.push_str("\r\n");
    }
    fs::write(&path, body).expect("write fake cli");
    path
}

fn version_dispatch(usage: &[String]) -> Vec<String> {
    let mut lines = vec![
        "if \"%1\"==\"--version\" goto version".to_string(),
        "if not \"%1\"==\"-p\" exit /b 8".to_string(),
        "if not \"%2\"==\"/usage\" exit /b 8".to_string(),
        "if not \"%3\"==\"--output-format\" exit /b 8".to_string(),
        "if not \"%4\"==\"json\" exit /b 8".to_string(),
        "if not \"%5\"==\"--print-timeout\" exit /b 8".to_string(),
        "if not \"%6\"==\"20s\" exit /b 8".to_string(),
        "if not \"%7\"==\"\" exit /b 8".to_string(),
    ];
    lines.extend_from_slice(usage);
    lines.push(":version".to_string());
    lines.push("echo 1.3.4".to_string());
    lines.push("exit /b 0".to_string());
    lines
}

#[test]
fn kiro_fake_cli_matrix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = cli_fixture("kiro_usage.txt");

    let exact = write_script(dir.path(), "exact.cmd", &[type_line(&fixture)]);
    let reading = kiro::read_with(&exact, matrix_now());
    assert_eq!(reading.used, Some(42.0));
    assert_eq!(
        reading.detail,
        "KIRO FREE · 21 of 50 credits · resets 10/01"
    );

    let stderr_only = write_script(
        dir.path(),
        "stderr.cmd",
        &[format!("{} 1>&2", type_line(&fixture))],
    );
    assert_eq!(kiro::read_with(&stderr_only, matrix_now()).used, Some(42.0));

    let empty = write_script(dir.path(), "empty.cmd", &["exit /b 0".to_string()]);
    assert_eq!(
        kiro::read_with(&empty, matrix_now()).detail,
        "Couldn’t read kiro-cli’s usage report."
    );

    let failed = write_script(dir.path(), "failed.cmd", &["exit /b 3".to_string()]);
    let reading = kiro::read_with(&failed, matrix_now());
    assert!(!reading.ok());
    assert_eq!(reading.detail, "Couldn’t read kiro-cli’s usage report.");
}

#[test]
fn opendesign_fake_cli_matrix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = cli_fixture("opendesign_billing.json");

    let exact = write_script(dir.path(), "exact.cmd", &[type_line(&fixture)]);
    let reading = opendesign::read_with(&exact, "ws_1", matrix_now());
    let used = reading.used.expect("reading");
    assert!((used - 12580.0 / 50000.0 * 100.0).abs() < 0.001);

    // Vela's billing JSON is read from stdout only; stderr is diagnostics.
    let stderr_only = write_script(
        dir.path(),
        "stderr.cmd",
        &[format!("{} 1>&2", type_line(&fixture))],
    );
    assert_eq!(
        opendesign::read_with(&stderr_only, "ws_1", matrix_now()).detail,
        "Open Design didn’t return a coding plan."
    );

    let empty = write_script(dir.path(), "empty.cmd", &["exit /b 0".to_string()]);
    assert_eq!(
        opendesign::read_with(&empty, "ws_1", matrix_now()).detail,
        "Open Design didn’t return a coding plan."
    );

    let failed = write_script(
        dir.path(),
        "failed.cmd",
        &["echo boom 1>&2".to_string(), "exit /b 3".to_string()],
    );
    assert_eq!(
        opendesign::read_with(&failed, "ws_1", matrix_now()).detail,
        "Open Design’s billing command failed."
    );

    // The live path asks the CLI for its workspace, then bills exactly that
    // one; Open Design's own data folder is never needed.
    let vela = write_script(
        dir.path(),
        "vela.cmd",
        &[
            "if \"%1\"==\"team-projects\" goto workspace".to_string(),
            "if not \"%4\"==\"ws_live\" exit /b 9".to_string(),
            type_line(&fixture),
            "exit /b 0".to_string(),
            ":workspace".to_string(),
            "echo {\"workspaceId\":\"ws_live\",\"projects\":[]}".to_string(),
        ],
    );
    let used = opendesign::read_cli(&vela, matrix_now())
        .used
        .expect("reading");
    assert!((used - 12580.0 / 50000.0 * 100.0).abs() < 0.001);

    let signed_out = write_script(
        dir.path(),
        "signed-out.cmd",
        &[
            "echo Error: 401 unauthorized 1>&2".to_string(),
            "exit /b 1".to_string(),
        ],
    );
    assert_eq!(
        opendesign::read_cli(&signed_out, matrix_now()).detail,
        "Sign in to Open Design first."
    );
    assert_eq!(
        opendesign::read_cli(&empty, matrix_now()).detail,
        "Open Design has no workspace yet — open it once."
    );
}

#[test]
fn copilot_fake_cli_matrix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = cli_fixture("copilot_user.json");

    let exact = write_script(dir.path(), "exact.cmd", &[type_line(&fixture)]);
    let reading = copilot::read_with(&exact, matrix_now());
    let used = reading.used.expect("reading");
    assert!((13.0..14.0).contains(&used), "{used}");
    assert!(reading.detail.contains("Individual"), "{}", reading.detail);

    let stderr_only = write_script(
        dir.path(),
        "stderr.cmd",
        &[format!("{} 1>&2", type_line(&fixture))],
    );
    let reading = copilot::read_with(&stderr_only, matrix_now());
    assert!(reading.ok());
    assert!(reading.detail.contains("premium"), "{}", reading.detail);

    let empty = write_script(dir.path(), "empty.cmd", &["exit /b 0".to_string()]);
    assert_eq!(
        copilot::read_with(&empty, matrix_now()).detail,
        "Copilot's answer couldn't be read."
    );

    let failed = write_script(dir.path(), "failed.cmd", &["exit /b 3".to_string()]);
    assert_eq!(
        copilot::read_with(&failed, matrix_now()).detail,
        "Copilot's answer couldn't be read."
    );

    // gh 2.102 prints the status line for a revoked token; the reader must
    // name the real remedy instead of claiming Copilot reported no usage.
    let revoked = write_script(
        dir.path(),
        "revoked.cmd",
        &[
            "echo HTTP/2.0 401 Unauthorized".to_string(),
            "echo.".to_string(),
            "exit /b 1".to_string(),
        ],
    );
    let reading = copilot::read_with(&revoked, matrix_now());
    assert!(!reading.ok());
    assert!(!reading.sign_in_expired, "gh cannot renew unattended");
    assert_eq!(
        reading.detail,
        "GitHub refused gh’s sign-in — run gh auth login to renew it."
    );
}

static AGY_LOCK: Mutex<()> = Mutex::new(());

fn agy_guard() -> MutexGuard<'static, ()> {
    let guard = AGY_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    antigravity::reset_unsupported_latch();
    guard
}

#[test]
fn antigravity_fake_cli_matrix() {
    let _guard = agy_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = cli_fixture("antigravity_usage.jsonl");

    let exact = write_script(
        dir.path(),
        "exact.cmd",
        &version_dispatch(&[type_line(&fixture), "exit /b 0".to_string()]),
    );
    let reading = antigravity::read_with(&exact, matrix_now());
    assert_eq!(reading.used, Some(25.0));
    assert!(
        reading.detail.contains("Gemini Models weekly 25%"),
        "{}",
        reading.detail
    );

    let stderr_only = write_script(
        dir.path(),
        "stderr.cmd",
        &version_dispatch(&[
            format!("{} 1>&2", type_line(&fixture)),
            "exit /b 0".to_string(),
        ]),
    );
    assert_eq!(
        antigravity::read_with(&stderr_only, matrix_now()).detail,
        "Antigravity CLI didn't report a readable quota."
    );

    let empty = write_script(
        dir.path(),
        "empty.cmd",
        &version_dispatch(&["exit /b 0".to_string()]),
    );
    assert_eq!(
        antigravity::read_with(&empty, matrix_now()).detail,
        "Antigravity CLI didn't report a readable quota."
    );

    let failed = write_script(
        dir.path(),
        "failed.cmd",
        &version_dispatch(&["exit /b 3".to_string()]),
    );
    assert!(antigravity::read_with(&failed, matrix_now())
        .detail
        .contains("exit 3"));
}

#[test]
fn opencode_fake_cli_matrix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = cli_fixture("opencode_limits.json");

    let exact = write_script(dir.path(), "exact.cmd", &[type_line(&fixture)]);
    let reading = opencode::read_with(&exact, opencode_now());
    assert_eq!(reading.used, Some(61.0));
    assert_eq!(reading.plan, "Example Workspace");

    let stderr_only = write_script(
        dir.path(),
        "stderr.cmd",
        &[format!("{} 1>&2", type_line(&fixture))],
    );
    let reading = opencode::read_with(&stderr_only, opencode_now());
    assert_eq!(reading.used, Some(61.0), "{}", reading.detail);

    let empty = write_script(dir.path(), "empty.cmd", &["exit /b 0".to_string()]);
    assert_eq!(
        opencode::read_with(&empty, opencode_now()).detail,
        "OpenCode’s answer couldn’t be read."
    );

    let failed = write_script(dir.path(), "failed.cmd", &["exit /b 3".to_string()]);
    assert_eq!(
        opencode::read_with(&failed, opencode_now()).detail,
        "OpenCode’s answer couldn’t be read."
    );
}

#[test]
fn kiro_parse_handles_plan_bar_reset_and_credit_blocks() {
    let output = "\x1b[1m┃  | KIRO FREE ┃\n┃ Monthly credits: ┃\n┃ ████████ 42% (resets on 10/01) ┃\n┃ (21.00 of 50 covered in plan) ┃\n";
    let reading = kiro::parse_kiro(output);
    assert_eq!(reading.used, Some(42.0));
    assert_eq!(
        reading.detail,
        "KIRO FREE · 21 of 50 credits · resets 10/01"
    );
    assert_eq!(reading.plan, "KIRO FREE");
    assert_eq!(reading.summary, "21 of 50 credits");
    assert_eq!(reading.reset_label, "10/01");
    assert_eq!(reading.details[0].label, "Credits");
    assert_eq!(reading.details[0].value, "21 of 50 credits");
    assert_eq!(reading.details[0].reset_text, "10/01");
    assert_eq!(reading.details[1].label, "Plan credits remaining");
    assert_eq!(reading.details[1].value, "29");
    // The credit line is the fallback when a release drops the bar.
    assert_eq!(
        kiro::parse_kiro("(10.5 of 50 covered in plan)").used,
        Some(21.0)
    );
}

#[test]
fn opendesign_computes_both_windows_from_used_and_limit() {
    let text = fs::read_to_string(cli_fixture("opendesign_billing.json")).expect("fixture");
    let now = Utc.with_ymd_and_hms(2026, 11, 15, 6, 17, 13).unwrap();
    let reading = opendesign::parse_billing(&text, now).expect("reading");
    let used = reading.used.expect("used");
    assert!((used - 12580.0 / 50000.0 * 100.0).abs() < 0.001);
    assert_eq!(reading.plan, "Go");
    assert_eq!(reading.windows[0].label, "5h");
    assert_eq!(reading.windows[1].label, "week");
    assert!((reading.windows[0].used - 25.16).abs() < 0.001);
    assert!((reading.windows[1].used - 22897.0 / 150000.0 * 100.0).abs() < 0.001);
    let five = Utc.with_ymd_and_hms(2026, 11, 15, 6, 46, 2).unwrap();
    let week = Utc.with_ymd_and_hms(2026, 11, 21, 10, 46, 2).unwrap();
    assert_eq!(reading.reset5h, Some(five));
    assert_eq!(reading.details[0].label, "5h");
    assert_eq!(reading.details[0].value, "25% used");
    assert_eq!(reading.details[0].reset_at, Some(five));
    assert_eq!(reading.details[1].label, "Week");
    assert_eq!(reading.details[1].value, "15% used");
    assert_eq!(reading.details[1].reset_at, Some(week));
    assert_eq!(reading.details[2].label, "5h credits remaining");
    assert_eq!(reading.details[2].value, "37420");
    assert_eq!(reading.details[3].label, "Week credits remaining");
    assert_eq!(reading.details[3].value, "127103");
    let want = format!(
        "5h 25% · week 15% · as of {} · resets {}",
        format_local(now, "d MMM HH:mm"),
        format_local(five, "HH:mm")
    );
    assert_eq!(reading.detail, want);
}

#[test]
fn copilot_all_unlimited_is_zero_and_unlimited() {
    let reading = copilot::parse_copilot(
        r#"{"plan":"individual","quota_snapshots":{"chat":{"unlimited":true}}}"#,
        Utc::now(),
    );
    assert_eq!(reading.used, Some(0.0));
    assert_eq!(reading.detail, "Individual · Unlimited");
    assert_eq!(reading.summary, "Unlimited");
    assert_eq!(reading.details[0].value, "Unlimited");
}

#[test]
fn antigravity_rejects_old_version() {
    let _guard = agy_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("calls.txt");
    let script = write_script(
        dir.path(),
        "old.cmd",
        &[
            "if \"%1\"==\"--version\" goto version".to_string(),
            format!(">>\"{}\" echo usage", marker.display()),
            "exit /b 0".to_string(),
            ":version".to_string(),
            "echo 1.1.10".to_string(),
            "exit /b 0".to_string(),
        ],
    );
    let reading = antigravity::read_with(&script, matrix_now());
    assert!(!reading.ok());
    assert!(reading.detail.contains("1.1.11"), "{}", reading.detail);
    let ran = fs::read(&marker).unwrap_or_default();
    assert!(ran.is_empty(), "old version still ran /usage: {ran:?}");
}

#[test]
fn antigravity_kills_at_512_kib() {
    let _guard = agy_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    // `cmd` echo through a pipe is slow; `type` of one large file trips the cap
    // in milliseconds, so the assertion is about the cap and not the producer.
    let big = dir.path().join("big.txt");
    fs::write(&big, "A".repeat(1 << 20)).expect("big fixture");
    let script = write_script(
        dir.path(),
        "huge.cmd",
        &version_dispatch(&[type_line(&big), "exit /b 0".to_string()]),
    );
    let started = Instant::now();
    let reading = antigravity::read_with(&script, matrix_now());
    assert!(!reading.ok());
    assert!(
        reading.detail.contains("too much output"),
        "{}",
        reading.detail
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the cap did not stop the child promptly: {:?}",
        started.elapsed()
    );
}

#[test]
fn antigravity_rejects_model_turn() {
    let _guard = agy_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("calls.txt");
    let script = write_script(
        dir.path(),
        "turn.cmd",
        &[
            "if \"%1\"==\"--version\" goto version".to_string(),
            format!(">>\"{}\" echo usage", marker.display()),
            "echo {\"status\":\"SUCCESS\",\"num_turns\":1,\"conversation_id\":\"spent-a-turn\",\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[{\"name\":\"Gemini Models\",\"buckets\":[{\"id\":\"x\",\"remaining_fraction\":0.9}]}]}}}".to_string(),
            "exit /b 0".to_string(),
            ":version".to_string(),
            "echo 1.3.4".to_string(),
            "exit /b 0".to_string(),
        ],
    );
    let reading = antigravity::read_with(&script, matrix_now());
    assert!(!reading.ok());
    assert!(reading.detail.contains("model turn"), "{}", reading.detail);
    let calls = fs::read_to_string(&marker).expect("marker");
    assert_eq!(calls.lines().count(), 1);

    let again = antigravity::read_with(&script, matrix_now());
    assert!(!again.ok());
    assert!(again.detail.contains("model turn"), "{}", again.detail);
    let calls = fs::read_to_string(&marker).expect("marker");
    assert_eq!(calls.lines().count(), 1, "the latch ran agy again");
}

#[test]
fn antigravity_retries_unavailable_once() {
    let _guard = agy_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    let calls = dir.path().join("calls.txt");
    let done = dir.path().join("done.txt");
    let success = r#"{"status":"SUCCESS","num_turns":0,"conversation_id":"","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.75}]}]}}}"#;
    let script = write_script(
        dir.path(),
        "retry.cmd",
        &[
            "if \"%1\"==\"--version\" goto version".to_string(),
            format!("if exist \"{}\" goto recovered", done.display()),
            format!(">>\"{}\" echo usage", calls.display()),
            format!(">>\"{}\" echo first", done.display()),
            "echo {\"status\":\"ERROR\",\"error\":\"backend service unavailable (code 503)\"}"
                .to_string(),
            "exit /b 1".to_string(),
            ":recovered".to_string(),
            format!(">>\"{}\" echo usage", calls.display()),
            format!("echo {success}"),
            "exit /b 0".to_string(),
            ":version".to_string(),
            "echo 1.3.4".to_string(),
            "exit /b 0".to_string(),
        ],
    );
    let reading = antigravity::read_with(&script, matrix_now());
    assert_eq!(reading.used, Some(25.0), "{}", reading.detail);
    let count = fs::read_to_string(&calls).expect("calls");
    assert_eq!(count.lines().count(), 2, "expected exactly one retry");
}

#[test]
fn opencode_slices_braces_around_json_noise() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = cli_fixture("opencode_limits.json");
    let script = write_script(
        dir.path(),
        "noisy.cmd",
        &[
            "echo warning: new version available".to_string(),
            type_line(&fixture),
            "echo done".to_string(),
        ],
    );
    let reading = opencode::read_with(&script, opencode_now());
    assert!(reading.ok(), "{}", reading.detail);
    assert_eq!(reading.plan, "Example Workspace");
    assert_eq!(reading.used, Some(61.0));
}

#[test]
fn opencode_picks_busiest_window() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = cli_fixture("opencode_limits.json");
    let script = write_script(dir.path(), "exact.cmd", &[type_line(&fixture)]);
    let reading = opencode::read_with(&script, opencode_now());
    assert_eq!(reading.used, Some(61.0));
    assert!(
        reading
            .detail
            .starts_with("Example Workspace · 5h 43% · week 61% · month 30%"),
        "{}",
        reading.detail
    );
    assert_eq!(reading.windows.len(), 3);
    assert_eq!(reading.details.len(), 3);
    assert_eq!(reading.details[1].label, "Week");
    assert_eq!(reading.details[1].value, "61% used");
    assert!(reading.reset5h.is_some());
}

#[test]
fn proc_runner_timeout_kills_the_whole_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pid_file = dir.path().join("grandchild.pid");
    let script = write_script(
        dir.path(),
        "tree.cmd",
        &[format!(
            "powershell -NoProfile -Command \"$p = Start-Process -PassThru -NoNewWindow ping -ArgumentList '-n','60','127.0.0.1'; Set-Content -Path '{}' -Value $p.Id; Wait-Process -Id $p.Id\"",
            pid_file.display()
        )],
    );
    let started = Instant::now();
    let out = ProcRunner::new(&script, &[])
        .timeout(Duration::from_secs(10))
        .run()
        .expect("spawn");
    assert!(out.timed_out, "expected a timeout");
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "tree kill was not prompt: {:?}",
        started.elapsed()
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    let pid = loop {
        if let Ok(text) = fs::read_to_string(&pid_file) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                break pid;
            }
        }
        assert!(
            Instant::now() < deadline,
            "the grandchild never wrote its pid"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    while process_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!process_alive(pid), "grandchild {pid} survived the job");
}

#[test]
fn proc_runner_output_cap_kills_the_child() {
    let out = ProcRunner::new(
        "cmd.exe",
        &["/c", "for /L %i in (1,1,100000) do @echo 0123456789"],
    )
    .timeout(Duration::from_secs(30))
    .output_cap(1024)
    .run()
    .expect("spawn");
    assert!(out.overflow, "expected the cap to trip");
    assert!(out.stdout.len() <= 1024, "{} bytes", out.stdout.len());
    assert!(!out.timed_out);
}

#[test]
fn bat_argument_quoting_matches_std() {
    assert_eq!(quote_bat_arg("plain").unwrap(), "plain");
    assert_eq!(quote_bat_arg("with space").unwrap(), "\"with space\"");
    assert_eq!(quote_bat_arg("").unwrap(), "\"\"");
    assert_eq!(quote_bat_arg("a\"b").unwrap(), "\"a\"\"b\"");
    assert_eq!(quote_bat_arg("a%b").unwrap(), "\"a%%cd:~,%b\"");
    assert_eq!(quote_bat_arg("trailing\\").unwrap(), "\"trailing\\\"");
    assert!(quote_bat_arg("a\rb").is_err());
    assert!(quote_bat_arg("a\nb").is_err());
    assert!(quote_bat_arg("a\0b").is_err());
    assert!(bat_command_line("a\"b.cmd", &[]).is_err());
    assert!(bat_command_line("a.cmd", &["x\ny".into()]).is_err());
    assert_eq!(
        bat_command_line("C:\\a b\\x.cmd", &["one".into()]).unwrap(),
        "cmd.exe /e:ON /v:OFF /d /c \"\"C:\\a b\\x.cmd\" one\""
    );
}

/// `%TIME%` (`HH:MM:SS.cc`, blank-padded hour) to centiseconds past midnight.
fn time_cs(stamp: &str) -> u64 {
    let parts: Vec<&str> = stamp.trim().split(':').collect();
    let hour: u64 = parts[0].trim().parse().expect("hour");
    let minute: u64 = parts[1].parse().expect("minute");
    let sec: Vec<&str> = parts[2].split('.').collect();
    let whole: u64 = sec[0].parse().expect("second");
    let frac_text = sec.get(1).unwrap_or(&"0");
    let frac: u64 = frac_text[..2.min(frac_text.len())].parse().unwrap_or(0);
    ((hour * 60 + minute) * 60 + whole) * 100 + frac
}

#[test]
fn proc_runner_never_exceeds_two_children() {
    let dir = tempfile::tempdir().expect("tempdir");
    // One log per child: two cmd.exe appends to one file can collide and drop
    // a line, which would fail the count for a reason unrelated to the cap.
    let logs: Vec<PathBuf> = (0..3)
        .map(|i| dir.path().join(format!("span-{i}.txt")))
        .collect();
    let script = write_script(
        dir.path(),
        "span.cmd",
        &[
            "echo start %TIME%>>\"%~1\"".to_string(),
            "ping -n 3 127.0.0.1 >nul".to_string(),
            "echo end %TIME%>>\"%~1\"".to_string(),
        ],
    );
    let started = Instant::now();
    let handles: Vec<_> = logs
        .iter()
        .map(|log| {
            let script = script.clone();
            let log = log.display().to_string();
            thread::spawn(move || {
                ProcRunner::new(&script, &[&log])
                    .timeout(Duration::from_secs(30))
                    .run()
            })
        })
        .collect();
    for handle in handles {
        let out = handle.join().expect("thread").expect("spawn");
        assert_eq!(out.code, 0);
        assert!(!out.timed_out);
    }
    // Three ~2 s children behind two permits take ~4 s, never ~2 s.
    assert!(
        started.elapsed() >= Duration::from_secs(3),
        "no queueing happened"
    );

    let mut events = Vec::new();
    for log in &logs {
        for line in fs::read_to_string(log).expect("log").lines() {
            let (kind, stamp) = line.split_once(' ').unwrap_or(("", ""));
            events.push((time_cs(stamp), if kind == "start" { 1 } else { -1 }));
        }
    }
    assert_eq!(events.len(), 6, "{events:?}");
    events.sort();
    let (mut depth, mut top) = (0, 0);
    for (_, delta) in events {
        depth += delta;
        top = top.max(depth);
    }
    assert!(top <= 2, "three children ran at once");
}

#[test]
fn proc_runner_wait_does_not_consume_the_timeout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let holder = write_script(
        dir.path(),
        "holder.cmd",
        &["ping -n 4 127.0.0.1 >nul".to_string()],
    );
    let holders: Vec<_> = (0..2)
        .map(|_| {
            let holder = holder.clone();
            thread::spawn(move || {
                ProcRunner::new(&holder, &[])
                    .timeout(Duration::from_secs(30))
                    .run()
            })
        })
        .collect();
    // Both holders take the two permits before the waiter arrives.
    thread::sleep(Duration::from_secs(1));
    let started = Instant::now();
    let out = ProcRunner::new("cmd.exe", &["/c", "echo", "ok"])
        .timeout(Duration::from_secs(1))
        .run()
        .expect("spawn");
    let waited = started.elapsed();
    assert!(!out.timed_out, "the permit wait ate the child timeout");
    assert_eq!(out.code, 0);
    // The waiter queued ~2 s behind the holders; had the wait counted, the
    // 1 s deadline would have fired before the instant child ran.
    assert!(waited >= Duration::from_millis(1500), "never queued");
    for holder in holders {
        assert!(!holder.join().expect("thread").expect("spawn").timed_out);
    }
}

#[test]
fn copilot_etag_304_replays_the_cache() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = cli_fixture("copilot_user.json");
    let hits = dir.path().join("hits.txt");
    let script = write_script(
        dir.path(),
        "gh.cmd",
        &[
            "echo %* | findstr /C:\"If-None-Match: etag-1\" >nul".to_string(),
            "if not errorlevel 1 goto notmodified".to_string(),
            "echo HTTP/1.1 200 OK".to_string(),
            "echo Etag: etag-1".to_string(),
            "echo.".to_string(),
            type_line(&fixture),
            "exit /b 0".to_string(),
            ":notmodified".to_string(),
            format!("echo hit>>\"{}\"", hits.display()),
            "echo HTTP/1.1 304 Not Modified".to_string(),
            "echo Etag: etag-1".to_string(),
            "echo.".to_string(),
            "exit /b 0".to_string(),
        ],
    );
    let first = copilot::read_with(&script, matrix_now());
    assert!(first.ok(), "{}", first.detail);
    let second_at = matrix_now() + chrono::Duration::days(30);
    let second = copilot::read_with(&script, second_at);
    assert!(second.ok(), "{}", second.detail);
    assert_eq!(second.used, first.used);
    assert_eq!(second.observed_at, Some(second_at));
    assert!(first.observed_at < second.observed_at, "no replay happened");
    let hits = fs::read_to_string(&hits).expect("hits");
    assert_eq!(hits.lines().count(), 1, "second read missed the cache");
}

#[test]
fn opendesign_caches_the_workspace_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = cli_fixture("opendesign_billing.json");
    let calls = dir.path().join("calls.txt");
    let down = dir.path().join("down.txt");
    let vela = write_script(
        dir.path(),
        "vela.cmd",
        &[
            "if \"%1\"==\"team-projects\" goto workspace".to_string(),
            format!("echo preflight>>\"{}\"", calls.display()),
            format!("if exist \"{}\" goto outage", down.display()),
            type_line(&fixture),
            "exit /b 0".to_string(),
            ":outage".to_string(),
            "echo boom 1>&2".to_string(),
            "exit /b 3".to_string(),
            ":workspace".to_string(),
            format!("echo list>>\"{}\"", calls.display()),
            "echo {\"workspaceId\":\"ws_cached\",\"projects\":[]}".to_string(),
        ],
    );
    let first = opendesign::read_cli(&vela, matrix_now());
    assert!(first.ok(), "{}", first.detail);
    let second = opendesign::read_cli(&vela, matrix_now());
    assert!(second.ok(), "{}", second.detail);
    assert_eq!(first.used, second.used);

    // A failed preflight forgets the workspace, so the next read lists again.
    fs::write(&down, "outage").expect("outage flag");
    assert!(!opendesign::read_cli(&vela, matrix_now()).ok());
    fs::remove_file(&down).expect("outage over");
    let last = opendesign::read_cli(&vela, matrix_now());
    assert!(last.ok(), "{}", last.detail);

    let log = fs::read_to_string(&calls).expect("calls");
    assert_eq!(
        log.lines().filter(|line| *line == "list").count(),
        2,
        "{log}"
    );
    assert_eq!(
        log.lines().filter(|line| *line == "preflight").count(),
        4,
        "{log}"
    );
}

#[test]
fn kiro_ok_reading_carries_observed_at() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = cli_fixture("kiro_usage.txt");
    let exact = write_script(dir.path(), "exact.cmd", &[type_line(&fixture)]);
    let now = matrix_now();
    let reading = kiro::read_with(&exact, now);
    assert!(reading.ok(), "{}", reading.detail);
    assert_eq!(reading.observed_at, Some(now));
}
