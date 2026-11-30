# AGENTS.md

Windows-only Tauri v2 app: Rust backend + React 19/TypeScript frontend. Adds a notch/island UI while preserving the native Windows taskbar. Bun is the package manager. CI runs on `windows-latest` from the repository-root `.github/workflows`; commands below run from `bloom/`.

## Commands

Run from `bloom/` unless noted. Bun 1.4.0, Rust stable.

- `bun install` — deps (CI uses `bun install --frozen-lockfile`; never create a root `package-lock.json`)
- `bun run tauri dev` — full dev loop. Vite is on strict port 1420; do not start `bun run dev` separately
- `bun run build` — `tsc && vite build`; this is the frontend typecheck. `strict` + `noUnusedLocals`/`noUnusedParameters` fail the build. There is no root lint script. `bun test src scripts connectors` runs the frontend and connector unit tests; plain `bun test` also matches the Playwright `e2e/*.spec.ts` files, so keep it scoped (use `bun run e2e` for those)
- `cargo check --locked` and `cargo clippy --locked --all-targets` in `src-tauri` — CI's Rust gates
- `cargo test --locked` in `src-tauri` — pure-function unit tests. Runs locally and in CI on Windows
- `bun run bump <x.y.z>` — bumps `package.json`, `tauri.conf.json`, `Cargo.toml`, `Cargo.lock` together
- `bun run release <x.y.z>` — bump + commit + tag + push, must be on `main`. The release workflow fails unless all four version files match the tag. Before/after releasing, follow `RELEASE_CHECKLIST.md` (updater manifest verification, N‑1 install smoke test)
- `website/` is a separate static site: use `npm install` / `npm run dev` there. Root scripts and CI do not build it

## Architecture

- Three webview windows, each a separate Vite/HTML entry: `main` = notch (`index.html` → `src/main.tsx` → `src/App.tsx`), `overlay` (`overlay.html` → `src/Overlay.tsx`), `settings` (`settings.html` → `src/Settings.tsx`). Adding or renaming a window means editing `src-tauri/tauri.conf.json`, `vite.config.ts` inputs, the HTML file, and `src-tauri/capabilities/default.json`
- Rust entrypoint is `src-tauri/src/main.rs`; `lib.rs` exposes pure media contracts to tests. Every `#[tauri::command]` must be registered in the `generate_handler!` list in `main.rs`
- `commands.rs` = IPC surface; `services.rs` = long-lived Win32 hooks/workers (window hooks, audio visualizer, notch positioning); `utils.rs` = settings cache and file IO; `state.rs`/`types.rs` = shared statics/types
- Backend→frontend events use `app.emit`: `settings-changed`, `settings-external-changed`, `media-update`, `volume-change`, `brightness-change`, `notch-overlap`, `windows-changed`, `update-available`, `auto-update-status`, `host-surface-changed`. Listen via `@tauri-apps/api/event`
- Host surface union, strict priority: MyFinder (`Dock.exe`) > native taskbar > standalone. `src-tauri/src/taskbar.rs` polls the primary bar every 2 s, anchors the main window to its free slot, and emits `host-surface-changed`; `get_host_surface` returns the last payload. The slot travels in the window's own logical pixels, so the frontend (`src/hooks/useHostSurface.ts`, `src/taskbar.ts`, `src/taskbar.css`) paints inside the anchored frame. With MyFinder active, nothing is moved or emitted for the taskbar. Start/Search are read through DWM's cloak state: Windows 11 keeps those CoreWindows nominally visible when closed

## Settings

- Stored in `%APPDATA%/bloom/settings.json` as a flat object of `bloom-`-prefixed keys; all values are strings (`"true"`/`"false"` for booleans). `SETTINGS.md` documents every key
- UI write path: set `localStorage`, then `invoke("save_setting")` → backend caches it and emits `settings-changed`. External file edits are watched and emitted as `settings-external-changed`
- `src/hooks/useSettingsSync.ts` is the single sync hook for both events and normalizes string booleans/numbers
- The CSP in `tauri.conf.json` allow-lists network origins; add new origins there. New Tauri plugins also need permissions in `capabilities/default.json`

## Gotchas

- The notch build leaves the native taskbar visible. Legacy taskbar recovery remains for earlier builds. Any new exit/restart path must restore the taskbar and unregister AppBars, like the tray menu in `main.rs` does. A marker file restores it after a crash
- The `windows` crate is pinned to 0.62 with an explicit feature list in `Cargo.toml`; add features there when using new Win32 APIs
- `tauri-plugin-updater` is disabled in this fork: `tauri.conf.json` has no updater endpoint and no plugin is registered, so `check_for_updates` and `install_update` return a typed error and startup makes no network request
- Commits follow conventional commits (`feat:`, `fix:`); release notes are generated from them and commits touching only `website/*`, `.github/*`, or `*.md` are filtered out
