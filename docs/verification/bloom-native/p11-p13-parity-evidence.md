# P11, P12, and P13 combined verification evidence

Date: 2026-12-01
Branch: `feat/rust-only-migration`
Crate: `crates/bloom-quota`
Host: Windows, 12th Gen Intel Core i5-12600HX, Go 1.27 toolchain present
(used only to build the comparison binaries; no Go file was changed).

This record covers the HTTP and DPAPI readers (P11), the CLI readers (P12),
and the Claude reader, caches, watcher, and hooks (P13) together. Every command
below ran on this machine. Nothing was inferred from a previous wave.

## 1. Build, lint, and test

Run inside `crates/bloom-quota/`. Every Cargo command used
`CARGO_BUILD_JOBS=1`.

| Step | Command | Result |
| --- | --- | --- |
| Format | `cargo fmt --all -- --check` | clean |
| Check | `cargo check --locked --all-targets` | clean, 16.60 s |
| Clippy | `cargo clippy --locked --all-targets -- -D warnings` | clean after one fix |
| Tests | `cargo test --locked` | 203 passed, 0 failed |
| Release | `cargo build --release --locked` | clean, 1 m 41 s |

One Clippy finding was fixed before the release build: a `needless_borrow` in
a randomized test case in `src/readers/codex_tail.rs` (line 1179). It was a
test-only style error and changed no behavior.

Test counts per suite:

| Suite | Tests |
| --- | --- |
| `src/lib.rs` unit tests | 101 |
| `tests/p10.rs` | 7 |
| `tests/readers_http.rs` | 47 |
| `tests/readers_cli.rs` | 17 |
| `tests/readers_claude.rs` | 20 |
| `tests/hooks_statusline.rs` | 6 |
| `tests/hooks_activity.rs` | 5 |
| `src/bin/agentquota.rs` | 0 |
| Doc tests | 0 |
| **Total** | **203** |

The 101 unit tests include the P10 foundation, the P11 parsers and tail
window, the P12 parser and process-runner cases, and the P13 cache,
snapshot, watcher, and hook implementation tests that live in the library.

## 2. Release binary size

| Artifact | Bytes | MiB |
| --- | ---: | ---: |
| Rust `agentquota.exe` (release, LTO, strip) | 3,799,552 | 3.62 |
| Go `quota-service.exe` (`-ldflags="-s -w"`) | 8,262,144 | 7.88 |
| Go `agentquota.exe` (`-ldflags="-s -w"`) | 12,902,912 | 12.31 |

The Rust helper is 3.62 MiB against the 6 MB gate, and 4.26 MiB smaller than
the shipping Go service.

## 3. Fixture parity

`powershell -ExecutionPolicy Bypass -File scripts/quota-parity.ps1` with
`BLOOM_GO_BIN` set to the temporary Go build:

- `--print` replay output matches the saved Go bytes, 785 bytes, exit code 1.
- The replayed service writes the expected 5 lines.
- The ready line, settled snapshot, and bye line are byte-identical.
- The all-hidden session sends `readings: []`; the hidden subset removes
  exactly `claude` and `opendesign` in order.
- The deterministic all-hidden session is byte-identical, 267 bytes.
- **Result: parity clean, 11 checks.**

Fixture mode argument: the script reads `$env:BLOOM_GO_BIN` when `-GoBin` is
not passed. No parameter was changed for this run.

## 4. Live 11-reader parity

Both binaries ran back to back on this real machine on 2026-12-01 at about
16:00 local time. `--print` output was byte-identical line for line
(`Compare-Object` returned nothing). Both exited 1 because two readers are
unavailable on this machine; that is the documented "any reader failed" exit.

| ID | Go output | Rust output | Match |
| --- | --- | --- | --- |
| claude | `22%` — `Pro · 5h 0% · week 22% · resets 4 Dec 12:00` | same | yes |
| kiro | `—` — `kiro-cli isn’t installed or isn’t on PATH.` | same | yes |
| codex | `34%` — `5h 4% · week 34% · as of 1 Dec 15:58 · resets 17:44` | same | yes |
| opendesign | `62%` — `5h 4% · week 62% · as of 1 Dec 15:58 · resets 20:46` | same | yes |
| copilot | `0%` — `Individual · premium 0% · resets 1 Jan` | same | yes |
| devin | `—` — `Devin isn't signed in.` | same | yes |
| antigravity | `37%` — `Gemini Models weekly 11% · Gemini Models 5h 37% · Claude and GPT models weekly 0% · Claude and GPT models 5h 0% · resets 19:05` | same | yes |
| grokbot | `66%` — `Premium · 66% of week · resets 1 Dec` | same | yes |
| commandcode | `99%` — `Go · 5h 0% · week 0% · month 99% · resets 3 Dec 01:48` | same | yes |
| qoder | `100%` — `Standard · 100% of plan · ends 31 Dec` | same | yes |
| opencode | `54%` — `Personal · 5h 12% · week 20% · month 54% · resets 19 Dec 22:28` | same | yes |

No row exposed an email address, workspace id, or token. The two unavailable
readers failed for the same reason and did not disturb the other nine rows.

`scripts/quota-parity.ps1 -LiveMode` with the same `BLOOM_GO_BIN`:

- 11 rows on both sides.
- Per row: id, whole-number percentage, and normalized detail all match.
- **Result: parity clean, 34 checks.**

### Live `--quota-service` session

Script: `hello` with hidden `["claude","opendesign"]`, wait for a settled
snapshot (no busy agent, no loading state, and at least one completed
reading), then `shutdown`. Each binary ran the same script.

- Both produced `ready`, snapshot lines, then `bye`; both exited 0.
- Both listed the same 11 agent ids in the ready line and the same 9 visible
  agents in the snapshot.
