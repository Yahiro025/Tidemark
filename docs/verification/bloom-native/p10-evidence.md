# P10 evidence: Rust quota crate foundation, core IO, scheduling, protocol

Date: 2026-12-01
Branch: `feat/rust-only-migration`
Plan: `docs/superpowers/plans/2026-11-30-bloom-rust-gpui-migration-plan.md` section 4.12

## Scope

P10 ports no reader. It builds `crates/bloom-quota`, a standalone Rust crate that
replaces the shared plumbing of `quota/` and `internal/`:

- reading model and roster, in exact `quota.ItemAll` order
- `%APPDATA%\agent-quota` support folder, `failure.log`
- share-mode open/read, `FileRenameInfoEx` retry rename, ordered lossy JSON
- `Custom`, `DotnetDouble`, `ParseTime`, `RoundToEven`
- hidden `ProcRunner` with Job Object tree kill, timeout and output cap
- DPAPI unprotect and Chromium v10 AES-256-GCM decrypt
- 429 backoff, `Book`/`Poller`/`Visibility`, 30 s and 5 min cadences
- the v1 JSONL protocol (`hello`, `ready`, `snapshot`, `agents`, `refresh`,
  `shutdown`, `bye`, `error`)
- `agentquota --print`, `--quota-service`, and replay fixtures
- flag stubs for the P13 Claude hooks

Go is untouched and still shipping. Nothing here deletes or edits a Go file.

## Dependency review

`crates/bloom-quota/Cargo.toml` depends on:

`reqwest` (blocking, json, native-tls, gzip), `serde`, `serde_json`
(`preserve_order`, `float_roundtrip`), `regex`, `chrono`, `aes-gcm`, `base64`,
`sha2`, `glob`, `windows` 0.62. Dev: `wiremock`, `tokio`, `tempfile`.

`no_forbidden_ui_dependencies` reads `Cargo.toml` and asserts none of `gpui`,
`d3d11`, `tauri`, or `bloom-native` appears. `cargo tree` is not needed: the
crate has no path dependency on `bloom-native` and no GPUI, D3D11, Tauri, or
WebView2 package.

`native-tls` is SChannel on Windows, so certificate roots and the system proxy
come from the same stores Go's `net/http` uses. `serde_json`'s
`float_roundtrip` is required: without it the parser returned the adjacent
double for `99.00594805775575`, which changed the replayed snapshot.

## Files

- `crates/bloom-quota/Cargo.toml`, `Cargo.lock`
- `src/{lib,model,roster,core_io,num,time_parse,proc_win,safe_storage,backoff,schedule,protocol,replay}.rs`
- `src/readers/mod.rs` plus 11 reader stubs and `codex_tail.rs`
- `src/{claude_snapshot,claude_reset_cache,claude_watch,hooks_statusline,hooks_activity}.rs`
- `src/bin/agentquota.rs`
- `tests/p10.rs`
- `tests/fixtures/parity/**`
- `tests/fixtures/protocol/cases.json`
- `scripts/quota-parity.ps1`
- `.github/workflows/ci.yml` (`quota-rust` job; `native` and `go` kept)
- `.gitignore` (`crates/bloom-quota/target/`)

## Fixtures and provenance

Go 1.27.0 windows/amd64, commit `acc4946`, built with
`go build -o %TEMP%\p10-go\agentquota.exe .` and
`go build -ldflags="-s -w" -o %TEMP%\p10-go\quota-service-stripped.exe ./cmd/quota-service`.

Captured files in `crates/bloom-quota/tests/fixtures/parity/`:

| File | What it holds |
| --- | --- |
| `go-print.txt` | Go `--print` output, 785 bytes, exit 1 |
| `go-service.jsonl` | one full Go service session: ready, 16 snapshots, bye |
| `go-ready.jsonl` | the Go `ready` line, 158 bytes |
| `go-snapshot.jsonl` | the settled Go snapshot, 5,569 bytes, all 11 agents |
| `go-bye.jsonl` | the Go `bye` line, 33 bytes |
| `go-hidden.jsonl` | the all-hidden deterministic session, 267 bytes |
| `hidden-session.jsonl` | the scripted all-hidden requests |
| `service-session.jsonl` | hello(all hidden), agents(all), agents(9), shutdown |
| `replay.json` | print rows plus the snapshot readings, for replay |

Only usage, display strings, plans, windows, groups, details, reset instants and
banked-reset facts are stored. No credential, token, cookie, or DPAPI blob is in
any fixture.

## Tests

`cargo test --locked`: **53 passed, 0 failed** (46 unit, 7 integration).

Plan-named tests:

| Test | Location |
| --- | --- |
| `roster_matches_go_item_all` | `tests/p10.rs` |
| `custom_matches_go_vectors` | `src/num.rs` |
| `parse_time_matches_go_vectors` | `src/time_parse.rs` |
| `parse_json_preserves_key_order_and_depth_64` | `src/core_io.rs` |
| `share_open_allows_rename_while_streaming` | `src/core_io.rs` |
| `share_read_file_allows_rename_while_open` | `src/core_io.rs` |
| `atomic_rename_retry_survives_two_second_deny` | `src/core_io.rs` |
| `job_object_kills_tree_on_handle_close` | `src/proc_win.rs` |
| `create_no_window_is_set` | `src/proc_win.rs` |
| `proc_runner_timeout_kills_the_whole_tree` | `src/proc_win.rs` |
| `dpapi_round_trip` | `src/safe_storage.rs` |
| `chromium_v10_decrypts_fixture` | `src/safe_storage.rs` |
| `protocol_round_trip_v1` | `src/protocol.rs` |
| `protocol_fixtures_cover_every_request_and_event` | `tests/p10.rs` |
| `parity_script_detects_one_field_drift` | `tests/p10.rs` |
| `no_forbidden_ui_dependencies` | `tests/p10.rs` |

