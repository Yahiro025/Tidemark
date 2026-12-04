//! Devin reader (`quota/devin.go`).
//!
//! Credentials are two string values read by hand from
//! `%APPDATA%\devin\credentials.toml`; no TOML dependency. The CLI version is
//! probed once with `devin version`, and an unknown version fails before any
//! HTTP call. The request is Connect's `GetUserStatus` with the released CLI
//! metadata.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::Serialize;

use crate::backoff::{check_backoff, clear_backoff, record_backoff};
use crate::core_io;
use crate::model::{Detail, QuotaReader, Reading, Window};
use crate::num;
use crate::proc_win::{find_exe, ProcRunner};
use crate::time_parse::format_local;

use super::codex::{from_unix_secs, num_of, obj_of, str_of};

/// The Go reader's HTTP deadline.
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
/// `devin version` is bounded at 10 s.
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(10);

pub struct DevinReader;

impl QuotaReader for DevinReader {
    fn id(&self) -> &'static str {
        "devin"
    }

    fn present(&self) -> bool {
        devin_present()
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        devin(now)
    }
}

/// Devin's credentials: `windsurf_api_key` + `api_server_url`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevinCreds {
    pub key: String,
    pub server: String,
}

/// `quota.devinCredFile`.
pub fn devin_cred_file() -> Option<PathBuf> {
    let base = core_io::app_data();
    if base.is_empty() {
        return None;
    }
    Some(PathBuf::from(base).join("devin").join("credentials.toml"))
}

/// `quota.parseDevinCreds`: two string values, quotes trimmed, server trailing
/// slash dropped.
pub fn parse_devin_creds(text: &str) -> Option<DevinCreds> {
    let mut creds = DevinCreds {
        key: String::new(),
        server: String::new(),
    };
    for line in text.split('\n') {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
        match key {
            "windsurf_api_key" => creds.key = value.to_string(),
            "api_server_url" => creds.server = value.trim_end_matches('/').to_string(),
            _ => {}
        }
    }
    if creds.key.is_empty() || creds.server.is_empty() {
        return None;
    }
    Some(creds)
}

/// `quota.DevinPresent`: the credentials file exists.
pub fn devin_present() -> bool {
    devin_cred_file()
        .and_then(|path| std::fs::metadata(path).ok())
        .is_some_and(|meta| meta.is_file())
}

/// `quota.Devin`.
pub fn devin(now: DateTime<Utc>) -> Reading {
    let Some(path) = devin_cred_file() else {
        return Reading::fail("Devin isn't installed.");
    };
    let Ok(bytes) = core_io::share_read_file(&path) else {
        return Reading::fail("Devin isn't signed in.");
    };
    let Some(creds) = parse_devin_creds(&core_io::text_of(&bytes)) else {
        return Reading::fail("Devin isn't signed in.");
    };
    devin_with(
        &creds.server,
        &creds.key,
        &devin_version(),
        now,
        HTTP_TIMEOUT,
    )
}

/// `quota.DevinWith`: posts to a server (wiremock in tests).
pub fn devin_with(
    server: &str,
    key: &str,
    ide_version: &str,
    now: DateTime<Utc>,
    timeout: Duration,
) -> Reading {
    if !valid_devin_version(ide_version) {
        return Reading::fail("Devin CLI version couldn't be read.");
    }
    let url = format!("{server}/exa.seat_management_pb.SeatManagementService/GetUserStatus");
    if let Some(blocked) = check_backoff(&url, now) {
        return blocked;
    }
    let body = serde_json::to_vec(&GetUserStatusRequest {
        metadata: Metadata {
            api_key: key,
            ide_name: "devin-cli",
            ide_type: "chisel",
            ide_version,
            extension_name: "chisel",
            extension_version: ide_version,
            locale: "en",
            os: "windows",
            user_jwt: "",
        },
    });
    let Ok(body) = body else {
        return Reading::fail("Couldn't reach Devin's server.");
    };
    let Some(client) = crate::http::client() else {
        return Reading::fail("Couldn't reach Devin's server.");
    };
    let Ok(response) = client
        .post(&url)
        .header("Content-Type", "application/json")
        .header("Connect-Protocol-Version", "1")
        .body(body)
        .timeout(timeout)
        .send()
    else {
        return Reading::fail("Couldn't reach Devin's server.");
    };
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut bytes = Vec::new();
    if response.take(16 << 20).read_to_end(&mut bytes).is_err() {
        return Reading::fail("Devin's answer couldn't be read.");
    }
    match status {
        200 => {
            clear_backoff(&url);
            parse_devin(&core_io::text_of(&bytes), now)
        }
        401 | 403 => Reading::fail("Devin's sign-in was refused — sign in again."),
        429 => record_backoff(&url, "Devin", &retry_after, now),
        500 => Reading::fail("Devin's server failed — trying again in five minutes."),
        other => Reading::fail(format!("Devin's server answered {other}.")),
    }
}

