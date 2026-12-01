# P8 evidence: cutover to native 4.0 and deletion of Tauri / WebView2

Verified 2026-12-01 on this machine (Windows, 16 logical processors, 125%
display scaling). Every number below came from a command that ran here; nothing
is estimated. Branch: `feat/rust-only-migration`.

## Operator sign-off (recorded)

The operator approved the P8 cutover with these terms:

- Accept the ~0.80% GPUI 0.2.2 visible idle CPU floor. The 12-hour soak and the
  desk checks move to pre-release.
- Delete the Tauri and WebView2 application surfaces. Keep
  `bloom/connectors/**`, `bloom/website/**`, and the Go quota helper.
- Switch the default single-instance name to `BloomSingleInstance`, so 4.0
  blocks a duplicate 3.11 launch, with `BLOOM_SINGLE_INSTANCE_NAME` as the
  override that keeps probe scripts off a live desktop instance.
- Apply the two re-audit fixes: release the mutex before the tray Restart
  spawns its replacement, and keep the active Settings tab on an external
  settings reload.

The physical 3.11 upgrade, the rollback drill, the clean-VM install, and the
24-hour run are **not** done and stay unchecked in the plan.

## Deleted surfaces

191 tracked files removed:

- `bloom/src-tauri/**` (Tauri shell, commands, capabilities, icons, build.rs)
- `bloom/src/**` (React/TypeScript application code and CSS)
- `bloom/e2e/**` (Playwright specs)
- `bloom/package.json`, `bloom/bun.lock`, `bloom/vite.config.ts`,
  `bloom/index.html`, `bloom/overlay.html`, `bloom/settings.html`,
  `bloom/playwright.config.ts`, `bloom/tsconfig.json`,
  `bloom/tsconfig.node.json`, `bloom/.oxfmtrc.json`
- `bloom/scripts/dev-app.mjs`, `bloom/scripts/myfinder.test.ts`,
  `bloom/scripts/windowRegion.test.ts`

Kept: `bloom/connectors/**` (including `runtime/build.js`),
`bloom/website/**`, every Go file, `bloom/public/**`, the Bloom top-level docs,
and `bloom/scripts/bump-version.mjs` + `release.mjs` (rewritten for the native
crate).

Four stale source comments that pointed at `bloom/src-tauri/...` were rewritten
to describe the same behaviour without the dead path.

## Native changes

- `bloom-native/src/platform/single_instance.rs`
  - `DEFAULT_MUTEX = "BloomSingleInstance"`, `DEFAULT_EVENT =
    "BloomSingleInstanceReveal"`.
  - `default_names()` reads `BLOOM_SINGLE_INSTANCE_NAME`; a non-empty value
    becomes the mutex and `<name>Reveal` the event. `claim_default()` and
    `reveal_default()` both go through it.
  - Tests: `default_mutex_is_the_shipping_4_0_name`,
    `override_env_gives_a_probe_its_own_mutex`.
- `bloom-native/src/main.rs`: on `restart_requested()` the process does
  `drop(claim)` before `Command::new(exe).spawn()` and returns, so the
  replacement can claim the mutex immediately.
- `bloom-native/src/app.rs`: `SETTINGS_ACTIVE_TAB` tracks the label reported by
  `on_tab_change` (reset on open and close). `pump_settings` uses it instead of
  a hardcoded `"General"`. Test:
  `external_reload_keeps_the_active_settings_tab_label`.
- `bloom-native/scripts/{probe-startup,soak-run,matrix-check}.ps1`: each sets
  `$env:BLOOM_SINGLE_INSTANCE_NAME = "BloomProbe-" + $PID` and restores the
  previous value in `finally`.
- `bloom-native/scripts/package-release.ps1` (new): stages `bloom.exe` from
  `target/release/bloom-native.exe`, builds `agentquota.exe` from
  `./cmd/quota-service`, copies `assets/marks/` (with `ATTRIBUTION.md`,
  `OCTICONS-LICENSE.txt`, `ORCA-MIT-LICENSE.txt`) and `bloom/LICENSE`, writes
  `PRESERVE-ON-UPGRADE.txt`, and refuses to stage inside either
  `com.sehaz.bloom` user-data folder.
