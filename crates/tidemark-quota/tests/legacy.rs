//! Legacy-migration checks: every case runs in temporary folders, so the real
//! `%APPDATA%`, `%LOCALAPPDATA%`, `~/.claude` and `~/.gemini` are never touched.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use tidemark_quota::hooks_activity::claude_activity_manifest_path;
use tidemark_quota::hooks_statusline::claude_statusline_backup_path;
use tidemark_quota::legacy::{
    autostart_target, is_helper_exe_name, migrate, rewrite_settings_keys, LegacyEnv, APP_EXE,
    INSTALL_DIR, SUPPORT_DIR,
};

fn env_at(root: &Path) -> LegacyEnv {
    let env = LegacyEnv {
        roaming: root.join("roaming"),
        local: root.join("local"),
        claude_config: root.join("claude"),
        antigravity_config: root.join("antigravity"),
    };
    for dir in [
        &env.roaming,
        &env.local,
        &env.claude_config,
        &env.antigravity_config,
    ] {
        std::fs::create_dir_all(dir).expect("temp dir");
    }
    env
}

fn helper_exe(root: &Path) -> PathBuf {
    let dir = root.join("helper");
    std::fs::create_dir_all(&dir).expect("helper dir");
    let exe = dir.join("tidemark-quota.exe");
    std::fs::write(&exe, b"").expect("helper");
    exe
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&read(path)).expect("json")
}

fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).expect("read dir") {
            let entry = entry.expect("entry");
            let path = entry.path();
            if entry.file_type().expect("file type").is_dir() {
                walk(&path, out);
            } else {
                let bytes = std::fs::read(&path).expect("file");
                out.insert(path, bytes);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, &mut out);
    out
}

fn legacy_exe() -> &'static str {
    r"C:\Users\someone\AppData\Local\com.sehaz.bloom\agentquota.exe"
}

fn helper_text(helper: &Path) -> String {
    helper.to_string_lossy().replace('\\', "/")
}

#[test]
fn settings_keys_are_renamed_in_place() {
    let input = r#"{"z":1,"bloom-theme":"dark","m":{"bloom-quota-x":2},"keep":true}"#;
    let value: Value =
        serde_json::from_str(&rewrite_settings_keys(input).expect("rewrite")).expect("json");

    let keys: Vec<&str> = value
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["z", "tidemark-theme", "m", "keep"]);
    assert_eq!(value["tidemark-theme"], json!("dark"));
    assert_eq!(value["m"], json!({"bloom-quota-x": 2}));
    assert_eq!(value["keep"], json!(true));
}

