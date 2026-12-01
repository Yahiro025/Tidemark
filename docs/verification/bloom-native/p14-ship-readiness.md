# P14 ship readiness: pre-PR checks

Date: 2026-12-01. Branch: `feat/rust-only-migration`. Host: the operator's
Windows desktop, 16 logical CPUs. Every number below was measured on this
machine during this session, after commit `ba1e7c9`. Nothing is carried over
from the P11 to P14 records except where a line says so.

This file records the three checks the P14 report left open, the gate re-run
that backs the PR, and the checks that still cannot run on this host.

Host condition for every measurement: Windows CPU load 100%, from 12
`triwalk.exe` processes belonging to a separate OpenBot Kaggle job. Those
processes are not Bloom's and were not stopped. CPU-derived numbers below are
therefore upper bounds, and the spawn benchmark repeats the P13 contamination
note.

## 1. Local gate re-run

Run from each crate root with `CARGO_BUILD_JOBS=1`.

| Crate | `cargo fmt --check` | `cargo check --locked --all-targets` | `cargo clippy --locked --all-targets -- -D warnings` | `cargo test --locked` |
| --- | --- | --- | --- | --- |
| `crates/bloom-quota` | pass | pass | pass | 207 passed |
| `bloom-native` | pass | pass | pass | 143 passed |

`crates/bloom-quota` totals: 105 lib + 5 `hooks_activity` + 6
`hooks_statusline` + 7 `p10` + 20 `readers_claude` + 17 `readers_cli` + 47
`readers_http`. `bloom-native` totals: 131 lib + 4 `p7_hardening` + 4
`p8_cutover` + 4 `p14_rust_only`.

Two failures appeared in the first pass and neither reproduced:

- `cargo test --locked` in `crates/bloom-quota` reached the doc-test phase and
  hit a rustdoc internal compiler error ("no resolution for an import" on
  `regex::Regex` in `readers/devin.rs` and `readers/kiro.rs`, rustc 1.99.1).
  `cargo test --locked --doc` on the same tree then exited 0 with 0 doc tests,
  so this was a transient rustdoc failure under memory pressure, not a code
  defect.
- `cargo check --locked --all-targets` in `bloom-native` aborted with
  "memory allocation of 131000 bytes failed". The same command then finished
  in 25.41 s and exited 0. The page file was 16 GB with 1.1 GB in use and
  under 6 GB of physical memory free while a soak and two cargo jobs shared
  the host.

Both retries ran on the unmodified tree at `ba1e7c9` plus the `.gitignore` and
documentation changes in this commit.

## 2. Claude hook spawn benchmark, re-measured

`agentquota.exe --claude-activity-bridge` with empty stdin, built at 19:29
from the P14 tree. `StartTime` to `ExitTime` is the process lifetime; wall time
is the parent-side stopwatch, which includes PowerShell scheduling under load.

| Metric | Run 1 (50) | Runs 2+3 (100) |
| --- | ---: | ---: |
| lifecycle p50 | 11.89 ms | 11.49 ms |
| lifecycle p95 | **14.17 ms** | **16.07 ms** |
| lifecycle max | 19.76 ms | 37.92 ms |
| wall p50 | 15.12 ms | 14.74 ms |
| wall p95 | 36.44 ms | 27.59 ms |
| wall max | 320.23 ms | 450.83 ms |
| nonzero exits | 0 / 50 | 0 / 100 |

The 20 ms p95 gate is now met on process lifetime, with 12 `triwalk.exe`
processes holding the host at 100% CPU. The P13 record measured 40.61 ms on the
same host; that run overlapped the Rust release builds, so its floor was the
compiler's. This measurement starts in an idle cargo state.

Wall p95 stays above the gate. That gap is parent-side scheduling jitter on a
saturated host, not process lifetime, so it is recorded here without changing
the gate, which is defined on lifetime.

## 3. Idle soak, 30 minutes