- `bloom/scripts/bump-version.mjs` and `release.mjs`: version files are now
  `bloom-native/Cargo.toml` and `bloom-native/Cargo.lock`; no `src-tauri` or
  `package.json` reference remains.

## CI

`.github/workflows/ci.yml` has two jobs:

- `native` (working-directory `bloom-native`): `cargo fmt --check`,
  `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`,
  `cargo test --locked`.
- `go` (repository root): `actions/setup-go` from `go.mod`, `Check Go
  formatting` (`gofmt -l`), `Test and vet Go`.

No `setup-bun`, no `bun` step, no Vite, no Playwright, no `src-tauri` line.

## Rust results (`CARGO_BUILD_JOBS=2` in `bloom-native`)

| Gate | Result |
| --- | --- |
| `cargo fmt --all -- --check` | clean |
| `cargo check --locked --all-targets` | pass, 58.70 s |
| `cargo clippy --locked --all-targets -- -D warnings` | pass, 21.02 s |
| `cargo test --locked` | 134 lib + 4 `p7_hardening` + 4 `p8_cutover` = 142 passed, 0 failed |
| `cargo build --release --locked` | pass, 2 m 41 s |

The first `cargo test` attempt failed with
`found invalid metadata files for crate serde ... paging file is too small`
(os error 1455), a transient commit-pressure failure while two rustc jobs ran
beside the operator's desktop. Rerunning with `CARGO_BUILD_JOBS=1` passed every
test; nothing in the tree changed between the two runs.

## Go results (repository root)

- `gofmt -l` over root `*.go`, `cmd`, `quota`, `internal`, `widget`: empty.
  (`docs/scratch/taskbar-focus/inspect.go` is unformatted and tracked, but it is
  a scratch note outside the CI gate, predates P8, and was left alone.)
- `go vet` over `. ./cmd/quota-service ./quota ./internal/{core,proc,raster,text,marks,win} ./widget`:
  clean.
- `go test -timeout 120s` over the same package set: every package `ok`,
  including `agent-quota/quota` at 38.7 s.

## Isolated 5-run startup smoke

`powershell -ExecutionPolicy Bypass -File bloom-native\scripts\probe-startup.ps1 -Runs 5`
with the private `BloomProbe-<PID>` mutex, scratch settings file, and the
`all_11.json` quota fixture.

| Run | first_render_ms | data_complete_ms | Private WS | Private Commit | WebView2 | Alive |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 445.24 | 381.34 | (not sampled) | (not sampled) | 0 | yes |
| 2 | 553.94 | 471.93 | 17.53 MB | 70.10 MB | 0 | yes |
| 3 | 553.33 | 463.53 | 17.55 MB | 70.85 MB | 0 | yes |
| 4 | 386.60 | 335.15 | 17.68 MB | 70.23 MB | 0 | yes |
| 5 | 437.89 | 368.80 | 17.55 MB | 70.12 MB | 0 | yes |

- `first_render_ms` p50 445.24, p95 553.94 (gate p50 <= 1000, p95 <= 1300)
- `data_complete_ms` p50 381.34, p95 471.93 (gate p50 <= 1000)
- Private Working Set max 17.68 MB (gate <= 40 MB)
- Private Commit max 70.85 MB (gate <= 120 MB)
- `msedgewebview2.exe` children: 0
- stray `bloom-native` processes: 0
- `RESULT: PASS`

The operator's live `%LOCALAPPDATA%\bloom\bloom.exe` (PID 46528) and
`%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` (PID 16060) were running before
and after the probe, untouched: the probe never shares their mutex and never
signals their reveal event.

## Not verified here

- Upgrading a real 3.11 install to 4.0, and rolling back to the archived 3.11
  installer.
- A clean Windows VM install of 4.0.
- The 24-hour post-upgrade run and the GPUI idle-CPU floor on the user's desk.
