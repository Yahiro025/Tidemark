# P14 evidence — Rust-only quota cutover

Date: 2026-12-01
Branch: `feat/rust-only-migration`
Machine: the operator's Windows host (rustc 1.99.1, cargo 1.99.1)
Scope: Shape 1 in-process quota, Go/C++ deletion, Rust-only CI and docs.

## Hard Gate P14 sign-off and decisions

The operator recorded the three P14 decisions before this wave:

- **Decision 4 — Shape 1.** `bloom_quota::schedule::Poller` runs inside the
  Bloom process. One idle app process, no quota daemon, and the small Rust
  `agentquota.exe` stays on disk only for `--print` and the Claude hooks.
- **Decision 5 — delete `internal/pet/`.** The unwired Go pet package is gone.
  `bloom-native` keeps its `pet_bridge` for a future Rust pet crate.
- **Decision 6 — keep the hook binary path.** Rust `agentquota.exe` replaces the
  binary in place at `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe`. Existing
  Claude hook paths need no settings rewrite.
- **Marks / P9.** The five raster marks, `ATTRIBUTION.md`, and both license files
  live in `bloom-native/assets/marks/`; the Go copies under `internal/marks/`
  were deleted. P9 keeps the archived last-Go-helper installer for rollback.

This wave signs off the cutover that can be proven on this machine. The
pre-release drills in the last section stay open.

## Tree deletion

`git status --short` before this wave: 198 paths, of which 164 deletions.

- 134 `*.go` files: root `*.go`, `cmd/`, `quota/`, `widget/`, `internal/`
  including `internal/pet/`, `internal/marks/`, `internal/text/`,
  `internal/raster/`, and the `docs/scratch/taskbar-focus` Go probe.
- 1 `go.mod` and 1 `go.sum`.
- 9 C++ deskband files under `native/taskbar/` (5 `.cpp`, 2 `.h`, 2 `.def`)
  plus its `README.md` and `build.ps1`.
- 3 taskbar probe scripts, 1 probe `README.md`, 1 `roster.json`, 5 old mark
  PNGs, 3 Inter fonts, and 4 license/readme text files under the deleted Go
  trees.
- `.gitattributes`: removed the `*.go text eol=lf` rule.

Verified after deletion: a full recursive walk outside `.git/` finds
**0** `*.go`, `go.mod`, or `go.sum` files. `bloom-native/assets/marks/` keeps
`ATTRIBUTION.md`, `OCTICONS-LICENSE.txt`, `ORCA-MIT-LICENSE.txt`, and the five
raster marks (`antigravity.png`, `commandcode.png`, `kiro.png`,
`opendesign.png`, `qoder.png`). Closed-out note: the mark set has always had
five raster PNGs, not six; the other agents draw vector paths.

`.github/workflows/ci.yml` now has exactly two Rust jobs, `native` and
`quota-rust`, with `cargo fmt`/`check`/`clippy`/`test`; no `setup-go`,
`go test`, `go vet`, `go build`, `bun`, `vite`, or `playwright` step remains.
`.github/workflows/release.yml` dropped its `setup-go` step. The 3.11 Tauri
release job still uses Bun, because it builds the archived 3.11 app, not Bloom
4.0.

`bloom-native/scripts/package-release.ps1` builds and stages
`crates/bloom-quota/target/release/agentquota.exe`, and documents the in-place
replacement at `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe`. It contains no
`go build`. `AGENTS.md`, `bloom/AGENTS.md`, and `scripts/quota-parity.ps1` have
no Go toolchain invocation; the cadence text now names all eight five-minute
agents (Claude, Kiro, Codex, Open Design, Antigravity, Command Code, Qoder,
OpenCode) and the three thirty-second agents (Copilot, Devin, Grok Bot).

## Build and unit verification

Both crates ran in their own root with `CARGO_BUILD_JOBS=1`.

| Gate | `crates/bloom-quota` | `bloom-native` |
| --- | --- | --- |
| `cargo fmt --all -- --check` | pass | pass |
| `cargo check --locked --all-targets` | pass | pass |
| `cargo clippy --locked --all-targets -- -D warnings` | pass | pass |
| `cargo test --locked` | 207 passed, 0 failed | 143 passed, 0 failed |
| `cargo build --release --locked` | pass | pass |

The 207 quota tests are 105 lib, 5 `hooks_activity`, 6 `hooks_statusline`,
7 `p10`, 20 `readers_claude`, 17 `readers_cli`, and 47 `readers_http`. The 143
native tests are 131 lib, 4 `p7_hardening`, 4 `p8_cutover`, and 4
`p14_rust_only`.

Release binaries:

| Binary | Bytes | MiB | Gate |
| --- | --- | --- | --- |
| `crates/bloom-quota/target/release/agentquota.exe` | 3,828,224 | 3.65 | <= 6 MB, pass |
| `bloom-native/target/release/bloom-native.exe` | 20,000,256 | 19.07 | no size gate |

`p14_rust_only` proves the tree gates directly:

- `no_go_files_remain` walks the repository and fails on any Go source or module
  file.
- `no_go_toolchain_reference` scans CI, scripts, `AGENTS.md`, and release docs
  for `setup-go`, `go test`, `go vet`, and `go build`.