#[derive(Serialize)]
struct GetUserStatusRequest<'a> {
    metadata: Metadata<'a>,
}

#[derive(Serialize)]
struct Metadata<'a> {
    #[serde(rename = "apiKey")]
    api_key: &'a str,
    #[serde(rename = "ideName")]
    ide_name: &'a str,
    #[serde(rename = "ideType")]
    ide_type: &'a str,
    #[serde(rename = "ideVersion")]
    ide_version: &'a str,
    #[serde(rename = "extensionName")]
    extension_name: &'a str,
    #[serde(rename = "extensionVersion")]
    extension_version: &'a str,
    locale: &'a str,
    os: &'a str,
    #[serde(rename = "userJwt")]
    user_jwt: &'a str,
}

/// `quota.ParseDevin`: plan, daily/weekly remaining percents and reset unix
/// times. Ring = max(100 - daily, 100 - weekly).
pub fn parse_devin(text: &str, now: DateTime<Utc>) -> Reading {
    let Ok(root) = core_io::parse_json(text) else {
        return Reading::fail("Devin's answer couldn't be read.");
    };
    // Devin wraps the subscription fields in userStatus.planStatus. The older
    // flat shape stays accepted for existing fixtures and rollout overlap.
    let mut usage = &root;
    let mut nested = false;
    if let Some(status) = obj_of(&root, "userStatus") {
        if let Some(plan_status) = obj_of(status, "planStatus") {
            usage = plan_status;
            nested = true;
        } else {
            return Reading::fail("Devin didn't report plan usage.");
        }
    }
    let mut plan = String::new();
    if let Some(info) = obj_of(usage, "planInfo") {
        if let Some(name) = str_of(info, "planName").filter(|name| !name.is_empty()) {
            plan = num::capital(name);
        }
    }
    if plan.is_empty() {
        if let Some(name) = str_of(usage, "plan").filter(|name| !name.is_empty()) {
            plan = num::capital(name);
        } else if let Some(name) = str_of(usage, "planName").filter(|name| !name.is_empty()) {
            plan = num::capital(name);
        }
    }
    if plan.is_empty() && nested {
        if let Some(name) = str_of(&root, "plan").filter(|name| !name.is_empty()) {
            plan = num::capital(name);
        }
    }
    let mut daily = num_of(usage, "dailyQuotaRemainingPercent");
    let mut weekly = num_of(usage, "weeklyQuotaRemainingPercent");
    if daily.is_none() && weekly.is_none() {
        // Nested shapes: quota.daily.remainingPercent.
        if let Some(quota) = usage.get("quota") {
            if let Some(d) = quota.get("daily") {
                daily = num_of(d, "remainingPercent").or_else(|| num_of(d, "remaining"));
            }
            if let Some(w) = quota.get("weekly") {
                weekly = num_of(w, "remainingPercent").or_else(|| num_of(w, "remaining"));
            }
        }
    }
    if daily.is_none() && weekly.is_none() {
        return Reading::fail("Devin didn't report plan usage.");
    }
    let mut used = 0.0f64;
    let mut parts = Vec::new();
    let mut windows = Vec::new();
    if let Some(remaining) = daily {
        let value = clamp(100.0 - remaining);
        used = used.max(value);
        parts.push(format!("day {}%", num::custom(value, 0)));
        windows.push(Window {
            label: "day".to_string(),
            used: value,
        });
    }
    if let Some(remaining) = weekly {
        let value = clamp(100.0 - remaining);
        used = used.max(value);
        parts.push(format!("week {}%", num::custom(value, 0)));
        windows.push(Window {
            label: "week".to_string(),
            used: value,
        });
    }
    let mut reset_text = String::new();
    let mut general_reset = None;
    for name in [
        "dailyQuotaResetAtUnix",
        "weeklyQuotaResetAtUnix",
        "resetAt",
        "dailyResetAt",
        "reset_time",
        "resetsAt",
    ] {
        let seconds = if name == "dailyQuotaResetAtUnix" || name == "weeklyQuotaResetAtUnix" {
            str_of(usage, name).and_then(|raw| raw.parse::<f64>().ok())
        } else {
            num_of(usage, name)
        };
        if let Some(seconds) = seconds {
            if let Some(t) = from_unix_secs(seconds) {
                reset_text = format!(" · resets {}", format_local(t, "HH:mm"));
                if name != "dailyQuotaResetAtUnix" && name != "weeklyQuotaResetAtUnix" {
                    general_reset = Some(t);
                }
                break;
            }
        }
    }
    let mut detail = parts.join(" · ") + reset_text.as_str();
    if !plan.is_empty() {
        detail = format!("{plan} · {detail}");
    }
    let mut reading = Reading::new(used, detail);
    reading.plan = plan;
    reading.windows = windows.clone();
    reading.reset_label = reset_text
        .strip_prefix(" · resets ")
        .unwrap_or("")
        .to_string();
    for window in &windows {
        let name = if window.label == "week" {
            "weeklyQuotaResetAtUnix"
        } else {
            "dailyQuotaResetAtUnix"
        };
        let seconds = str_of(usage, name)
            .and_then(|raw| raw.parse::<f64>().ok())
            .or_else(|| num_of(usage, name));
        let reset = seconds.and_then(from_unix_secs);
        reading
            .details
            .push(Reading::percent_detail(&window.label, window.used, reset));
    }
    if let Some(reset) = general_reset {
        reading.details.push(Detail {
            label: "General reset".to_string(),
            value: format_local(reset, "d MMM HH:mm"),
            reset_at: None,
            reset_text: String::new(),
        });
    }
    if reading.ok() {
        reading.observed_at = Some(now);
    }
    reading
}

