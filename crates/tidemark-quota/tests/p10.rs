//! P10 integration checks: the roster has one explicit source of truth, the
//! release crate has no UI dependencies, the binary reproduces the captured Go
//! output, and the parity script fails on one changed field.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn fixture_dir() -> PathBuf {
    manifest_dir().join("tests/fixtures/parity")
}

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_tidemark-quota")
}

#[test]
fn roster_is_the_explicit_eleven() {
    // The Rust roster is the source of truth now. This literal is deliberately
    // spelled out: deleting the Go tree in P14b must not change this check.
    const EXPECTED: [&str; 11] = [
        "claude",
        "kiro",
        "codex",
        "opendesign",
        "copilot",
        "devin",
        "antigravity",
        "grokbot",
        "commandcode",
        "qoder",
        "opencode",
    ];
    assert_eq!(tidemark_quota::ITEM_ALL, EXPECTED);
}

#[test]
fn no_forbidden_ui_dependencies() {
    let text = include_str!("../Cargo.toml").to_lowercase();
    for needle in ["gpui", "d3d11", "tauri", "tidemark-native"] {
        assert!(
            !text.contains(needle),
            "Cargo.toml must not depend on {needle}"
        );
    }
}

#[test]
fn print_replay_matches_go_fixture() {
    let output = Command::new(binary())
        .args(["--print", "--replay-fixture"])
        .arg(fixture_dir().join("replay.json"))
        .output()
        .expect("run tidemark-quota");
    let want = std::fs::read(fixture_dir().join("go-print.txt")).expect("go-print.txt");
    assert_eq!(
        output.status.code(),
        Some(1),
        "print exits 1 when a row failed"
    );
    assert_eq!(
        output.stdout, want,
        "print output differs from the saved Go output"
    );
}

#[test]
fn service_replay_matches_go_snapshot() {
    let session =
        std::fs::File::open(fixture_dir().join("service-session.jsonl")).expect("session");
    let output = Command::new(binary())
        .args(["--quota-service", "--replay-fixture"])
        .arg(fixture_dir().join("replay.json"))
        .stdin(Stdio::from(session))
        .output()
        .expect("run tidemark-quota");
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8(output.stdout).expect("utf8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5, "{text}");
    let golden =
        std::fs::read_to_string(fixture_dir().join("go-snapshot.jsonl")).expect("snapshot");
    assert_eq!(
        lines[2],
        golden.trim_end_matches(['\r', '\n']),
        "settled snapshot differs from Go"
    );
}

#[test]
fn hidden_parent_reads_stdout() {
    // ProcRunner creates the child with CREATE_NO_WINDOW; its pipes must still
    // carry every row.
    let fixture = fixture_dir().join("replay.json");
    let out = tidemark_quota::proc_win::ProcRunner::new(
        binary(),
        &[
            "--print",
            "--replay-fixture",
            fixture.to_str().expect("fixture path"),
        ],
    )
    .timeout(std::time::Duration::from_secs(10))
    .run()
    .expect("spawn hidden");
    assert_eq!(
        out.code,
        1,
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).lines().count(),
        11,
        "hidden child stdout"
    );
}

#[test]
fn protocol_fixtures_cover_every_request_and_event() {
    #[derive(serde::Deserialize)]
    struct Expected {
        op: String,
        #[serde(default)]
        agents: Option<usize>,
        #[serde(default)]
        readings: Option<usize>,
    }
    #[derive(serde::Deserialize)]
    struct Case {
        name: String,
        request: String,
        done: bool,
        events: Vec<Expected>,
    }

    let text = std::fs::read_to_string(manifest_dir().join("tests/fixtures/protocol/cases.json"))
        .expect("cases.json");
    let cases: Vec<Case> = serde_json::from_str(&text).expect("protocol cases");
    let visible = tidemark_quota::schedule::Visibility::new();
    let poller = tidemark_quota::schedule::Poller::new(
        |id| tidemark_quota::Reading::new(1.0, id),
        tidemark_quota::schedule::visibility_on(&visible),
        || {},
    );
    let service = tidemark_quota::protocol::Service::with_visibility(poller, visible);
    for case in cases {
        let (events, done) = service.handle(&case.request);
        assert_eq!(done, case.done, "{}", case.name);
        assert_eq!(events.len(), case.events.len(), "{}", case.name);
        for (event, expected) in events.iter().zip(&case.events) {
            assert_eq!(event.op, expected.op, "{}", case.name);
            if let Some(agents) = expected.agents {
                assert_eq!(event.agents.len(), agents, "{}", case.name);
            }
            if let Some(readings) = expected.readings {
                assert_eq!(event.readings.len(), readings, "{}", case.name);
            }
        }
    }
}

#[test]
fn parity_script_detects_one_field_drift() {
    let script = manifest_dir().join("../../scripts/quota-parity.ps1");
    let fixtures = fixture_dir();
    let dir = tempfile::tempdir().expect("tempdir");
    let clean = dir.path().join("clean.json");
    let drift = dir.path().join("drift.json");
    let text = std::fs::read_to_string(fixtures.join("replay.json")).expect("replay.json");
    std::fs::write(&clean, &text).expect("clean copy");
    // One changed percentage in the first print row.
    let changed = text.replacen("\"used\":22", "\"used\":23", 1);
    assert_ne!(changed, text, "the fixture no longer starts with used 22");
    std::fs::write(&drift, changed).expect("drift copy");

    let run = |fixture: &Path| {
        Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .arg("-ReplayFixture")
            .arg(fixture)
            .arg("-FixtureDir")
            .arg(&fixtures)
            .env("TIDEMARK_QUOTA_BIN", binary())
            .output()
            .expect("run parity script")
    };

    let clean_run = run(&clean);
    assert!(
        clean_run.status.success(),
        "the clean fixture must pass:\n{}{}",
        String::from_utf8_lossy(&clean_run.stdout),
        String::from_utf8_lossy(&clean_run.stderr)
    );

    let drift_run = run(&drift);
    assert!(
        !drift_run.status.success(),
        "one changed field must fail the parity script:\n{}{}",
        String::from_utf8_lossy(&drift_run.stdout),
        String::from_utf8_lossy(&drift_run.stderr)
    );
    assert!(
        String::from_utf8_lossy(&drift_run.stdout).contains("FAIL"),
        "the drift run should report the failing field"
    );
}
