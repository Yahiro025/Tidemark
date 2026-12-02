# AGENTS.md — agent-quota

Bloom's quota stack, Rust only: `bloom-native/` is the GPUI notch app and `crates/bloom-quota/` holds the eleven quota readers, the poller, the v1 wire protocol, the Claude hooks, and the `agentquota.exe` CLI. Windows-only. Two crates, one language, no webview, no Node in the shipped app, no C++ deskband.

Spec: `docs/specs/2026-10-13-agent-quota-widget-design.md`. Migration plan: `docs/superpowers/plans/2026-11-30-bloom-rust-gpui-migration-plan.md`.

## Build with this toolchain

Rust stable and Cargo are the whole toolchain. CI runs both crate roots on `windows-latest`.

- `bloom-native/Cargo.toml` pins `gpui = 0.2.2` and keeps the release profile at `panic = "unwind"`, which Shape 1 and the render `catch_unwind` both need. It takes `bloom-quota` as a path dependency.
- `crates/bloom-quota/Cargo.toml` is the UI-free quota crate: `reqwest`, `serde`, `chrono`, `windows`, `regex`. It must never depend on `gpui`, `d3d11`, `tauri`, or `bloom-native`; `no_forbidden_ui_dependencies` enforces that.
- Build both crates before any live run: `bloom-native` produces `target/release/bloom-native.exe`, and `crates/bloom-quota` produces `target/release/agentquota.exe`.

## Architecture