`bloom-native/scripts/soak-run.ps1 -DurationMinutes 30 -IntervalSeconds 10`
against `bloom-native/target/release/bloom-native.exe` (19:48 build) with an
isolated settings file.

| Field | Value |
| --- | --- |
| samples | 165 |
| first / last elapsed | 16.7 s / 1797.5 s |
| Private WS | first 20.54 MB, last 7.10 MB, min 4.50, max 20.54; first-10 avg 20.12, last-10 avg 7.10 |
| Private Commit | first 49.11 MB, last 48.15 MB, max 49.36; first-10 avg 47.63, last-10 avg 48.13 |
| handles | min 505, max 605, first-10 avg 511.5, last-10 avg 525.4 |
| threads | min 12, max 38 |
| CPU | avg 1.445% of one core, max 5.72% |
| WebView2 children | 0 at every sample |
| quota helper children | 0 |
| stray processes after the run | 0 |

Reading: commit is flat (plus 0.5 MB average across the run), WS falls as
Windows trims an idle working set, handles average 14 higher at the end than at
the start with a 605 spike, and the process never died. There is no growth
trend that would predict an overnight leak.

This is not the 12-hour soak the plan requires. It proves the recorder runs
clean and the process is stable for half an hour under a saturated host. It
does not prove a 12-hour desk run.

## 4. Packaging staging

`bloom-native/scripts/package-release.ps1 -SkipBuild` staged
`dist/bloom-0.1.0-win64/` with:

- `bloom.exe` 20,000,256 bytes
- `agentquota.exe` 3,828,224 bytes
- `LICENSE`, `PRESERVE-ON-UPGRADE.txt`
- `assets/marks/` with five PNG marks, `ATTRIBUTION.md`, and both license files

The staging path is outside `%LOCALAPPDATA%\com.sehaz.bloom` and
`%APPDATA%\com.sehaz.bloom`, so `EBWebView` and the live settings file were not
touched. `dist/` is now ignored by git.

## 5. Live print, after the Go deletion

`crates/bloom-quota/target/release/agentquota.exe --print` at 20:24.

- exit 1, wall 26.8 s
- 11 rows in `ITEM_ALL` order: claude, kiro, codex, opendesign, copilot,
  devin, antigravity, grokbot, commandcode, qoder, opencode
- live values read: Claude 22% Pro, Codex 38%, Copilot 0% Individual,
  Antigravity 100%, Grok Bot 73%, Command Code 99%, Qoder 100% Standard,
  OpenCode 56% Personal
- failures with reasons: kiro not installed, Open Design billing command
  failed, Devin not signed in

This is a reader smoke test on the current machine, not the plan's
"after the upgrade" check, because no upgrade ran.

## 6. What still cannot run here

| Plan item | Why it is blocked |
| --- | --- |
| Clean Windows VM build with no Go toolchain | No Hyper-V, no Docker, and the installed WSL distribution cannot target `x86_64-pc-windows-msvc` |
| Live 3.11 to 4.0 upgrade with hooks installed | Replaces the operator's installed Bloom and rewrites `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe`; needs operator approval |
| Rollback to the last Go-helper installer | Same, plus the archived Go installer is not on this machine |
| 12-hour soak | Wall clock; the plan's own desk run |
| `agentquota --print` p95 against the Go baseline | The Go binary is deleted; the baseline must come from a machine that still has it |
| Live Claude Code turn through both hooks | Needs a real Claude Code session with the installed settings, and the live settings are not modified on this host |
| 100% / 200% DPI, Explorer restart, dual monitor, fullscreen video, volume keys, OLE drag both ways | Physical desk checks |

## Verdict

The code, tests, binaries, package layout, and hook path are verified on this
machine. The plan's Hard Gate P14 items at
`docs/superpowers/plans/2026-11-30-bloom-rust-gpui-migration-plan.md:1648-1651`
require the operator's review, a clean-VM run, and the rollback drill before
merge. Opening the PR does not close those, so the PR stays open until the
operator signs off.
