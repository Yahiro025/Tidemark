<div align="center">

<img src="tidemark-native/assets/brand/tidemark-banner.png" alt="Tidemark" width="720" />

</div>

# Tidemark

Tidemark is a Windows taskbar pill that shows how much quota each coding agent has left, and when each pool resets. It lives inside the native taskbar, so the numbers are one glance away while you work. No floating window, no webview, and no quota helper running in the background.

<p align="center">
  <img src="docs/images/pill-hover.png" alt="Hover readout above the taskbar pill" width="296" />
  <img src="docs/images/popover.png" alt="The Agent quota popover" width="380" />
</p>

## What it does

- Shows the remaining share of each agent's quota as rings on the taskbar pill, with the busiest windows graded by color.
- Opens a readout on hover: the percent left per pool and the time until that pool resets.
- Opens the `Agent quota` popover on click, with flat rows, reset times, a hero card, and a Settings window.
- Folds overflow agents into `+N`. The counter opens the full roster, and folded agents stay listed until the popover closes.
- Keeps one failing agent from taking down the others. A failed mark shows a reason instead of a guess.
- Never writes, caches, or logs credentials. Each agent's own sign-in is read only.

## Supported agents

<p align="center">
  <img src="docs/images/roster.png" alt="The full agent roster in the popover, Claude first through OpenCode" width="300" />
</p>

Tidemark reads eleven agents, in roster order: Claude Code, Kiro, Codex, Open Design, Copilot, Devin, Antigravity, Grok Bot, Command Code, Qoder, and OpenCode.

Each agent has its own reader, so a missing CLI or an expired sign-in shows as one failed row with a reason. The rest keep working.

## Install

### Requirements

- Windows 11 (x64).
- Rust stable, only if you build from source.

### Download

Grab the latest build from [Releases](https://github.com/Yahiro025/Tidemark/releases/latest). The zip is a portable folder: unzip it and run `tidemark.exe`. Keep `tidemark-quota.exe` beside it for the optional Claude Code and Antigravity hooks. Check the download against `SHA256SUMS.txt` before running it.

An upgrade keeps your settings and the legacy WebView2 profile, so an older build stays installable alongside a newer one.

### Build from source

```powershell
git clone https://github.com/Yahiro025/Tidemark.git
cd Tidemark
cargo build --release --locked --manifest-path crates/tidemark-quota/Cargo.toml
cargo build --release --locked --manifest-path tidemark-native/Cargo.toml
```

This produces `tidemark-quota.exe` and `tidemark.exe`. There is no Go or Node toolchain in the build.

## Usage

- Hover an agent mark to see its readout. Click it to select that agent and open the popover. Click it again to close.
- Click `+N` to open the popover with every agent listed, folded ones included.
- Click the rest of the pill to toggle the popover.
- Use the popover header for Settings, pin, and dismiss.
- The tray icon offers Open Settings, Restart Tidemark, and Quit Tidemark.
- Optional hook pushes: `tidemark-quota.exe --install-claude-feed`, `--install-claude-activity`, and `--install-antigravity-feed`. Without them Tidemark still reads each agent directly.
- Tidemark is single instance. A second launch reveals the running pill and exits.

## How it works

Tidemark is one idle process. The quota poller, the eleven readers, and the UI all run inside it, with no child helper at runtime.

- `tidemark-native` is the Windows app: GPUI rendering, taskbar adoption, the read-only taskbar observer, tray, hooks, and Settings.
- `crates/tidemark-quota` is the UI-free quota crate: the readers, the poller and its schedule, the v1 JSONL protocol, the Claude and Antigravity hooks, and the `tidemark-quota` CLI.
- Readers read each agent's own local credentials and CLIs. Credentials are never modified, cached, or logged.
- Freshness comes from activity triggers, a wake after each reset, and status-line pushes. One `LocalWatch` thread stats activity files, one shared HTTP client serves requests, and at most two CLI children run at once.
- The taskbar observer only reads the shell. The pill is a click-through, focus-free window whose painted regions are the only click targets.

[AGENTS.md](AGENTS.md) documents the architecture invariants, and [ADR 0001](docs/adr/0001-quota-freshness-signals.md) documents the freshness contract.

## Tech stack

| Area | Technology | Used for |
| --- | --- | --- |
| Language | Rust, edition 2021 | The app and the quota crate |
| UI framework | GPUI 0.2.2 | The taskbar pill, popover, and Settings |
| Windows platform | `windows`, `tray-icon`, `accesskit` | Taskbar adoption, DWM, hooks, tray, accessibility |
| Data and networking | `reqwest`, `serde`, `chrono`, `regex` | Reader HTTP, JSON models, reset times, parsing |
| Cryptography | `aes-gcm`, `sha2`, `base64` | Local credential decryption and hashing |
| Tooling | Cargo, PowerShell, GitHub Actions | Builds, dev and packaging scripts, CI and releases |

There is no JavaScript, Go, or Python in the shipped app. The repository also keeps the older Tauri app and website (`tidemark/`), video production (`video/`), and design records (`design/`). None of them are compiled into the Tidemark binary.

## Development

```powershell
.\dev.ps1
```

`dev.ps1` builds both crates and runs an isolated development instance, so it does not fight an installed Tidemark. Useful flags:

- `--shot-all <dir>` captures the pill, hover readout, popover, and Settings as PNGs without a desk run.
- `--settings-path <path>` runs against a scratch settings file.
- `TIDEMARK_SINGLE_INSTANCE_NAME` runs beside an installed copy.

Run the checks in both crate roots before sending a change:

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

CI runs the same checks on `windows-latest` for every push and pull request.

## Contributing

Tidemark is open source under the GPL. Open an issue for a bug, and open a feature request before writing code for a larger change so the approach is agreed first. Keep the repository Rust only and Windows only.

## License

[GPL-3.0](tidemark/LICENSE). The bundled agent marks, icons, and fonts keep their own licenses; see [ATTRIBUTION.md](tidemark-native/assets/marks/ATTRIBUTION.md).
