# P0 final cleanup and integrated verification

Plan: `docs/superpowers/plans/2026-11-30-bloom-rust-gpui-migration-plan.md` §4.2 (ships as Bloom 3.11).
Verified: 2026-11-30, working tree of `C:\Users\Bennett\Documents\PROJECT\agent-quota`, Windows, bun 1.4.5, stable Rust MSVC.
Nothing in this run was committed, pushed, or staged. No Go file, `bloom-native/`, `.github/`, `.gitignore`, or `decisions.tsv` was touched.

## Cleanup performed in this slice

| Change | Reason |
| --- | --- |
| Deleted `bloom/scripts/verify-updater.mjs` | It read `src-tauri/src/updater.rs`, which P0 deleted, so it could only fail. Nothing in `bloom/package.json` referenced it; only two `RELEASE_CHECKLIST.md` lines did. |
| Removed those two updater-check lines from `bloom/RELEASE_CHECKLIST.md` | They instructed running the deleted script against the deleted updater. The rest of that file was left alone. |
| Deleted `bloom/TRAY_INTEGRATION.md` | It documented `tray.rs`, `get_tray_apps`, `activate_tray_icon`, and `show_tray_context_menu`, all removed by P0. Leaving it would both misdocument the app and break the "no `tray.rs` reference in `bloom/`" gate. |

Working tree after this slice (`git status --porcelain -- bloom/`):

```
 M bloom/RELEASE_CHECKLIST.md
 D bloom/TRAY_INTEGRATION.md
 M bloom/e2e/tauri-mock.js
 D bloom/scripts/verify-updater.mjs
 M bloom/src-tauri/Cargo.lock
 M bloom/src-tauri/Cargo.toml
 M bloom/src-tauri/src/commands.rs
 D bloom/src-tauri/src/excluded.rs
 M bloom/src-tauri/src/main.rs
 M bloom/src-tauri/src/media_bridge.rs
 M bloom/src-tauri/src/services.rs
 M bloom/src-tauri/src/state.rs
 D bloom/src-tauri/src/tray.rs
 M bloom/src-tauri/src/types.rs
 D bloom/src-tauri/src/updater.rs
 M bloom/src-tauri/tauri.conf.json
 M bloom/src/App.tsx
 M bloom/src/Overlay.tsx
 M bloom/src/Settings.tsx
 M bloom/src/settings/AboutTab.tsx
 M bloom/src/settings/useSettings.ts
 D bloom/src/updater.ts
?? bloom/src-tauri/src/backup_retention.rs
```

## Diff stat

`git diff --stat -- bloom/` (tracked files only; the untracked `bloom/src-tauri/src/backup_retention.rs` is not counted):

```
 bloom/RELEASE_CHECKLIST.md          |    6 -
 bloom/TRAY_INTEGRATION.md           |   93 ---
 bloom/e2e/tauri-mock.js             |    8 +-
 bloom/scripts/verify-updater.mjs    |  122 ----
 bloom/src-tauri/Cargo.lock          |  209 +-----
 bloom/src-tauri/Cargo.toml          |    7 +-
 bloom/src-tauri/src/commands.rs     | 1235 +++------------------------------
 bloom/src-tauri/src/excluded.rs     |   15 -
 bloom/src-tauri/src/main.rs         |  124 ++--
 bloom/src-tauri/src/media_bridge.rs |    5 +-
 bloom/src-tauri/src/services.rs     | 1277 ++++++++++++-----------------------
 bloom/src-tauri/src/state.rs        |   13 +-
 bloom/src-tauri/src/tray.rs         |  829 -----------------------
 bloom/src-tauri/src/types.rs        |   15 -
 bloom/src-tauri/src/updater.rs      |  218 ------
 bloom/src-tauri/tauri.conf.json     |    1 +
 bloom/src/App.tsx                   |  125 +---
 bloom/src/Overlay.tsx               |  228 ++-----
 bloom/src/Settings.tsx              |    6 -
 bloom/src/settings/AboutTab.tsx     |   57 +-
 bloom/src/settings/useSettings.ts   |   79 +--
 bloom/src/updater.ts                |    6 -
 22 files changed, 652 insertions(+), 4026 deletions(-)
```

## Command results

All commands ran in this session at this working tree.