/// `quota.devinVersion`: latch only a good probe, so a cold-start timeout does
/// not freeze the gate for the process lifetime. The latch is per installed
/// binary: an upgraded binary (a new mtime) is probed again.
pub fn devin_version() -> String {
    let Some(exe) = find_exe("devin") else {
        return String::new();
    };
    devin_version_for(&exe)
}

#[derive(Clone)]
struct VersionLatch {
    exe: PathBuf,
    mtime: Option<SystemTime>,
    version: String,
}

/// The version probe against one binary, for tests and the live path. Tests
/// drive this with a fake `.cmd` instead of touching `PATH`.
pub fn devin_version_for(exe: &Path) -> String {
    static VERSION: Mutex<Option<VersionLatch>> = Mutex::new(None);
    let mtime = std::fs::metadata(exe).and_then(|meta| meta.modified()).ok();
    if let Some(latched) = VERSION.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        if latched.exe.as_path() == exe && latched.mtime == mtime {
            return latched.version;
        }
    }
    let Ok(output) = ProcRunner::new(exe, &["version"])
        .timeout(VERSION_TIMEOUT)
        .run()
    else {
        return String::new();
    };
    if output.timed_out || output.code != 0 {
        return String::new();
    }
    let text = format!(
        "{}\n{}",
        core_io::text_of(&output.stdout),
        core_io::text_of(&output.stderr)
    );
    let Some(version) = parse_devin_version(&text) else {
        return String::new();
    };
    *VERSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(VersionLatch {
        exe: exe.to_path_buf(),
        mtime,
        version: version.clone(),
    });
    version
}

