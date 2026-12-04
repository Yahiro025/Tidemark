# Release checklist

Tidemark ships auto-updates to every install, so a bad release reaches users
silently. Run this checklist for every release, every time.

## 1. Before tagging (on `main`)

- [ ] CI green on `main` (native Rust + quota Rust, CodeQL).
- [ ] In `tidemark-native`: `cargo fmt --all -- --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`.
- [ ] Run the release build (`cargo run --release --locked`) and exercise what the release touches. Always cover:
  - [ ] notch modes (fixed / smart / peek) and hover expansion
  - [ ] dock modes, pinned apps, Start menu
  - [ ] volume/brightness overlays and per-app mixer
  - [ ] Settings → About: "Check for Updates" reaches the network without erroring
  - [ ] tray → Quit restores the native taskbar (and no crash flag is left behind)
- [ ] Any network/timeout change was tested against a degraded connection, not
      just a fast one. Update paths must tolerate slow GitHub routes (SYN retries
      alone can take ~21 s).

## 2. Tag and publish

- [ ] `node tidemark/scripts/release.mjs x.y.z` (must be on `main`; bumps `tidemark-native/Cargo.toml` and `Cargo.lock`).
- [ ] Package the staging folder with `tidemark-native/scripts/package-release.ps1`: it must contain `tidemark.exe`, the Rust `tidemark-quota.exe`, `assets/marks/ATTRIBUTION.md`, and `LICENSE`. The installer replaces `%LOCALAPPDATA%\com.sehaz.tidemark\tidemark-quota.exe` in place; first start migrates older hook commands from the legacy helper path.
- [ ] The installer must preserve `%LOCALAPPDATA%\com.sehaz.bloom\EBWebView` and `%APPDATA%\com.sehaz.bloom\settings.json` so a rollback to the archived 3.11 build still starts with the same settings.
- [ ] Watch the Release workflow to completion; do not walk away from a red run.

## 3. After the workflow

- [ ] **N‑1 install smoke test**: on a machine still running the previous
      version, click Settings → About → Check for Updates. It must find the new
      version. Auto-install waits ~24 h by design (`MIN_AUTO_INSTALL_AGE_SECS`),
      but the badge/label must appear immediately.
- [ ] Fresh install: download `tidemark_X.Y.Z_x64-setup.exe`, install, confirm it
      launches and About shows the new version.
- [ ] Quit from the tray on the fresh install; confirm the taskbar returns.
- [ ] If users must be told something (workarounds, known issues), publish
      `website/public/announcements.json` and pin a GitHub issue with direct
      installer links.

## 4. If something is broken

- [ ] Rollback lever: edit the GitHub release and mark it **pre-release**.
      `releases/latest` then points at the previous stable release and update
      checks fall back to it.
- [ ] The 24 h age gate before auto-install gives a window to pull a bad
      release before it rolls out widely.
- [ ] Reach users on 3.9.1+ via `website/public/announcements.json`; reaching
      older builds requires a pinned issue / website notice, because a broken
      updater is exactly what they cannot use.
