//! One-time migration from the pre-rename install (`Bloom` / `agent-quota`).
//!
//! This is the only module that knows the old names; everything else goes
//! through these constants. Every step is idempotent and best-effort: a failure
//! lands in [`Report::errors`] and the next step still runs. Sources are only
//! ever read, never deleted or rewritten.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// Old support folder under `%APPDATA%`.
pub const LEGACY_SUPPORT_DIR: &str = "agent-quota";
/// Old app folder under `%APPDATA%` and `%LOCALAPPDATA%`.
pub const LEGACY_APP_DIR: &str = "com.sehaz.bloom";
/// Old activity/status-line helper name.
pub const LEGACY_HELPER_EXE: &str = "agentquota.exe";
/// Even older helper name.
pub const LEGACY_HELPER_EXE_OLDEST: &str = "agent-quota.exe";
/// Old GUI executable name.
pub const LEGACY_APP_EXE: &str = "bloom.exe";
/// Old settings key prefix.
pub const LEGACY_KEY_PREFIX: &str = "bloom-";
/// Old autostart Run value name.
pub const LEGACY_AUTOSTART_VALUE: &str = "bloom";
/// New support folder under `%APPDATA%`.
pub const SUPPORT_DIR: &str = "tidemark";
/// New app folder under `%APPDATA%` and `%LOCALAPPDATA%`.
pub const APP_DIR: &str = "com.sehaz.tidemark";
/// New folder the GUI executable is installed into under `%LOCALAPPDATA%`.
pub const INSTALL_DIR: &str = "tidemark";
/// New helper name.
pub const HELPER_EXE: &str = "tidemark-quota.exe";
/// New GUI executable name.
pub const APP_EXE: &str = "tidemark.exe";
/// New settings key prefix.
pub const KEY_PREFIX: &str = "tidemark-";
/// New autostart Run value name.
pub const AUTOSTART_VALUE: &str = "Tidemark";

const MIGRATION_MARKER: &str = ".migrated-from-legacy";

/// Whether `name` is the current helper, or one of the two legacy helper names.
pub fn is_helper_exe_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(HELPER_EXE)
        || name.eq_ignore_ascii_case(LEGACY_HELPER_EXE)
        || name.eq_ignore_ascii_case(LEGACY_HELPER_EXE_OLDEST)
}

fn is_legacy_helper_exe_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(LEGACY_HELPER_EXE)
        || name.eq_ignore_ascii_case(LEGACY_HELPER_EXE_OLDEST)
}

fn program_base(token: &str) -> &str {
    token.rsplit(['/', '\\']).next().unwrap_or(token)
}

/// Rewrite top-level `bloom-*` settings keys to `tidemark-*`.
///
/// Key order is kept (the `preserve_order` feature keeps the map ordered),
/// every other key and every value is untouched, and when both an old and a
/// new key exist the new key's value wins. Invalid JSON is an error, so the
/// caller can copy the file verbatim instead.
pub fn rewrite_settings_keys(json: &str) -> Result<String, serde_json::Error> {
    let value: Value = serde_json::from_str(json)?;
    let Value::Object(map) = value else {
        return Ok(json.to_string());
    };
    let existing: Vec<String> = map
        .keys()
        .filter(|key| key.starts_with(KEY_PREFIX))
        .cloned()
        .collect();
    let mut out = serde_json::Map::new();
    for (key, value) in map {
        let target = match key.strip_prefix(LEGACY_KEY_PREFIX) {
            Some(rest) => {
                let renamed = format!("{KEY_PREFIX}{rest}");
                if existing.contains(&renamed) {
                    continue;
                }
                renamed
            }
            None => key,
        };
        out.insert(target, value);
    }
    serde_json::to_string_pretty(&Value::Object(out))
}

/// The Run value data to write for the new autostart entry, or `None` when the
/// legacy entry does not belong to the old GUI executable or the current
/// executable is not the installed `<local>\tidemark\tidemark.exe`.
pub fn autostart_target(
    legacy_value: &str,
    current_exe: &Path,
    local_app_data: &Path,
) -> Option<String> {
    let program = crate::hooks_statusline::command_tokens(legacy_value)
        .into_iter()
        .next()?;
    if !program_base(&program).eq_ignore_ascii_case(LEGACY_APP_EXE) {
        return None;
    }
    let expected = local_app_data.join(INSTALL_DIR).join(APP_EXE);
    if !same_path(current_exe, &expected) {
        return None;
    }
    Some(format!("\"{}\"", current_exe.to_string_lossy()))
}

