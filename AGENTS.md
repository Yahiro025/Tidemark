# AGENTS.md — agent-quota

Builds `agentquota.exe`, a floating quota pill for 11 agents. Windows-only Go module. No cgo, Gio, or GPU.
Spec: `docs/specs/2026-10-13-agent-quota-widget-design.md`. Donor: sibling `../Hover-main`. Copy trimmed files from the donor. Never develop in Hover.

## Build with this toolchain

Install Go first, then use these exact deps.

- Run `winget install GoLang.Go`, then reopen the shell so PATH picks it up. Verified with Go 1.27.
- `go.mod` keeps `regexp2`, `typesetting`, `x/sys`, and `x/image`. `internal/text` uses `typesetting` for standalone widget rendering; Bloom 4.0 starts the headless `cmd/quota-service` binary as `agentquota.exe`, which is built without GUI or font dependencies.

## Copy code into this layout

All paths below exist, and `go vet ./...` is clean.

- `quota/` holds `Reading{Used *float64; Detail; Reset5h time.Time}` (the 5h-window reset instant the UI reads). It holds the parsers and the readers for claude, kiro, codex, opendesign, copilot, devin, antigravity, grokbot, commandcode, qoder, and opencode. It also holds `ByID` and `Present`. `schedule.go` holds `Book` and `Poller` with Stale. Stale keeps the last good reading beside the latest attempt. Hover has no Stale.
- `quota/antigravity.go` reads usage through the `agy` CLI's `/usage` command (agy 1.1.11+), with a five-second version check and a 20-second print-mode timeout. It uses the CLI's own keyring and accepts grouped quota buckets only when the command returns usage rather than a model turn.
- `quota/claude_snapshot.go` receives Claude Code's documented status-line `rate_limits`. Only usage percentages, resets, observation time, and hashes are saved under the app's support folder, scoped by Claude config and session. Identical timer callbacks keep the original observation time. Live authenticated usage takes precedence; status-line and cached windows are fallback sources. Credentials remain read-only. A snapshot event refreshes only Claude via `Poller.RefreshOne`.
- `quota/read.go` requests Claude usage once with `cedar_ember=1` and the CLI-shaped User-Agent, reading usage, Fable, and banked resets from the same response. `quota/claude_reset_cache.go` stores only verified quota facts and observation time under hashes of the config scope and exact bearer token. A fallback may show matching historical usage and resets only as last verified; a changed token cannot reuse the old account's record. Unknown grants stay unavailable with the live failure reason.
- `claude_statusline.go` owns `--install-claude-feed` and `--claude-statusline`. Installation preserves the user's existing status-line renderer and other settings. The bridge forwards the original stdin and stdout, with bounded child execution, through Claude Code's Windows shell: Git Bash when installed, otherwise PowerShell. Never persist the full status-line input or an entire Claude settings backup.
- `quota/read.go` prefers the live account usage the Codex CLI shows (`auth.json` read-only → `https://chatgpt.com/backend-api/wham/usage`, 15 s), because Codex 0.169 writes `rate_limits` to a rollout only after a turn and a fresh session can be a day stale. The live response also supplies the purchased credit balance and a follow-up `wham/rate-limit-reset-credits` read supplies the available banked-reset count; the popup shows `Credits` and `Banked resets` rows. Signed-out or offline machines fall back to the newest `rollout-*.jsonl` `rate_limits` snapshot, which has neither. Codex polls every five minutes like the other usage endpoints.
- `quota/opendesign.go` runs the Vela CLI bundled with Open Design, `vela billing preflight --workspace-id … --format json`, with a 20 s deadline. It reads the workspace id from Open Design's diagnostics, computes each Coding Plan window from used/limit credits, and keeps both 5h and weekly resets. The CLI owns its sign-in.
- `quota/commandcode.go` reads `%USERPROFILE%\.commandcode\auth.json` and calls `https://api.commandcode.ai/alpha/billing/credits`, `subscriptions`, and `usage/summary` with a 15 s deadline. The ring shows max(5h, week, month); `Reset5h` carries the five-hour reset instant. When the usage summary reports `totalCost`, the `Month` row becomes a real monthly window: used credits over that spend plus every remaining credit balance, with the subscription period end as its reset. Without a summary the row stays balance text from `monthlyCreditsGranted` when reported, otherwise the remaining balance; a failed summary never discards the credits reading.
- `quota/copilot.go` runs `gh api copilot_internal/user` with a 15 s deadline. The token stays in gh's keyring. The ring shows the max over non-unlimited `quota_snapshots` of `100 - percent_remaining`. All-unlimited shows 0% and "Unlimited".
- `quota/devin.go` parses two values from `%APPDATA%\devin\credentials.toml` by hand, with no dependency. It posts `GetUserStatus` with `Connect-Protocol-Version: 1` and the released CLI metadata (`devin-cli` / `chisel`). It reads the semantic version following `devin` once, ignoring the trailing build hash, and uses it for both version fields. Unknown versions fail before HTTP. Quotas and string reset times come from `userStatus.planStatus`; the plan name is in that object's `planInfo`. HTTP 400 is a request failure, not a reason to sign in again.
- `quota/qoder.go` decrypts `%APPDATA%\com.qoder.app.stable\auth.v1.dat` via Local State's DPAPI key and queries `https://openapi.qoder.sh/sash/api/v2/me/usage` with `Cosy-ClientType: 10`. The ring shows plan credits percent or 100 on quota exceeded; details include plan credits, add-on credits, and plan expiration.
- `quota/opencode.go` runs `opencode api GET /api/experimental/usage/limits` with a 20 s deadline. It reads the Go plan's rolling, weekly, and monthly windows from `data.go` and keeps the CLI's own sign-in. The ring shows the busiest window, and each window carries its own percent and reset. A workspace without a Go plan fails with a reason.
- `internal/core` copies `json.go`, `stamp.go`, and `readfile_windows.go` verbatim. `core.go` adds only `AppData`, `Support`, and `Logf`. `Support` points at `%APPDATA%\agent-quota`. `Logf` writes to stderr and `failure.log`. Codex logs need the share-mode `Open` and `ReadFile`.
- `internal/proc` trims Hover `agents`. It keeps `Find`, `Hidden`, `Spawn`, and `Home`. `Find` falls back to the Kiro `ProgramFiles` and `LOCALAPPDATA` folder. `Hidden` sets `CREATE_NO_WINDOW`. `Spawn` uses a job object and kills the tree on timeout. Use these deadlines: Kiro 25 s, Open Design 20 s, `gh` 15 s, and HTTP 15 s.
- `internal/raster` and `internal/text` are minimal CPU painters. They provide `Ring`, the rounded rect, and `basicfont`. `internal/marks` holds the ring colours: green below 70, amber from 70, and red from 90. It also holds `Initials` placeholders. Copilot, Devin, Antigravity, and Open Design asset sources and licenses are listed in `internal/marks/assets/ATTRIBUTION.md`.
- `internal/win` is a layered `WS_EX_LAYERED|TOPMOST|TOOLWINDOW|NOACTIVATE` popup. It paints with `UpdateLayeredWindow`. It answers `WM_MOUSEACTIVATE` with `MA_NOACTIVATE`. It drags with `SetCapture` after 4 px. It never uses `HTCAPTION`. It claims the `Local\AgentQuotaRunning` mutex, and a second launch exits. Read the already-exists signal from `Call`'s errno, not `windows.GetLastError`, which reads nil here. Autostart writes `HKCU\…\Run\AgentQuota`.
- `widget/` is pure. `Render(View)` returns `image.RGBA` with no window, so tests and `--shot` use it directly. `main.go` owns settings at `%APPDATA%\agent-quota\settings.json`. It also owns the `--print` and `--shot DIR` flags. `Reading.Reset5h` feeds the pill's second line and the panel reset row for codex/claude/antigravity/commandcode from one instant, so the surfaces never disagree; a panel-row click toggles countdown/clock on both, in-memory, default countdown. Window mode re-runs itself detached (`AGENTQUOTA_DETACHED`) so the launching terminal returns at once.