#[test]
fn settings_both_keys_keep_the_new_value() {
    let value: Value = serde_json::from_str(
        &rewrite_settings_keys(r#"{"bloom-x":1,"tidemark-x":2,"bloom-y":3}"#).expect("rewrite"),
    )
    .expect("json");

    assert_eq!(value["tidemark-x"], json!(2));
    assert_eq!(value["tidemark-y"], json!(3));
    assert!(value.get("bloom-x").is_none());
    assert!(value.get("bloom-y").is_none());
}

#[test]
fn invalid_settings_json_is_an_error() {
    assert!(rewrite_settings_keys("{not json").is_err());
}

#[test]
fn support_dir_merge_keeps_existing_files_and_writes_marker() {
    let root = tempfile::tempdir().expect("root");
    let env = env_at(root.path());
    let source = env.roaming.join("agent-quota");
    let dest = env.roaming.join(SUPPORT_DIR);
    std::fs::create_dir_all(source.join("nested")).expect("source");
    std::fs::create_dir_all(&dest).expect("dest");
    std::fs::write(source.join("new.txt"), b"new").expect("new");
    std::fs::write(source.join("nested/deep.txt"), b"deep").expect("deep");
    std::fs::write(source.join("kept.txt"), b"from source").expect("kept");
    std::fs::write(dest.join("kept.txt"), b"from dest").expect("dest kept");

    let report = migrate(&env, None);
    assert_eq!(report.errors, Vec::<String>::new());
    assert_eq!(read(&dest.join("new.txt")), b"new".to_vec());
    assert_eq!(read(&dest.join("nested/deep.txt")), b"deep".to_vec());
    assert_eq!(read(&dest.join("kept.txt")), b"from dest".to_vec());
    assert!(dest.join(".migrated-from-legacy").exists());
    assert_eq!(read(&source.join("new.txt")), b"new".to_vec());
    assert_eq!(read(&source.join("kept.txt")), b"from source".to_vec());

    let before = snapshot(&dest);
    let second = migrate(&env, None);
    assert_eq!(second.errors, Vec::<String>::new());
    assert_eq!(snapshot(&dest), before);
}

#[test]
fn app_dir_migration_rewrites_settings_and_copies_other_files() {
    let root = tempfile::tempdir().expect("root");
    let env = env_at(root.path());
    let source = env.roaming.join("com.sehaz.bloom");
    let dest = env.roaming.join("com.sehaz.tidemark");
    std::fs::create_dir_all(&source).expect("source");
    std::fs::write(
        source.join("settings.json"),
        br#"{"bloom-theme":"dark","plain":1}"#,
    )
    .expect("settings");
    std::fs::write(source.join("legacy-appbar.json"), br#"{"bloom-x":true}"#).expect("appbar");

    let report = migrate(&env, None);
    assert_eq!(report.errors, Vec::<String>::new());
    let settings = read_json(&dest.join("settings.json"));
    assert_eq!(settings["tidemark-theme"], json!("dark"));
    assert_eq!(settings["plain"], json!(1));
    assert_eq!(
        read(&dest.join("legacy-appbar.json")),
        br#"{"bloom-x":true}"#.to_vec()
    );
}

#[test]
fn invalid_settings_file_is_copied_verbatim() {
    let root = tempfile::tempdir().expect("root");
    let env = env_at(root.path());
    let source = env.roaming.join("com.sehaz.bloom");
    std::fs::create_dir_all(&source).expect("source");
    std::fs::write(source.join("settings.json"), b"{broken").expect("settings");

    let report = migrate(&env, None);
    assert_eq!(report.errors, Vec::<String>::new());
    assert_eq!(
        read(&env.roaming.join("com.sehaz.tidemark").join("settings.json")),
        b"{broken".to_vec()
    );
}

#[test]
fn status_line_is_rewired_and_renderer_backup_is_kept() {
    let root = tempfile::tempdir().expect("root");
    let env = env_at(root.path());
    let helper = helper_exe(root.path());
    let settings = env.claude_config.join("settings.json");
    std::fs::write(
        &settings,
        serde_json::to_vec(&json!({
            "statusLine": {
                "type": "command",
                "command": format!("\"{}\" --claude-statusline", legacy_exe()),
            },
            "other": 1,
        }))
        .expect("settings json"),
    )
    .expect("settings");

    let support = env.roaming.join(SUPPORT_DIR);
    std::fs::create_dir_all(&support).expect("support");
    let backup_path = claude_statusline_backup_path(&env.claude_config, &support);
    let scope = std::path::absolute(&env.claude_config).expect("scope");
    let backup = serde_json::to_vec(&json!({
        "scope": scope.to_string_lossy(),
        "present": true,
        "statusLine": {"command": "my-renderer"},
    }))
    .expect("backup json");
    std::fs::write(&backup_path, &backup).expect("backup");

    let report = migrate(&env, Some(&helper));
    assert_eq!(report.errors, Vec::<String>::new());
    let command = read_json(&settings)["statusLine"]["command"]
        .as_str()
        .expect("command")
        .to_string();
    assert!(command.contains(&helper_text(&helper)), "{command}");
    assert!(command.contains("--claude-statusline"), "{command}");
    assert_eq!(read(&backup_path), backup, "renderer backup must be kept");
}

#[test]
fn activity_hooks_are_rewired_and_manifest_written() {
    let root = tempfile::tempdir().expect("root");
    let env = env_at(root.path());
    let helper = helper_exe(root.path());
    let settings = env.claude_config.join("settings.json");
    let legacy_activity = format!("\"{}\" --claude-activity-bridge", legacy_exe());
    std::fs::write(
        &settings,
        serde_json::to_vec(&json!({
            "hooks": {
                "Notification": [{
                    "hooks": [{"type": "command", "command": legacy_activity, "timeout": 5}],
                }],
                "Stop": [{
                    "hooks": [{"type": "command", "command": "someone-else"}],
                }],
            },
        }))
        .expect("settings json"),
    )
    .expect("settings");

    let report = migrate(&env, Some(&helper));
    assert_eq!(report.errors, Vec::<String>::new());
    let value = read_json(&settings);
    let notification = value["hooks"]["Notification"][0]["hooks"][0]["command"]
        .as_str()
        .expect("command");
    assert!(
        notification.contains(&helper_text(&helper)),
        "{notification}"
    );
    assert!(
        notification.contains("--claude-activity-bridge"),
        "{notification}"
    );
    let stop = serde_json::to_string(&value["hooks"]["Stop"]).expect("stop");
    assert!(stop.contains("someone-else"), "{stop}");
    assert!(claude_activity_manifest_path(&env.roaming.join(SUPPORT_DIR)).exists());
}

#[test]
fn antigravity_status_line_is_rewired() {
    let root = tempfile::tempdir().expect("root");
    let env = env_at(root.path());
    let helper = helper_exe(root.path());
    let settings = env.antigravity_config.join("settings.json");
    std::fs::write(
        &settings,
        serde_json::to_vec(&json!({
            "statusLine": {
                "type": "",
                "command": format!("\"{}\" --antigravity-statusline", r"C:\old\agent-quota.exe"),
            },
        }))
        .expect("settings json"),
    )
    .expect("settings");

    let report = migrate(&env, Some(&helper));
    assert_eq!(report.errors, Vec::<String>::new());
    let command = read_json(&settings)["statusLine"]["command"]
        .as_str()
        .expect("command")
        .to_string();
    assert!(command.contains(&helper_text(&helper)), "{command}");
    assert!(command.contains("--antigravity-statusline"), "{command}");
}

#[test]
fn hooks_stay_untouched_without_a_helper() {
    let root = tempfile::tempdir().expect("root");
    let env = env_at(root.path());
    let settings = env.claude_config.join("settings.json");
    let before = serde_json::to_vec(&json!({
        "statusLine": {
            "type": "command",
            "command": format!("\"{}\" --claude-statusline", legacy_exe()),
        },
    }))
    .expect("settings json");
    std::fs::write(&settings, &before).expect("settings");

    let report = migrate(&env, None);
    assert_eq!(report.errors, Vec::<String>::new());
    assert_eq!(read(&settings), before);

    let missing = root.path().join("missing").join("tidemark-quota.exe");
    let report = migrate(&env, Some(&missing));
    assert_eq!(report.errors, Vec::<String>::new());
    assert_eq!(read(&settings), before);
}

#[test]
fn non_legacy_hooks_stay_byte_identical() {
    let root = tempfile::tempdir().expect("root");
    let env = env_at(root.path());
    let helper = helper_exe(root.path());
    let settings = env.claude_config.join("settings.json");
    let before = serde_json::to_vec(&json!({
        "statusLine": {
            "type": "command",
            "command": format!("\"{}\" --claude-statusline", helper.to_string_lossy()),
        },
        "hooks": {
            "Notification": [{
                "hooks": [{"type": "command", "command": r#""C:\other\tool.exe" --notify"#}],
            }],
        },
    }))
    .expect("settings json");
    std::fs::write(&settings, &before).expect("settings");

    let report = migrate(&env, Some(&helper));
    assert_eq!(report.errors, Vec::<String>::new());
    assert_eq!(read(&settings), before);
}

#[test]
fn autostart_target_requires_the_installed_app_path() {
    let local = Path::new(r"C:\Users\someone\AppData\Local");
    let installed = local.join(INSTALL_DIR).join(APP_EXE);
    let legacy = r#""C:\Users\someone\AppData\Local\bloom\bloom.exe""#;

    assert_eq!(
        autostart_target(legacy, &installed, local),
        Some(format!("\"{}\"", installed.to_string_lossy()))
    );
    let dev = local.join(INSTALL_DIR).join("tidemark-dev.exe");
    assert_eq!(autostart_target(legacy, &dev, local), None);
    assert_eq!(
        autostart_target(r#""C:\x\bloom-dev.exe""#, &installed, local),
        None
    );
    assert_eq!(
        autostart_target(legacy, Path::new(r"C:\other\tidemark.exe"), local),
        None
    );
}

#[test]
fn helper_exe_names_are_case_insensitive() {
    for name in [
        "tidemark-quota.exe",
        "TIDEMARK-QUOTA.EXE",
        "agentquota.exe",
        "AgentQuota.EXE",
        "agent-quota.exe",
        "AGENT-QUOTA.EXE",
    ] {
        assert!(is_helper_exe_name(name), "{name}");
    }
    assert!(!is_helper_exe_name("tidemark.exe"));
    assert!(!is_helper_exe_name("other-agentquota.exe"));
}