fn same_path(left: &Path, right: &Path) -> bool {
    let left = std::path::absolute(left).unwrap_or_else(|_| left.to_path_buf());
    let right = std::path::absolute(right).unwrap_or_else(|_| right.to_path_buf());
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

/// The process folders the migration reads and the hook config folders.
#[derive(Clone, Debug)]
pub struct LegacyEnv {
    /// `%APPDATA%`.
    pub roaming: PathBuf,
    /// `%LOCALAPPDATA%`.
    pub local: PathBuf,
    /// Claude Code's config folder (`CLAUDE_CONFIG_DIR`, else `~/.claude`).
    pub claude_config: PathBuf,
    /// Antigravity's config folder (`~/.gemini/antigravity-cli`).
    pub antigravity_config: PathBuf,
}

impl LegacyEnv {
    /// `None` when Windows does not provide both roaming and local app data.
    pub fn from_process() -> Option<Self> {
        let roaming = std::env::var_os("APPDATA").filter(|value| !value.is_empty())?;
        let local = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty())?;
        Some(Self {
            roaming: PathBuf::from(roaming),
            local: PathBuf::from(local),
            claude_config: crate::claude_snapshot::claude_home(),
            antigravity_config: crate::antigravity_feed::antigravity_home(),
        })
    }
}

/// What [`migrate`] did: one line per completed step, and one per failure.
#[derive(Debug, Default)]
pub struct Report {
    pub steps: Vec<String>,
    pub errors: Vec<String>,
}

/// Merge the old support and app folders into the new ones, then rewire the
/// hook commands that still point at a legacy helper executable.
///
/// Never returns an error and never touches a directory outside `env`.
pub fn migrate(env: &LegacyEnv, helper_exe: Option<&Path>) -> Report {
    let mut report = Report::default();
    migrate_dir(
        "support dir",
        &env.roaming.join(LEGACY_SUPPORT_DIR),
        &env.roaming.join(SUPPORT_DIR),
        false,
        &mut report,
    );
    migrate_dir(
        "app dir",
        &env.roaming.join(LEGACY_APP_DIR),
        &env.roaming.join(APP_DIR),
        true,
        &mut report,
    );
    migrate_hooks(env, helper_exe, &mut report);
    report
}

#[derive(Default)]
struct Counts {
    copied: u32,
    kept: u32,
}

fn migrate_dir(
    label: &str,
    source: &Path,
    dest: &Path,
    rewrite_settings: bool,
    report: &mut Report,
) {
    if dest.join(MIGRATION_MARKER).exists() {
        report.steps.push(format!("{label}: already migrated"));
        return;
    }
    if !source.is_dir() {
        return;
    }
    if let Err(error) = std::fs::create_dir_all(dest) {
        report
            .errors
            .push(format!("{label}: create {}: {error}", dest.display()));
        return;
    }
    let mut counts = Counts::default();
    merge_tree(source, dest, rewrite_settings, &mut counts, report);
    match std::fs::write(dest.join(MIGRATION_MARKER), b"") {
        Ok(()) => report.steps.push(format!(
            "{label}: copied {} file(s), kept {} existing",
            counts.copied, counts.kept
        )),
        Err(error) => report.errors.push(format!("{label}: marker: {error}")),
    }
}

/// File-by-file merge: never overwrite an existing destination file, never
/// delete or rewrite the source, and never follow a symlink or junction.
fn merge_tree(
    source: &Path,
    dest: &Path,
    rewrite_settings: bool,
    counts: &mut Counts,
    report: &mut Report,
) {
    let entries = match std::fs::read_dir(source) {
        Ok(entries) => entries,
        Err(error) => {
            report.errors.push(format!("{}: {error}", source.display()));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                report.errors.push(format!("{}: {error}", source.display()));
                continue;
            }
        };
        let from = entry.path();
        let to = dest.join(entry.file_name());
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                report.errors.push(format!("{}: {error}", from.display()));
                continue;
            }
        };
        if is_reparse_point(&metadata) {
            continue;
        }
        if metadata.is_dir() {
            if let Err(error) = std::fs::create_dir_all(&to) {
                report.errors.push(format!("{}: {error}", to.display()));
                continue;
            }
            merge_tree(&from, &to, rewrite_settings, counts, report);
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        if std::fs::symlink_metadata(&to).is_ok() {
            counts.kept += 1;
            continue;
        }
        let bytes = match std::fs::read(&from) {
            Ok(bytes) => bytes,
            Err(error) => {
                report.errors.push(format!("{}: {error}", from.display()));
                continue;
            }
        };
        let bytes = if rewrite_settings && entry.file_name() == "settings.json" {
            match rewrite_settings_keys(&crate::core_io::text_of(&bytes)) {
                Ok(rewritten) => rewritten.into_bytes(),
                // Invalid JSON: keep the file exactly as found.
                Err(_) => bytes,
            }
        } else {
            bytes
        };
        if let Err(error) = std::fs::write(&to, &bytes) {
            report.errors.push(format!("{}: {error}", to.display()));
            continue;
        }
        counts.copied += 1;
    }
}

#[cfg(windows)]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

fn migrate_hooks(env: &LegacyEnv, helper_exe: Option<&Path>, report: &mut Report) {
    let Some(helper) = helper_exe.filter(|path| path.is_file()) else {
        return;
    };
    let helper = std::path::absolute(helper).unwrap_or_else(|_| helper.to_path_buf());
    migrate_status_line(
        "claude status line",
        &env.claude_config.join("settings.json"),
        &helper,
        report,
    );
    migrate_claude_activity(env, &helper, report);
    migrate_status_line(
        "antigravity status line",
        &env.antigravity_config.join("settings.json"),
        &helper,
        report,
    );
}

