//! Grok Bot reader (`quota/grokbot.go`).
//!
//! Grok Bot is Cursor's desktop Grok client. Its weekly usage is its own quota,
//! separate from the Cursor plan percentage. The sign-in is the active account
//! Cursor's safeStorage sealed into `sand-secrets.json`; it is read in memory
//! only and never refreshed.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use chrono::{DateTime, Utc};
use reqwest::blocking::Client;

use crate::backoff::{check_backoff, clear_backoff, record_backoff};
use crate::core_io;
use crate::model::{QuotaReader, Reading};
use crate::num;
use crate::safe_storage::{decrypt_chromium_v10, unprotect_dpapi};
use crate::time_parse::{format_local, parse_time};

use super::codex::{num_of, str_of};

/// `quota.GrokBotURL`.
pub const GROK_BOT_URL: &str =
    "https://api2.cursor.sh/aiserver.v1.DashboardService/GetSandUsageStatus";

/// The Go reader's HTTP deadline.
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

pub struct GrokBotReader;

impl QuotaReader for GrokBotReader {
    fn id(&self) -> &'static str {
        "grokbot"
    }

    fn present(&self) -> bool {
        grok_bot_present()
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        grok_bot(now)
    }
}

/// `quota.GrokBotHome`: where Grok Bot keeps its Electron state.
pub fn grok_bot_home() -> Option<PathBuf> {
    let base = core_io::app_data();
    if base.is_empty() {
        return None;
    }
    Some(PathBuf::from(base).join("Grok Bot"))
}

/// `quota.GrokBotSecrets`.
pub fn grok_bot_secrets() -> Option<PathBuf> {
    Some(grok_bot_home()?.join("sand-secrets.json"))
}

pub fn grok_bot_present() -> bool {
    grok_bot_secrets().is_some_and(|path| {
        std::fs::metadata(path).is_ok_and(|meta| meta.is_file() || meta.is_dir())
    })
}

/// `quota.GrokBot`.
pub fn grok_bot(now: DateTime<Utc>) -> Reading {
    let Some(secrets) = grok_bot_secrets() else {
        return Reading::fail("Grok Bot isn’t installed, or hasn’t been signed in to.");
    };
    let home = grok_bot_home().unwrap_or_default();
    grok_bot_at(&secrets, &home, GROK_BOT_URL, now)
}

/// `quota.GrokBotAt`.
pub fn grok_bot_at(secrets: &Path, home: &Path, url: &str, now: DateTime<Utc>) -> Reading {
    if !std::fs::metadata(secrets).is_ok_and(|meta| meta.is_file()) {
        return Reading::fail("Grok Bot isn’t installed, or hasn’t been signed in to.");
    }
    let token = match grok_bot_token(secrets, &home.join("Local State")) {
        Ok(token) => token,
        Err(reason) => return Reading::fail(format!("Couldn’t read Grok Bot’s sign-in: {reason}")),
    };
    let Some(token) = token else {
        return Reading::fail("Sign in to Grok Bot first.");
    };
    grok_bot_with(url, &token, now, HTTP_TIMEOUT)
}