## Verify with these commands

All green 2026-10-13.

- Run `gofmt -l .` and expect no output. Run `go vet ./...`. Run `go test ./...`. The suite holds new `copilot_test`, `devin_test` with `httptest`, `stale_test`, and `widget_test`. It also holds copied `quota_upstream_test`, `schedule_upstream_test`, `num_test`, and the safe-storage tests. It also holds the core `json`, `stamp`, and `readfile` tests.
- Run `go run . --print`. It reads all eleven agents once. It exits 1 when any reader fails. An expired Claude sign-in, a bad Devin `ideVersion`, or an unsupported Antigravity CLI response show as Failed with a reason. That is expected.
- Run `go run . --shot DIR`. It writes `pill.png`, `panel.png`, and `empty.png`, one file per state.

## Follow the rules agents miss

These are the mistakes a new session makes without help.

- Treat each reader as a cheap `Present()` plus a deadline `Read()` on its own goroutine. Treat creds as read-only. Never log creds, and never cache them. Keep one in-flight read per agent. Poll every 30 s, while Claude, Kiro, Antigravity, Command Code, Qoder, and OpenCode use 5 minutes (Anthropic rate-limits the usage endpoint, while Kiro, Antigravity, and OpenCode have heavy CLI processes; Command Code and Qoder are billing cadences). Refresh forces all readers.
- Keep the window focus-free. Do not add Esc handling or click-outside handling. Save the position on drag release. Use the primary work area so the pill and panel stay clear of the taskbar. Recover unusable saved positions to top-right; preserve valid drag positions. A second launch posts a reveal request to the running window and exits; the existing inspector opens without activation.
- Copilot, Claude, Devin, Command Code, and Qoder publish no API. A break shows as Failed with a reason. It never crashes. The other agents keep working.
- Write comments that explain why. Keep diffs surgical. Give the reason in the message when you add a dependency. Ignore the Gio, office, CI, and release sections of Hover docs.
- Before advising on product, pricing, launch, or kill/continue decisions, read docs/founder-notes/yc-talks.md and cite it when relevant.