static SEMVER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$",
    )
    .expect("the Devin semver pattern")
});

/// `quota.parseDevinVersion`: the semantic version following `devin`, ignoring
/// the trailing build hash.
pub fn parse_devin_version(output: &str) -> Option<String> {
    let mut fields = output.split_whitespace();
    if fields.next()? != "devin" {
        return None;
    }
    let version = fields.next()?;
    valid_devin_version(version).then(|| version.to_string())
}

/// `quota.validDevinVersion`.
pub fn valid_devin_version(version: &str) -> bool {
    SEMVER.is_match(version)
}

fn clamp(value: f64) -> f64 {
    value.clamp(0.0, 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, 13, 12, 0, 0).unwrap()
    }

    #[test]
    fn parses_the_flat_plan_shape() {
        let reading = parse_devin(
            r#"{"plan":"Pro","dailyQuotaRemainingPercent":38,"weeklyQuotaRemainingPercent":69}"#,
            now(),
        );
        assert_eq!(reading.used, Some(62.0));
        assert!(reading.detail.contains("Pro"));
        assert!(reading.detail.contains("day"));
        assert_eq!(reading.plan, "Pro");
    }

    #[test]
    fn parses_the_nested_plan_status_shape() {
        let reset = (now() + chrono::Duration::hours(1)).timestamp();
        let text = format!(
            r#"{{"userStatus":{{"planStatus":{{"planInfo":{{"planName":"pro"}},"dailyQuotaRemainingPercent":100,"weeklyQuotaRemainingPercent":66,"dailyQuotaResetAtUnix":"{reset}","weeklyQuotaResetAtUnix":"{reset}"}}}}}}"#
        );
        let reading = parse_devin(&text, now());
        assert_eq!(reading.used, Some(34.0));
        for part in ["Pro", "day 0%", "week 34%", "resets"] {
            assert!(reading.detail.contains(part), "{}", reading.detail);
        }
        assert_eq!(reading.windows.len(), 2);
        assert_eq!(reading.details.len(), 2);
    }

    #[test]
    fn missing_quotas_fail() {
        let reading = parse_devin(
            r#"{"userStatus":{"planStatus":{"planInfo":{"planName":"pro"}}}}"#,
            now(),
        );
        assert!(!reading.ok());
    }

    #[test]
    fn credentials_are_parsed_by_hand() {
        let creds = parse_devin_creds(
            "windsurf_api_key = \"k123\"\napi_server_url = \"https://server.codeium.com/\"\n",
        )
        .expect("creds");
        assert_eq!(creds.key, "k123");
        assert_eq!(creds.server, "https://server.codeium.com");
        assert!(parse_devin_creds("windsurf_api_key=\"\"").is_none());
    }

    #[test]
    fn version_ignores_the_build_hash_and_rejects_junk() {
        assert_eq!(
            parse_devin_version("devin 3000.11.3 (9c803229faa4)\n"),
            Some("3000.11.3".to_string())
        );
        for bad in ["", "9c803229faa4", "3000.11", "other 1.2.3"] {
            assert!(parse_devin_version(bad).is_none(), "{bad}");
        }
        for bad in ["", "9c803229faa4", "3000.11"] {
            assert!(!valid_devin_version(bad), "{bad}");
        }
    }

    #[test]
    fn general_reset_becomes_a_detail() {
        let text = format!(
            r#"{{"plan":"Pro","dailyQuotaRemainingPercent":50,"resetAt":{}}}"#,
            (now() + chrono::Duration::hours(3)).timestamp()
        );
        let reading = parse_devin(&text, now());
        assert!(reading.ok());
        assert_eq!(
            reading.details.last().map(|d| d.label.as_str()),
            Some("General reset")
        );
    }
}