fn migrate_status_line(label: &str, settings_path: &Path, helper: &Path, report: &mut Report) {
    let mut root = match crate::hooks_statusline::read_claude_settings(settings_path, true) {
        Ok(root) => root,
        Err(error) => {
            report.errors.push(format!("{label}: {error}"));
            return;
        }
    };
    let Some(command) = root
        .get("statusLine")
        .and_then(|status| status.get("command"))
        .and_then(Value::as_str)
    else {
        return;
    };
    let Some(rewritten) = rewrite_legacy_program(command, helper) else {
        return;
    };
    let Some(status) = root.get_mut("statusLine").and_then(Value::as_object_mut) else {
        return;
    };
    status.insert("command".to_string(), Value::String(rewritten));
    match crate::hooks_statusline::write_sorted_settings(settings_path, &root) {
        Ok(()) => report
            .steps
            .push(format!("{label}: rewired to the new helper")),
        Err(error) => report.errors.push(format!("{label}: {error}")),
    }
}

fn migrate_claude_activity(env: &LegacyEnv, helper: &Path, report: &mut Report) {
    let settings_path = env.claude_config.join("settings.json");
    let root = match crate::hooks_statusline::read_claude_settings(&settings_path, true) {
        Ok(root) => root,
        Err(error) => {
            report
                .errors
                .push(format!("claude activity hooks: {error}"));
            return;
        }
    };
    if !has_legacy_activity_hook(&root) {
        return;
    }
    let support = env.roaming.join(SUPPORT_DIR);
    if let Err(error) = std::fs::create_dir_all(&support) {
        report
            .errors
            .push(format!("claude activity hooks: support dir: {error}"));
    }
    let manifest = crate::hooks_activity::claude_activity_manifest_path(&support);
    match crate::hooks_activity::install_claude_activity_at(
        &settings_path,
        &manifest,
        helper,
        crate::hooks_statusline::claude_git_bash_path().is_some(),
    ) {
        Ok(()) => report
            .steps
            .push("claude activity hooks: rewired to the new helper".to_string()),
        Err(error) => report
            .errors
            .push(format!("claude activity hooks: {error}")),
    }
}

fn has_legacy_activity_hook(root: &std::collections::BTreeMap<String, Value>) -> bool {
    let Some(Value::Object(hooks)) = root.get("hooks") else {
        return false;
    };
    hooks.values().any(|entries| {
        let Value::Array(entries) = entries else {
            return false;
        };
        entries.iter().any(|entry| {
            let Some(items) = entry.get("hooks").and_then(Value::as_array) else {
                return false;
            };
            items.iter().any(|item| {
                item.get("command")
                    .and_then(Value::as_str)
                    .is_some_and(command_uses_legacy_helper)
            })
        })
    })
}

fn command_uses_legacy_helper(command: &str) -> bool {
    crate::hooks_statusline::command_tokens(command)
        .iter()
        .any(|token| is_legacy_helper_exe_name(program_base(token)))
}

/// Replace the program token of `command` when it is a legacy helper name.
///
/// Everything else (flags, quoting around other tokens) is kept byte for byte.
fn rewrite_legacy_program(command: &str, helper: &Path) -> Option<String> {
    for (start, end) in token_spans(command) {
        let raw = &command[start..end];
        let token = raw.trim_matches(|character| character == '"' || character == '\'');
        if !is_legacy_helper_exe_name(program_base(token)) {
            continue;
        }
        let quoted = format!("\"{}\"", helper.to_string_lossy().replace('\\', "/"));
        let mut out = String::with_capacity(command.len() + quoted.len());
        out.push_str(&command[..start]);
        out.push_str(&quoted);
        out.push_str(&command[end..]);
        return Some(out);
    }
    None
}

/// Byte spans of the shell-like tokens [`command_tokens`] returns.
///
/// [`command_tokens`]: crate::hooks_statusline::command_tokens
fn token_spans(command: &str) -> Vec<(usize, usize)> {
    let bytes = command.as_bytes();
    let mut spans = Vec::new();
    let mut quote: Option<u8> = None;
    let mut start: Option<usize> = None;
    let mut index = 0usize;
    while index < bytes.len() {
        let current = bytes[index];
        match quote {
            None => {
                if current.is_ascii_whitespace() {
                    if let Some(begin) = start.take() {
                        spans.push((begin, index));
                    }
                } else {
                    if start.is_none() {
                        start = Some(index);
                    }
                    if current == b'"' || current == b'\'' {
                        quote = Some(current);
                    }
                }
            }
            Some(open) if current == open => {
                if open == b'\'' && bytes.get(index + 1) == Some(&open) {
                    index += 1;
                } else {
                    quote = None;
                }
            }
            Some(b'"') if current == b'\\' && bytes.get(index + 1) == Some(&b'"') => {
                index += 1;
            }
            Some(_) => {}
        }
        index += 1;
    }
    if let Some(begin) = start {
        spans.push((begin, bytes.len()));
    }
    spans
}