- Shape 1 quota: `bloom_quota::schedule::Poller` runs inside the Bloom process. One idle process, no quota daemon, no child helper at runtime. `bloom-native/src/services/quota.rs` owns the worker, the command pipe, the snapshot cache, and the UI wake; `bloom-native/src/app.rs` starts it in `boot` before `Application::new`.
- `crates/bloom-quota/src/readers/` holds one module per agent: `claude`, `kiro`, `codex` (with `codex_tail`), `opendesign`, `copilot`, `devin`, `antigravity`, `grokbot`, `commandcode`, `qoder`, `opencode`. `readers/mod.rs` builds `default_readers()` and treats each reader as a cheap `Present` plus a deadline `Read` on its own thread.
- `crates/bloom-quota/src/schedule.rs` owns `Poller`, `Book`, `Visibility`, and the tick. A panicking reader is caught at the thread boundary with `catch_unwind`, becomes one Failed or Stale row with the panic text, and never wedges the poller.
- `crates/bloom-quota/src/roster.rs` `ITEM_ALL` is the single roster source of truth. Bloom's `bloom-native/src/model/quota.rs` `QUOTA_AGENT_IDS` must match it in IDs and order; `roster_has_one_rust_source_of_truth_integration` compares the two arrays directly and reads no fixture.
- `crates/bloom-quota/src/protocol.rs` owns the v1 JSONL protocol (`hello`, `refresh`, `agents`, `shutdown` in; `ready`, `snapshot`, `bye`, `error` out). `--quota-service` still speaks it for tests and the saved golden session; Shape 1 does not spawn it.
- `crates/bloom-quota/src/claude_snapshot.rs` receives Claude Code's documented status-line `rate_limits`. Only usage percentages, resets, observation time, and hashes are saved under the app's support folder, scoped by Claude config and session. Identical timer callbacks keep the original observation time. Live authenticated usage takes precedence; status-line and cached windows are fallback sources. Credentials stay read-only.
- `crates/bloom-quota/src/readers/claude.rs` requests live usage once with `cedar_ember=1` and the CLI-shaped User-Agent, reading usage, Fable, and banked resets from the same response. `claude_reset_cache.rs` stores only verified quota facts and observation time under hashes of the config scope and exact bearer token. A fallback may show matching historical usage and resets only as last verified; a changed token cannot reuse the old account's record. Unknown grants stay unavailable with the live failure reason.
- `crates/bloom-quota/src/claude_watch.rs` is the two Claude wake sources: a config file watch and the status-line named event. A snapshot event refreshes only Claude through `Poller::refresh_one`.
- `crates/bloom-quota/src/hooks_statusline.rs` owns `--install-claude-feed` and `--claude-statusline`. `hooks_activity.rs` owns `--install-claude-activity`, `--uninstall-claude-activity`, and `--claude-activity-bridge`. Installation preserves the user's existing status-line renderer and other settings. The bridge forwards the original stdin and stdout, with bounded child execution, through Claude Code's Windows shell: Git Bash when installed, otherwise PowerShell. Never persist the full status-line input or an entire Claude settings backup.
- `crates/bloom-quota/src/readers/antigravity.rs` reads usage through the `agy` CLI's `/usage` command (agy 1.1.11+), with a five-second version check and a 20-second print-mode timeout. It uses the CLI's own keyring and accepts grouped quota buckets only when the command returns usage rather than a model turn.
- `crates/bloom-quota/src/readers/codex.rs` prefers the live account usage the Codex CLI shows (`auth.json` read-only -> `https://chatgpt.com/backend-api/wham/usage`, 15 s), because Codex 0.169 writes `rate_limits` to a rollout only after a turn and a fresh session can be a day stale. The live response also supplies the purchased credit balance, and a follow-up `wham/rate-limit-reset-credits` read supplies the available banked-reset count; the popup shows `Credits` and `Banked resets` rows. Signed-out or offline machines fall back to the newest `rollout-*.jsonl` `rate_limits` snapshot, which has neither.
- `crates/bloom-quota/src/readers/opendesign.rs` runs the Vela CLI bundled with Open Design, `vela billing preflight --workspace-id … --format json`, with a 20 s deadline. It reads the workspace id from Open Design's diagnostics, computes each Coding Plan window from used/limit credits, and keeps both 5h and weekly resets. The CLI owns its sign-in.
- `crates/bloom-quota/src/readers/commandcode.rs` reads `%USERPROFILE%\.commandcode\auth.json` and calls `https://api.commandcode.ai/alpha/billing/credits`, `subscriptions`, and `usage/summary` with a 15 s deadline. The ring shows max(5h, week, month); `reset_5h` carries the five-hour reset instant. When the usage summary reports `totalCost`, the `Month` row becomes a real monthly window: used credits over that spend plus every remaining credit balance, with the subscription period end as its reset. Without a summary the row stays balance text from `monthlyCreditsGranted` when reported, otherwise the remaining balance; a failed summary never discards the credits reading.
- `crates/bloom-quota/src/readers/copilot.rs` runs `gh api copilot_internal/user` with a 15 s deadline. The token stays in gh's keyring. The ring shows the max over non-unlimited `quota_snapshots` of `100 - percent_remaining`. All-unlimited shows 0% and "Unlimited".
- `crates/bloom-quota/src/readers/devin.rs` parses two values from `%APPDATA%\devin\credentials.toml` by hand, with no dependency. It posts `GetUserStatus` with `Connect-Protocol-Version: 1` and the released CLI metadata (`devin-cli` / `chisel`). It reads the semantic version following `devin` once, ignoring the trailing build hash, and uses it for both version fields. Unknown versions fail before HTTP. Quotas and string reset times come from `userStatus.planStatus`; the plan name is in that object's `planInfo`. HTTP 400 is a request failure, not a reason to sign in again.
- `crates/bloom-quota/src/readers/qoder.rs` decrypts `%APPDATA%\com.qoder.app.stable\auth.v1.dat` via Local State's DPAPI key and queries `https://openapi.qoder.sh/sash/api/v2/me/usage` with `Cosy-ClientType: 10`. The ring shows plan credits percent or 100 on quota exceeded; details include plan credits, add-on credits, and plan expiration.
- `crates/bloom-quota/src/readers/opencode.rs` runs `opencode api GET /api/experimental/usage/limits` with a 20 s deadline. It reads the plan's rolling, weekly, and monthly windows from `data.go` and keeps the CLI's own sign-in. The ring shows the busiest window, and each window carries its own percent and reset. A workspace without a plan fails with a reason.
- `crates/bloom-quota/src/proc_win.rs` keeps `ProcRunner`: hidden child windows, a job object, and a tree kill on timeout. `core_io.rs` keeps the ordered JSON, stamp, and lossy-read helpers. `safe_storage.rs` owns the read-only keyring and DPAPI access. Deadlines: Kiro 25 s, Open Design 20 s, `gh` 15 s, HTTP 15 s.
- `bloom-native/src/model/` is pure state: settings, quota snapshot and roster, taskbar strip geometry, theme, and screen geometry. `bloom-native/src/ui/` paints the taskbar pill and its `Agent quota` popover, the agent marks, and Settings. `bloom-native/src/platform/` holds Win32: window adoption, the read-only taskbar observer, tray, hooks, DWM, single instance, settings file watcher, and the acrylic backdrop. `bloom-native/src/services/` holds the in-process quota worker.
- `bloom-native/assets/marks/` keeps the six vector marks (`claude`, `chatgpt`, `copilot`, `devin`, `grokbot`, `opencode`), the five raster marks (`antigravity.png`, `commandcode.png`, `kiro.png`, `opendesign.png`, `qoder.png`), the two license files, and `ATTRIBUTION.md`. `bloom-native/assets/icons/` holds the Lucide-equivalent UI glyphs, and `bloom-native/assets/fonts/` the three Inter weights.
- The pill is `bloom-native/src/ui/taskbar/mod.rs` with `bloom-native/src/model/taskbar.rs`; Settings tabs are `bloom-native/src/ui/settings/tabs/*`. The Settings window is the only focusable window; the pill never activates.

