# AGENTS.md

Windows-only native app: Rust + GPUI (`tidemark-native/`). One process paints the notch, the panels, the HUD, and the Settings window, and keeps the native Windows taskbar. There is no webview, no Vite, no Bun, and no Tauri. Quota runs in process from `crates/tidemark-quota/`; its console binary `tidemark-quota.exe` stays on disk at `%LOCALAPPDATA%\com.sehaz.tidemark\tidemark-quota.exe` for the CLI and the Claude hooks. CI runs on `windows-latest` from the repository-root `.github/workflows`.

## Commands

Run from `tidemark-native/` unless noted. Rust stable; the crate pins `gpui = 0.2.2`.

- `cargo fmt --all -- --check` — formatting gate
- `cargo check --locked` and `cargo clippy --locked --all-targets -- -D warnings` — CI's Rust gates
- `cargo test --locked` — unit tests plus the `p7_hardening`, `p8_cutover`, and `p14_rust_only` integration gates
- `cargo build --release --locked` — the release binary is `target/release/tidemark.exe`
- `powershell -ExecutionPolicy Bypass -File scripts/probe-startup.ps1 -Runs 5` — cold startup, footprint, and process-inventory gate
- `powershell -ExecutionPolicy Bypass -File scripts/soak-run.ps1` — idle soak evidence
- `powershell -ExecutionPolicy Bypass -File scripts/package-release.ps1` — release staging folder: `tidemark.exe`, `tidemark-quota.exe`, marks, LICENSE, and the upgrade contract note
- `node ../tidemark/scripts/bump-version.mjs <x.y.z>` — bumps `Cargo.toml` and `Cargo.lock` together. `node ../tidemark/scripts/release.mjs <x.y.z>` also commits, tags, and pushes, and must run on `main`. Before or after a release, follow `../tidemark/RELEASE_CHECKLIST.md`
- `../tidemark/website/` is a separate static site: use `npm install` / `npm run dev` there. Root CI does not build it
- `../tidemark/connectors/` stays on Node: `node ../tidemark/connectors/runtime/build.js` builds the connector runtime and needs no package manifest

## Architecture

- `src/main.rs` parses flags, claims the single-instance mutex, runs legacy taskbar recovery, starts the in-process quota poller, then hands the process to GPUI. `src/app.rs` owns the action loop: it pumps quota snapshots, settings reloads, OLE drops, HUD triggers, and audio, and parks instead of polling when there is nothing to do
- `src/model/` is pure state: settings, quota snapshot and roster, notch and panel state, layout, theme, motion, timer. `src/ui/` paints notch, panels, HUD, and Settings. `src/platform/` holds Win32: window adoption, tray, hooks, DWM, power, brightness, SMTC, OLE drop, audio loopback, single instance, settings file watcher. `src/services/` holds the in-process quota worker, media bridge, lyrics, and connector runtime
- Panels are `src/ui/notch/panels/*`; Settings tabs are `src/ui/settings/tabs/*`. The Settings window is the only focusable window; the notch never activates. `accesskit_windows` publishes the Settings tree, and the active tab label is tracked so an external settings reload does not reset it
- The single-instance mutex is `TidemarkSingleInstance` with reveal event `TidemarkSingleInstanceReveal`, so 4.0 blocks a duplicate launch and a second launch reveals the running notch. Setting `TIDEMARK_SINGLE_INSTANCE_NAME` renames both for that process; the probe, soak, and capture scripts use it so they never touch a live desktop instance
- Host surface union, strict priority: MyFinder (`Dock.exe`) > native taskbar > standalone. `src/model/host.rs` resolves the anchor and `src/platform/window.rs` adopts and repositions the window; Start/Search are read through DWM's cloak state, because Windows 11 keeps those CoreWindows nominally visible when closed

## Settings

- Stored in `%APPDATA%\com.sehaz.tidemark\settings.json` as a flat object of `tidemark-`-prefixed keys; all values are strings (`"true"`/`"false"` for booleans). `src/model/settings.rs` lists the 41 typed keys and keeps unknown keys verbatim, so a round trip never drops a key a newer build wrote. `SETTINGS.md` documents every key
- 4.0 watches the same file 3.11 wrote, so an upgrade keeps every value. Edits go through the Settings window and are written on Save via `settings_file::save_atomic`; external edits are detected by `SettingsWatcher` and applied to the notch, the open Settings window, and the accessibility tree
- `--settings-path PATH` points a run at a scratch file, and every probe script uses it, so no automated run writes the operator's live settings

## Gotchas

- The notch leaves the native Windows taskbar visible. Any new exit or restart path must restore the taskbar and unregister AppBars; a marker file restores it after a crash. A tray Restart releases the `TidemarkSingleInstance` mutex before spawning the replacement, or the new process exits as a duplicate
- The `windows` crate is pinned to 0.62 with an explicit feature list in `Cargo.toml`, and `accesskit_windows` 0.35 is the newest release that builds on that stack. Add features explicitly; do not bump one without the other
- The release `panic = "unwind"` is deliberate: the panel render path wraps painting in `catch_unwind`, and `tidemark-quota`'s poller wraps each reader the same way, so one bad view or one bad reader cannot abort the app
- 3.11 rollback depends on two paths that 4.0 never deletes: `%LOCALAPPDATA%\com.sehaz.bloom\EBWebView` (the old WebView2 profile) and `%APPDATA%\com.sehaz.bloom\settings.json`. Installers, upgrades, and uninstall scripts MUST preserve both. `package-release.ps1` refuses to stage inside either folder and ships `PRESERVE-ON-UPGRADE.txt`
- Commits follow conventional commits (`feat:`, `fix:`); commits touching only `website/*`, `.github/*`, or `*.md` are filtered out of release notes
