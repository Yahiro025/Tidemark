# Contributing to Tidemark

Thanks for wanting to help. Tidemark is a Windows desktop companion written in Rust with GPUI — one native process, no webview.

## Before you start

**Issues come first.** Tidemark is a small project, so unsolicited feature PRs are hard to keep up with — however good the code is.

- Bugs and feature ideas go through the issue templates. They keep triage automatic.
- For anything large (new features, behavior changes, refactors, new dependencies), open an issue and wait for a maintainer to agree on the approach before writing code.
- PRs that implement an unapproved feature may be closed without review. Please don't take it personally; it isn't a comment on your code.
- Small fixes (typos, docs, crash fixes with an obvious cause) can go straight to a pull request with a clear description.

## Setup

Requirements:

- Windows 10 or 11
- Rust stable
- [Go](https://go.dev/dl/) for the `tidemark-quota.exe` quota helper
- Visual Studio C++ build tools (required by the MSVC Rust target)

```bash
cd tidemark-native
cargo run --release
```

Useful commands, run from `tidemark-native/`:

| Command                                              | What it does                                     |
| ---------------------------------------------------- | ------------------------------------------------ |
| `cargo check --locked`                               | Fast compile check                               |
| `cargo clippy --locked --all-targets -- -D warnings` | Lint gate CI enforces                            |
| `cargo test --locked`                                | Unit tests plus the integration gates            |
| `cargo build --release --locked`                     | Release binary                                   |
| `node ../tidemark/scripts/bump-version.mjs <ver>`       | Bump `Cargo.toml` and `Cargo.lock` together      |

## Making changes

- Branch from `main` and keep each pull request focused on one change.
- Match the existing code style. Do not add dependencies unless they are really needed.
- Commit messages follow conventional commits (`feat:`, `fix:`, `chore:`), because release notes are generated from them.
- Test your change on Windows before opening the PR — this is a Windows-first app.

## Pull requests

- Every feature or behavior-change PR must link the approved issue it implements (`Closes #123`). If there is no issue yet, open one and discuss the approach first.
- CI must pass (Rust `cargo check`, clippy, tests, and the Go gates, plus CodeQL).
- Fill in the PR template: what changed, which issue it closes, and how you tested it.
- Keep the diff readable. Unrelated cleanups belong in a separate PR.

## License

Tidemark is licensed under GPL-3.0. By contributing, you agree that your contributions are licensed under the same terms.