## Keep the hook binary where it is

`agentquota.exe` stays at `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe`, and the installer replaces it in place. That path is already written into `~/.claude/settings.json` by the two install flags, so an upgrade must not rewrite settings or move the binary. The console binary exists only for `--print`, `--quota-service` (tests), `--claude-statusline`, `--claude-activity-bridge`, `--install-claude-feed`, `--install-claude-activity`, and `--uninstall-claude-activity`.

## Verify with these commands

Run in each crate root unless noted. Set `CARGO_BUILD_JOBS=1` on this machine: two parallel release links exhaust the pagefile.

- `cargo fmt --all -- --check`, `cargo check --locked --all-targets`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`, `cargo build --release --locked`.
- `cargo test --locked` in `bloom-native` covers the lib tests plus the `p7_hardening`, `p8_cutover`, and `p14_rust_only` integration gates.
- `powershell -ExecutionPolicy Bypass -File bloom-native/scripts/probe-startup.ps1 -Runs 5` measures cold startup, footprint, webview children, and quota-helper children.
- `powershell -ExecutionPolicy Bypass -File bloom-native/scripts/package-release.ps1` stages `bloom.exe`, the Rust `agentquota.exe`, `assets/marks/`, `LICENSE`, and `PRESERVE-ON-UPGRADE.txt`.
- `bloom-native/target/release/bloom-native.exe --bench-live-quota --settings-path <scratch>` prints `quota_mode=in-process`, the live agent list, and `child_quota_helpers=0`.
- `crates/bloom-quota/target/release/agentquota.exe --print` reads all eleven agents once in `ITEM_ALL` order and exits 1 when any reader fails. An expired Claude sign-in, a bad Devin `ideVersion`, or an unsupported Antigravity CLI response show as Failed with a reason. That is expected.
- `powershell -ExecutionPolicy Bypass -File scripts/quota-parity.ps1` compares the Rust binary against the saved golden parity fixtures. No toolchain other than Rust is needed.

## Follow the rules agents miss

These are the mistakes a new session makes without help.

- Cadence: Copilot, Devin, and Grok Bot poll every 30 s. The other eight — Claude, Kiro, Codex, Open Design, Antigravity, Command Code, Qoder, and OpenCode — poll every five minutes, because Anthropic rate-limits the usage endpoint and the rest are heavy CLI or billing reads. `roster::cadence` is the code, not this sentence. Refresh forces all readers.
- Keep one in-flight read per agent. Treat credentials as read-only. Never log credentials, and never cache them. Never persist the full status-line input or a whole settings backup.
- Shape 1 runs in process. A child `agentquota.exe` during a live run is a regression: `--bench-live-quota` prints `child_quota_helpers=0` and the startup probe fails on any child helper.
- Keep the window focus-free. Do not add Esc handling or click-outside handling. Save the position on drag release. Use the primary work area so the notch and panel stay clear of the taskbar. Recover unusable saved positions to top-right; preserve valid drag positions. A second launch posts a reveal request to the running window and exits.
- Copilot, Claude, Devin, Command Code, and Qoder publish no API. A break shows as Failed with a reason. It never crashes. The other agents keep working.
- Write comments that explain why. Keep diffs surgical. Give the reason in the message when you add a dependency.
- Before advising on product, pricing, launch, or kill/continue decisions, read docs/founder-notes/yc-talks.md and cite it when relevant.

| Rule | Enforcement |
| --- | --- |
| A changed bearer token never reuses the previous account's Claude reset history. | `claude_reset_cache_never_crosses_accounts` (`crates/bloom-quota/tests/readers_claude.rs`) |
| Cached Claude usage retains and displays the reason reset grants are unavailable. | `claude_cached_usage_explains_unavailable_resets` (`readers_claude.rs`), `QuotaHoverCard` unavailable-resets test |
| The quota binary is rebuilt whenever the crate changes; the installer replaces `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` in place. | `bloom-native/scripts/package-release.ps1`, `package_script_stages_rust_agentquota_not_go` |
| Run CI for pushes and pull requests regardless of branch name. | `.github/workflows/ci.yml` push and pull_request triggers |
| Apply click-through and topmost z-order to the adopted pill window, even when given a child handle. | `bloom-native/src/platform/window.rs` |
| Keep `bloom_quota::roster::ITEM_ALL` and `bloom_native::model::quota::QUOTA_AGENT_IDS` identical in IDs and order. | `roster_has_one_rust_source_of_truth_integration` (`bloom-native/tests/p14_rust_only.rs`) |
| Keep the repository Rust-only and the pill inside its taskbar slot at every scale and edge. | `no_go_files_remain`, `no_go_toolchain_reference` (`p14_rust_only.rs`), `bloom-native/src/model/taskbar.rs`, `the_strip_matrix_covers_four_scales_and_four_edges` (`p7_hardening.rs`), `bloom-native/src/model/geometry.rs` |

## Learned User Preferences

- The only quota UI is the Bloom taskbar pill. Do not launch a floating `agentquota.exe` window.
- The pill is one warm cream (`#faf8f5`) capsule on the taskbar, with an upward-opening `Agent quota` popover. Quota rows stay flat: label, usage bar, percent, reset on the right. The footer says "Just checked". Do not show a global "1 failed" reader count.
- The pill is only as wide as its contents; it does not paint a full-width menu bar and draws no clock.
- Clicking the agent mark cycles to the next agent in snapshot order, including a failed or waiting agent, and does not open the popover. The rest of the pill opens the popover.
- The popover keeps the countdown and shows the exact reset time under it: a 12-hour clock the same day, and the date in front of that clock on a later day.

## Learned Workspace Facts

- Bloom 4.0 is the native app from `bloom-native/`, packaged as `bloom.exe`; the 3.11 install the user still runs is `%LOCALAPPDATA%\bloom\bloom.exe`. Both keep the native Windows taskbar visible. 4.0 repairs a taskbar left hidden by 3.11 through `bloom-native/src/platform/legacy_recovery.rs`, which is a no-op unless `%APPDATA%\com.sehaz.bloom\legacy-appbar.json` exists.
- Bloom has no quota helper process any more. `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` is a console binary that exits after each `--print` or hook call.
- The taskbar pill is `bloom-native/src/ui/taskbar/mod.rs` with `bloom-native/src/model/taskbar.rs` and `bloom-native/src/model/quota.rs`.
- Grok Bot (`grokbot`) is one of the eleven quota agents. Its weekly usage is separate from the other quotas and comes from Cursor's `GetSandUsageStatus`. The sign-in is read-only from `%APPDATA%\Grok Bot\sand-secrets.json` and is never refreshed.