| # | Command (working directory) | Result | Counts | Exit |
| --- | --- | --- | --- | --- |
| 1 | `bun run build` (`bloom/`) | pass | 3 HTML entries + assets emitted, built in 13.06 s | 0 |
| 2 | `bun test src scripts connectors/runtime connectors/proof connectors/youtube` (`bloom/`) | pass | 340 pass, 0 fail, 1407 `expect()` calls, 34 files, 4.74 s | 0 |
| 3 | `cargo check --locked` (`bloom/src-tauri`) | pass | finished, no warnings | 0 |
| 4 | `cargo clippy --locked --all-targets -- -D warnings` (`bloom/src-tauri`) | pass | finished, no warnings | 0 |
| 5 | `cargo test --locked` (`bloom/src-tauri`) | pass | 226 passed, 0 failed, 0 ignored, 4.99 s | 0 |
| 6 | `bun run e2e -- e2e/quota-space.spec.ts` (`bloom/`) | 1 pre-existing failure | 53 passed, 1 failed, 6.1 m | 1 |

Required named tests in run 5, each observed as `... ok`:

```
test backup_retention::tests::backup_retention_keeps_newest_and_never_deletes_live_exe ... ok
test services::tests::main_appbar_logs_on_change_only ... ok
test tests::removed_commands_are_not_registered ... ok
```

Run 6 failure is the recorded baseline, not a regression:

```
quota-space.spec.ts:1371:2 › motion polish verification › compact strip pad is visible on first open and moves to selected mark
  expect(Math.abs(padBox.x - markBox.x)).toBeLessThanOrEqual(1)   // line 1394
  Expected: <= 1   Received: 68
```

Same test, same 68 px delta, as the pre-existing baseline stated in the task. No other test failed, so new failures = 0. `bloom/test-results/` created by that run was deleted afterwards, so the working tree holds no run artifacts.

`cargo check` and `cargo clippy` finished in about 2.3 s and 2.8 s because the `target` directory was already warm from the parallel Rust work; both still reported `Finished` with exit 0, and `cargo test` rebuilt and ran the full suite afterwards.

## Grep gate

Removed commands (24, taken from deleted `#[tauri::command]` blocks across `bloom/src-tauri/src`):

```
activate_tray_icon, check_for_updates, close_window, focus_app_windows, focus_window,
get_active_windows, get_installed_apps, get_tray_apps, get_update_state, get_volume,
hide_overlay, install_update, load_pinned_apps, media_next, media_play_pause,
media_previous, media_seek, open_app, remove_custom_icon, save_pinned_apps,
set_custom_icon, set_ignore_cursor_events, set_window_height, show_tray_context_menu
```

- References in `bloom/src/` and `bloom/e2e/`: 0 across all 24 (`FRONTEND_HIT_COMMANDS=0`).
- `tray.rs`, `updater.rs`, `excluded.rs`, `verify-updater.mjs` in `bloom/` (excluding `node_modules/`, `target/`, `dist/`): 0 after deleting `TRAY_INTEGRATION.md`.
- Rust side is enforced by `removed_commands_are_not_registered`, which asserts `generate_handler!` no longer lists any removed command, and it passed.

## Not verified here

These are the §4.2 live and perf boxes. Each needs a standalone P0 3.11 executable deployed and run on a real desktop. None of them can be checked without that binary, and none were attempted because the installed `%LOCALAPPDATA%\bloom\bloom.exe` and `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` had to stay untouched.

1. Five cold starts with `BloomSingleInstance` held by the existing app: notch appears every time, no second instance, foreground window unchanged, backup directory never exceeds the retained count.
2. Renderer census at one second after launch: count `msedgewebview2.exe` children by parent PID; the overlay renderer must be absent until an overlay is requested.
3. Settings persistence: change one setting, restart, value persists and every pre-existing key survives.
4. Startup probe, five runs, p50 `services_ready` against the 3.10.0 trunk baseline of 1,402 ms (318 ms and 506 ms renderer spawns). Fail if p50 exceeds 1,050 ms or either renderer spawn is more than 50 ms later than its trunk value.
5. `main_appbar` share of `diagnostics.log` lines over 24 hours of ordinary use: baseline 99.3 %, fail above 5 %.
6. Retained backup executables after 20 release cycles: fail above 5 files or 500 MB.
7. `diagnostics.log` keeps startup lines for at least 24 hours of ordinary use.
8. Operator review of the boot sequence and the single visible delay change, with before/after recordings attached to the PR. P0 is not merged on tests alone.

## Remaining caveats

- `bloom/RELEASE_CHECKLIST.md` still contains tray-era steps ("tray → Quit restores the native taskbar", "Quit from the tray on the fresh install") and one `MIN_AUTO_INSTALL_AGE_SECS` reference to the deleted updater. They are stale after the P0 removals but were outside this slice's cleanup scope, so they were left for the owner of that change.
- The e2e baseline failure at `e2e/quota-space.spec.ts:1394` predates this work and is unrelated to the removable surface. It stays red until the compact strip pad positioning is fixed.