| Rule | Enforcement |
| --- | --- |
| Claude reset history stays scoped to the exact credential and is visibly historical. | `TestClaudeResetHistorySurvivesUnavailableLiveUsageWithoutCrossingAccounts`, `TestClaudeResetHistorySurvivesProcessRestart`, `QuotaHoverCard` historical-reset test |
| Cached Claude usage retains and displays the reason reset grants are unavailable. | `TestClaudeCachedUsageExplainsUnavailableResets`, `QuotaHoverCard` unavailable-resets test |
| Rebuild the Go quota helper after Go changes; Bloom 4.0 starts `agentquota.exe --quota-service` from the app folder or `%LOCALAPPDATA%\com.sehaz.bloom`. | `bloom-native/src/app.rs` `resolve_helper`, `bloom-native/src/services/quota.rs` |
| Run CI for pushes and pull requests regardless of branch name. | `.github/workflows/ci.yml` push and pull_request triggers |
| Apply click-through and topmost z-order to the adopted notch window, even when given a child handle. | `bloom-native/src/platform/window.rs` |
| App quota view tests inject `app.present` (`quota.Present` only in `runWindow`) instead of probing host OS installs. | `TestBuildViewPropagatesCompleteDetailsAndStaleObservation` (`details_test.go`), `TestAgentSelectionPreservesPinState` (`pin_selection_test.go`) |
| Keep `quota/quota.go` `ItemAll` and `bloom-native/src/model/quota.rs` `QUOTA_AGENT_IDS` identical in IDs and order. | `roster_matches_go` compares against `quota/testdata/roster.json` (`cargo test` in CI) |
| Keep Go files LF-terminated, `gofmt`-clean, and Bloom layout inside display bounds. | `.gitattributes` (`*.go text eol=lf`), `Check Go formatting` in `.github/workflows/ci.yml`, `layout_solve_stays_in_work_area` in `bloom-native/src/model/layout.rs` |

## Learned User Preferences

- The only quota UI is the Bloom notch. Do not launch the floating `agentquota.exe` window.
- Notch quota rows stay flat: a usage bar and percent beside the label, reset on the right. The footer says "Just checked". Do not show a global "1 failed" reader count.
- The resting notch stays a centered black housing only as wide as its contents. Do not paint a full-width menu bar. The notch no longer draws a clock because MyDockFinder's bar already shows one.
- Clicking the agent mark cycles to the next agent in snapshot order, including a failed or waiting agent, and does not open the quota panel. The rest of the pill still opens the panel.
- The quota hover card keeps the countdown and shows the exact reset time under it: a 12-hour clock the same day, and the date in front of that clock on a later day.

## Learned Workspace Facts

- Bloom 4.0 is the native app from `bloom-native/`, packaged as `bloom.exe`; the 3.11 install the user still runs is `%LOCALAPPDATA%\bloom\bloom.exe`. Both keep the native Windows taskbar visible. 4.0 repairs a taskbar left hidden by 3.11 through `bloom-native/src/platform/legacy_recovery.rs`, which is a no-op unless `%APPDATA%\com.sehaz.bloom\legacy-appbar.json` exists.
- Bloom's quota helper stays `--quota-service` at `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe`. Leave that process running.
- The notch quota panel is `bloom-native/src/ui/notch/panels/quotas.rs` with `bloom-native/src/model/quota.rs`. `widget/detail.go` paints the same flat detail layout.
- Grok Bot (`grokbot`) is an eighth quota agent. Its weekly usage is separate from the other quotas and comes from Cursor's `GetSandUsageStatus`. The sign-in is read-only from `%APPDATA%\Grok Bot\sand-secrets.json` and is never refreshed.