/// `quota.GrokBotWith`.
pub fn grok_bot_with(url: &str, token: &str, now: DateTime<Utc>, timeout: Duration) -> Reading {
    if let Some(blocked) = check_backoff(url, now) {
        return blocked;
    }
    let Ok(client) = Client::builder().timeout(timeout).build() else {
        return Reading::fail("Couldn’t reach api2.cursor.sh.");
    };
    let Ok(response) = client
        .post(url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", "Hover")
        .body("{}")
        .send()
    else {
        return Reading::fail("Couldn’t reach api2.cursor.sh.");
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
        return Reading::fail("Grok Bot’s answer couldn’t be read.");
    }
    match status {
        200 => {
            clear_backoff(url);
            parse_grok_bot_usage(&core_io::text_of(&bytes))
        }
        401 | 403 => {
            Reading::fail("api2.cursor.sh refused Grok Bot’s sign-in — open Grok Bot to renew it.")
        }
        429 => record_backoff(url, "api2.cursor.sh", &retry_after, now),
        other => Reading::fail(format!("api2.cursor.sh answered {other}.")),
    }
}

/// `quota.grokBotToken`: the active account's `cursor-access-token`, base64 of
/// the same Chromium v10 blob Cursor seals its own token in.
fn grok_bot_token(secrets: &Path, local_state: &Path) -> Result<Option<String>, String> {
    let bytes = core_io::share_read_file(secrets).map_err(|e| e.to_string())?;
    let top = core_io::parse_json(&core_io::text_of(&bytes)).map_err(|e| e.to_string())?;
    let accounts_text = str_of(&top, "cursor-accounts").unwrap_or("");
    let accounts = core_io::parse_json(accounts_text).map_err(|e| e.to_string())?;
    let active = str_of(&accounts, "active").unwrap_or("");
    let sealed_text = accounts
        .get("accounts")
        .and_then(|all| all.get(active))
        .and_then(|account| str_of(account, "cursor-access-token"))
        .unwrap_or("");
    if sealed_text.is_empty() {
        return Ok(None);
    }
    let sealed = base64::engine::general_purpose::STANDARD
        .decode(sealed_text)
        .map_err(|e| e.to_string())?;
    let key = cursor_os_crypt_key(local_state)?;
    let token = decrypt_chromium_v10(&key, &sealed)?;
    Ok(clean_token(&String::from_utf8_lossy(&token)))
}

/// `quota.cursorOSCryptKey`: Chromium's AES key from Local State, base64 of
/// "DPAPI" then the blob only this Windows user can unseal.
///
/// Shared with the Qoder reader: both apps use Chromium's envelope, and P11
/// may only edit reader files.
pub(crate) fn cursor_os_crypt_key(local_state: &Path) -> Result<[u8; 32], String> {
    let raw = core_io::share_read_file(local_state)
        .map_err(|e| format!("the key file couldn’t be read: {e}"))?;
    let state = core_io::parse_json(&core_io::text_of(&raw))
        .map_err(|e| format!("the key file couldn’t be read: {e}"))?;
    let wrapped_text = state
        .get("os_crypt")
        .and_then(|os_crypt| str_of(os_crypt, "encrypted_key"))
        .unwrap_or("");
    let wrapped = base64::engine::general_purpose::STANDARD
        .decode(wrapped_text)
        .map_err(|_| "the key file holds no DPAPI key".to_string())?;
    if !wrapped.starts_with(b"DPAPI") {
        return Err("the key file holds no DPAPI key".to_string());
    }
    let key =
        unprotect_dpapi(&wrapped[5..]).map_err(|e| format!("the key couldn’t be unsealed: {e}"))?;
    if key.len() != 32 {
        return Err(format!("the key is {} bytes, not 32", key.len()));
    }
    // `try_into` rather than a zeroed buffer: a `[0u8; 32]` literal here reads
    // as a hard-coded AES key to static analysis, and the copy is unnecessary.
    key.try_into()
        .map_err(|_| "the key is not 32 bytes".to_string())
}

/// `quota.CleanToken`: trimmed of white space, then of quotes; `None` when
/// nothing is left.
pub(crate) fn clean_token(text: &str) -> Option<String> {
    let token = text.trim().trim_matches('"');
    (!token.is_empty()).then(|| token.to_string())
}

/// `quota.ParseGrokBotUsage`: one weekly percentage, its reset, and the plan
/// labels the desktop app shows.
pub fn parse_grok_bot_usage(text: &str) -> Reading {
    let Ok(root) = core_io::parse_json(text) else {
        return Reading::fail("Grok Bot’s answer couldn’t be read.");
    };
    let Some(percent) = num_of(&root, "usagePercent") else {
        return Reading::fail("Grok Bot didn’t report weekly usage.");
    };
    let used = percent.clamp(0.0, 100.0);
    let plan = if let Some(plan) = str_of(&root, "cursorPlanName").filter(|plan| !plan.is_empty()) {
        num::capital(plan)
    } else if let Some(plan) = str_of(&root, "grokPlanLabel").filter(|plan| !plan.is_empty()) {
        num::capital(plan)
    } else {
        String::new()
    };
    let mut reset = None;
    let mut reset_label = String::new();
    if let Some(stamp) = str_of(&root, "nextResetTimestampUtc") {
        if let Some(t) = parse_time(stamp) {
            reset = Some(t);
            reset_label = format_local(t, "d MMM");
        }
    }
    let mut detail = if plan.is_empty() {
        String::new()
    } else {
        format!("{plan} · ")
    };
    detail.push_str(&format!("{}% of week", num::custom(used, 0)));
    if !reset_label.is_empty() {
        detail.push_str(" · resets ");
        detail.push_str(&reset_label);
    }
    let mut reading = Reading::new(used, detail);
    reading.plan = plan;
    reading.summary = "Weekly usage".to_string();
    reading.reset_label = reset_label;
    reading.details = vec![Reading::percent_detail("week", used, reset)];
    reading
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_weekly_percentage_and_reset() {
        let reset = parse_time("2026-11-01T15:07:42.181Z").expect("reset");
        let raw = r#"{"usagePercent":95.54793,"nextResetTimestampUtc":"2026-11-01T15:07:42.181Z","cursorPlanName":"Pro","grokPlanLabel":"Grok Bot Plan"}"#;
        let reading = parse_grok_bot_usage(raw);
        assert_eq!(reading.used, Some(95.54793));
        assert_eq!(reading.plan, "Pro");
        assert_eq!(reading.summary, "Weekly usage");
        assert_eq!(reading.details.len(), 1);
        assert_eq!(reading.details[0].label, "Week");
        assert_eq!(reading.details[0].value, "96% used");
        assert_eq!(reading.details[0].reset_at, Some(reset));
        assert!(!parse_grok_bot_usage("{}").ok());
        assert!(!parse_grok_bot_usage("[").ok());
    }

    #[test]
    fn tokens_are_trimmed_of_space_and_quotes() {
        assert_eq!(clean_token("  \"abc\" \n"), Some("abc".to_string()));
        assert_eq!(clean_token("   "), None);
        assert_eq!(clean_token("\"\""), None);
    }

    #[test]
    fn the_dpapi_key_round_trips_through_local_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let key = [0x5Au8; 32];
        let wrapped = crate::safe_storage::protect_dpapi(&key).expect("protect");
        let mut encoded = b"DPAPI".to_vec();
        encoded.extend_from_slice(&wrapped);
        let local_state = dir.path().join("Local State");
        let document = format!(
            r#"{{"os_crypt":{{"encrypted_key":"{}"}}}}"#,
            base64::engine::general_purpose::STANDARD.encode(encoded)
        );
        std::fs::write(&local_state, document).expect("local state");
        assert_eq!(cursor_os_crypt_key(&local_state).expect("key"), key);

        std::fs::write(
            &local_state,
            r#"{"os_crypt":{"encrypted_key":"bm90IGRwYXBp"}}"#,
        )
        .expect("local state");
        assert_eq!(
            cursor_os_crypt_key(&local_state).unwrap_err(),
            "the key file holds no DPAPI key"
        );
    }
}