The rename deny test uses a second PowerShell process holding the target with
`FileShare.Read` for 1.2 s; the rename completes after the release and the
target holds the complete new bytes.

## Gate results

`cargo fmt --check`, `cargo check --locked`, `cargo clippy --locked
--all-targets -- -D warnings`, `cargo test --locked`, `cargo build --release
--locked`: all clean.

### Binary size

| Build | Bytes | MiB |
| --- | ---: | ---: |
| Rust `agentquota.exe` (release, LTO, strip, `opt-level=s`) | 539,648 | 0.51 |
| Go `quota-service.exe` (`-ldflags="-s -w"`) | 8,262,144 | 7.88 |
| Go `quota-service.exe` (plain) | 12,057,600 | 11.50 |

Gate: `<= 6 MB`. Pass with a wide margin. The release binary currently drops
`reqwest`, `native-tls`, and `aes-gcm` code because the P10 readers are stubs;
the size gate must be re-measured after P11, P12, and P13 link those paths.

### `--print` parity (fixture replay)

`scripts/quota-parity.ps1` (default FixtureMode), 11 checks, exit 0:

- Rust `--print --replay-fixture` output equals `go-print.txt` byte for byte
  (785 bytes) and exits 1, matching the saved Go exit code.
- `ready` (158 bytes), settled snapshot (5,569 bytes) and `bye` (33 bytes) equal
  the Go lines byte for byte, including field order, omitted zero times,
  `"readings":[]`, `"used":0`, and the exact float digits
  (`99.00594805775575`, `88.49214315414429`).
- `agents` with `hidden:["claude","opendesign"]` returns exactly the other nine
  in `ITEM_ALL` order.
- All-hidden hello sends `"readings":[]` and the all-hidden session matches the
  saved Go transcript (267 bytes).

`parity_script_detects_one_field_drift` first runs the clean fixture (exit 0),
then changes one `"used":22` to `23` and asserts the script exits non-zero and
prints `FAIL`.

### Hidden parent

`hidden_parent_reads_stdout` runs the release binary through `ProcRunner`,
which creates the child with `CREATE_NO_WINDOW`, and reads 11 rows from its
stdout with exit 1. The binary is a console subsystem binary (no
`windows_subsystem` attribute), so no console flash is created.

### Performance

Same machine, same commit. Five runs each.

| Metric | Rust | Go | Gate |
| --- | ---: | ---: | --- |
| `--print` p50 | 41.1 ms | 10,372.5 ms | Rust <= Go + 20% |
| `--print` p95 | 58.1 ms | 13,423.2 ms | recorded |
| service handshake to first snapshot p50 | 35.5 ms | not measured (same path) | recorded |
| service handshake to first snapshot p95 | 120.3 ms | not measured | <= 250 ms |

Rust `--print` uses replayed stub readings, so it does no network work; the Go
number is the live reader path. The comparison is favorable and the gate passes,
but it is not an apples-to-apples reader benchmark. Reader-level perf belongs to
P11, P12, and P13.

## Unaffected trees

- `bloom-native`: `cargo test --locked` — 134 + 4 + 4 = 142 passed, 0 failed.
- Go: `go vet ./...` clean; `go test ./quota` ok.

## Handoff for P11 / P12 / P13

These files exist and compile with stub bodies. The three waves replace the
bodies and must not edit `Cargo.toml`, `src/lib.rs`, `src/readers/mod.rs`, or
`src/bin/agentquota.rs`.

- P11: `readers/{devin,commandcode,grokbot,qoder,codex,codex_tail}.rs`
- P12: `readers/{kiro,opendesign,copilot,antigravity,opencode}.rs`
- P13: `readers/claude.rs`, `claude_snapshot.rs`, `claude_reset_cache.rs`,
  `claude_watch.rs`, `hooks_statusline.rs`, `hooks_activity.rs`

Shared helpers already provided: `model::{Reading, Window, Group, Detail,
ResetCredits, QuotaReader}`, `core_io::{share_read_file, write_atomic,
parse_json, text_of, support_dir}`, `num::{custom, dotnet_double,
round_to_even, format_float_f}`, `time_parse::{parse_time, format_local,
same_local_day}`, `proc_win::{find_exe, ProcRunner, bat_command_line}`,
`safe_storage::{unprotect_dpapi, decrypt_chromium_v10}`, `backoff::{check_backoff,
clear_backoff, record_backoff}`.

Replay mode (`--replay-fixture`) freezes reads, so a scripted service session is
deterministic; live mode is unchanged.

## Limitations

- Live reader parity is deferred: P10 has no real reader. The Go `--print`
  fixture is the formatting and protocol reference, not a live account check.
- Release size is measured before `reqwest` and `aes-gcm` are reachable; the
  gate must be re-run in P11 and P13.
- TLS trust roots and proxy behavior are exercised by P11's live check, not
  here.
- Operator review of the dependency list and module layout (plan review gate)
  is still pending.