- Final settled snapshot, 9/9 agents: `id`, `state`, `busy`, `used`
  (rounded), `detail` (digits normalized), `err`, `plan` all match.
- Both had `stderr_len` 121, the same startup diagnostics.
- 0 stray `agentquota` or `quota-service` processes remained.
- Streams were not byte-identical in the middle: Rust finished the Codex
  read one snapshot earlier than Go, so the intermediate snapshot ordering
  differs. The final fields agree. This is read timing, not a divergence.

## 5. Claude hook spawn benchmark

`--claude-activity-bridge` with empty stdin, 50 consecutive runs, release
Rust binary. Time is the process's own lifetime (`StartTime` to `ExitTime`);
parent-side wall time is reported beside it.

| Metric | Rust (lifecycle) | Rust (wall) | Go (lifecycle) | Go (wall) |
| --- | ---: | ---: | ---: | ---: |
| p50 | 31.61 ms | 34.82 ms | 32.13 ms | 35.98 ms |
| p95 | **40.61 ms** | 50.87 ms | 44.68 ms | 53.72 ms |
| max | 55.79 ms | 59.06 ms | 50.82 ms | 53.72 ms |
| min | 29.28 ms | 32.43 ms | 27.44 ms | 31.09 ms |
| nonzero exits | 0 / 50 | 0 / 50 | 0 / 50 | 0 / 50 |

The 20 ms p95 gate was **not met on this host**. This is an environment
result, not a reader or bridge result:

- A trivial Rust binary that only calls `exit(0)` measured p50 24.26 ms and
  p95 31.31 ms under the same harness.
- `cmd.exe /c exit 0` measured p50 42.81 ms and p95 73.85 ms parent-side.
- The machine was running 12 `triwalk.exe` processes from a separate
  OpenBot Kaggle job (`santa-2026`) with Windows CPU load at 99%. Those
  processes belong to another agent and were not stopped.
- Rust is 4.07 ms faster than Go at p95 and 0.52 ms faster at p50 on this
  contaminated host, so the port did not add spawn cost.

Empty stdin returns before the named pipe is opened in both implementations
(Rust `hooks_activity.rs:105-113`, Go `claude_activity.go:496-508`), so the
benchmark never touched the live Bloom pipe. No test-only pipe override was
added because empty input already exercises the safe path. The 50/50 exit 0
result verifies that path.

A quiet-machine rerun is required before this gate can be signed off. The
plan checkbox stays open.

## 6. Status line relay benchmark

5 runs of `--claude-statusline` with a trivial `echo hello` renderer in an
isolated `CLAUDE_CONFIG_DIR` and `AGENTQUOTA_DATA_DIR`. The fixture
`tests/fixtures/claude/statusline.json` was the input.

| Metric | Rust | Go |
| --- | ---: | ---: |
| p50 | 142.63 ms | 165.18 ms |
| p95 | **210.52 ms** | 196.35 ms |
| max | 210.52 ms | 196.35 ms |

- Gate: p95 at or under 500 ms. Pass for both.
- Both exited 0 and printed the renderer output `hello`, so the relay ran.
- Snapshot wait is capped by `CLAUDE_STATUSLINE_SNAPSHOT_WAIT` at 150 ms and
  is covered by `statusline_snapshot_wait_caps_at_150_ms`.

## 7. `--print` wall time

5 live runs each, all readers, both binaries, exit 1 on each run (same two
unavailable readers).

| Metric | Rust | Go |
| --- | ---: | ---: |
| p50 | 10,565 ms | 10,153 ms |
| p95 | 10,886 ms | 11,992 ms |
| min | 9,842 ms | 10,015 ms |

The two build outputs are within 4% at p50; Rust is faster at p95. The wall
time is dominated by the CLI readers' external processes and the network.

## 8. Codex rollout tail on 300 MB

File: `rollout-300mb.jsonl`, 314,571,315 bytes on disk, a valid
`rate_limits` record as the final line, read with the release library
(`rollout_limits`, 5 runs).

| Run | Time |
| --- | ---: |
| 1 | 0.45 ms |
| 2 | 0.26 ms |
| 3 | 0.23 ms |
| 4 | 0.21 ms |
| 5 | 0.19 ms |

- Worst: **0.45 ms** against the 500 ms gate.
- Window: **262,144 bytes** (`CODEX_TAIL_WINDOW`) against the 256 KiB cap.
- Parsed `used` was 41.0 on every run, matching the final record.
- The temporary benchmark example was deleted after the run; no bench code
  remains in the crate.

## 9. Parity bugs found and fixed

No live Go-vs-Rust reader divergence was found. The 11-row print output and
the 9 visible service agents match. The only code change forced by this wave
was the Clippy `needless_borrow` in `codex_tail.rs` described above.

Transient differences that were not bugs:

- Snapshot line ordering in `--quota-service`: Rust completed Codex earlier.
  Final fields match.
- Whole-percent values can move by one point between two live reads. None
  moved during this run.

## 10. Remaining pre-P14 items

These are outside a local verification wave and stay unchecked:

- Hook spawn p95 under 20 ms on a quiet machine. This host's process-creation
  floor is about 24-31 ms with the external Kaggle load.
- Clean Windows VM without a Go toolchain.
- A live Claude Code turn with the feed and activity hooks installed, and a
  live status-line renderer.
- Staged hook upgrade drill against a temporary Rust binary, with the
  installed helper at `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe`
  untouched.
- Operator review of credential handling, the fake-CLI matrix, the
  `wiremock` 429 behavior, and the settings diffs.
- Operator P14 sign-off and the Go deletion.