- `package_script_stages_rust_agentquota_not_go` checks the packaging script.
- `roster_has_one_rust_source_of_truth_integration` compares
  `bloom_native::model::quota::QUOTA_AGENT_IDS` with
  `bloom_quota::roster::ITEM_ALL`.

The v1 wire contract is still replayed byte for byte by `p10`:
`print_replay_matches_go_fixture`, `service_replay_matches_go_snapshot`, and
`protocol_fixtures_cover_every_request_and_event`. `shape_1_has_no_daemon`
passes in the native lib tests.

## Live Shape 1 proof

Isolated mutex (`BloomP14Live-<pid>`) and temp settings path
(`%TEMP%\bloom-p14\settings.json`). The live installed Bloom and helper were
not started, stopped, or written.

```
main_start_ms=0.02
quota_mode=in-process
app_new_ms=338.78
data_complete_ms=339.79
first_render_ms=403.09
window_open_ms=409.37
quota_mode=in-process
live_quota_wait_ms=0
live_quota_ms=447.23
live_quota_agents=11
live_quota_readings=3
live_quota_ids=claude,kiro,codex,opendesign,copilot,devin,antigravity,grokbot,commandcode,qoder,opencode
child_quota_helpers=0
```

Exit 0, and 0 stray `bloom-native.exe` or `agentquota.exe` processes after the
run. `kiro` and `devin` reported their known unsignned/not-installed reasons;
both still appear as rows.

## Five-run cold startup and idle footprint

`bloom-native/scripts/probe-startup.ps1 -Runs 5`, isolated instance name and
temp settings, `all_11.json` fixture.

| Run | first_render_ms | data_complete_ms | Private WS MB | Private Commit MB | Handles | Threads | WebView2 | Quota helpers |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 427.68 | 379.39 | — | — | — | — | 0 | 0 |
| 2 | 331.50 | 289.79 | 17.77 | 70.90 | 395 | 11 | 0 | 0 |
| 3 | 291.13 | 247.41 | 17.70 | 70.29 | 395 | 11 | 0 | 0 |
| 4 | 314.08 | 276.33 | 17.64 | 70.06 | 395 | 11 | 0 | 0 |
| 5 | 341.57 | 298.65 | 17.52 | 69.95 | 395 | 11 | 0 | 0 |

Run 1 exited before the footprint sample was taken, so the footprint maximum
comes from runs 2 through 5.

| Metric | P14 | P8 baseline | Gate | Result |
| --- | --- | --- | --- | --- |
| `first_render_ms` p50 | 331.50 | 445.24 | <= 1,000 | pass |
| `first_render_ms` p95 | 427.68 | 553.94 | <= 1,300 | pass |
| `data_complete_ms` p50 | 289.79 | 381.34 | <= 1,000 | pass |
| `data_complete_ms` p95 | 379.39 | — | <= 1,300 | pass |
| Private Working Set | 17.77 MB | 17.68 MB | <= 40 MB, and <= +8 MB vs P8 | pass |
| Private Commit | 70.90 MB | 70.85 MB | <= 120 MB, and <= +20 MB vs P8 | pass |
| WebView2 children | 0 | 0 | == 0 | pass |
| Quota helper children | 0 | 0 | == 0 | pass |
| Stray processes | 0 | 0 | == 0 | pass |

## Terminal `agentquota.exe --print`

`crates/bloom-quota/target/release/agentquota.exe --print` printed all 11 rows
in `ITEM_ALL` order and exited 1, as expected because Kiro is not installed and
Devin is signed out:

```
claude   22%   Pro · 5h 0% · week 22% · resets 4 Dec 12:00
kiro     —     kiro-cli isn’t installed or isn’t on PATH.
codex    34%   5h 1% · week 34% · as of 1 Dec 19:50 · resets 00:22
opendesign 79%   5h 55% · week 79% · as of 1 Dec 19:50 · resets 20:46
copilot  0%    Individual · premium 0% · resets 1 Jan
devin    —     Devin isn't signed in.
antigravity 100%  Gemini Models weekly 28% · Gemini Models 5h 29% · Claude and GPT models weekly 50% · Claude and GPT models 5h 100% · resets 22:13
grokbot  72%   Premium · 72% of week · resets 1 Dec
commandcode 99%   Go · 5h 0% · week 0% · month 99% · resets 3 Dec 01:48
qoder    100%  Standard · 100% of plan · ends 31 Dec
opencode 56%   Personal · 5h 3% · week 23% · month 56% · resets 19 Dec 22:28
```

The installed `%LOCALAPPDATA%\bloom\bloom.exe` (last write 2026-11-30) and
`%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` (last write 2026-11-23) were
not touched, replaced, or signalled. No Bloom or helper process was running
before the probes, and none was left running after them.

## Remaining pre-release drills

These are not proven by this wave and stay open:

- Clean Windows VM with no Go toolchain: build both crates, run the installer,
  and check all 11 readers.
- Quiet-host Claude hook spawn rerun: P13 measured p95 40.61 ms against the
  20 ms gate while the host was at 99% CPU load.
- A live Claude Code turn through the status-line relay and activity bridge.
- Real upgrade of a Go-helper install and the Go-helper rollback drill from a
  second machine.
- The P9 rollback window using the archived last-Go-helper installer.
- `agentquota --print` p95 against the Go build on this machine.
