//! Core file IO and JSON, as `internal/core` provides them on Windows.
//!
//! - `%APPDATA%\tidemark` support folder and the `failure.log` line logger.
//! - Share-mode open and read: others may rename or delete a file while it is
//!   being read, as Rust's `File::open` allows and Go's `os.Open` does not.
//! - Atomic rename with `FileRenameInfoEx` POSIX semantics and a retry loop for
//!   the antivirus / reader window that refuses both renames.
//! - A JSON parser that keeps object key order and duplicate keys, caps nesting
//!   at 64, refuses trailing content, and decodes UTF-8/UTF-16 BOMs lossily the
//!   way `File.ReadAllText` does.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, GENERIC_READ, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FileRenameInfoEx, MoveFileExW, SetFileInformationByHandle, DELETE,
    FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    MOVEFILE_REPLACE_EXISTING, OPEN_EXISTING,
};

// FILE_RENAME_INFO's flags are not exported by the windows crate.
const FILE_RENAME_FLAG_REPLACE_IF_EXISTS: u32 = 0x1;
const FILE_RENAME_FLAG_POSIX_SEMANTICS: u32 = 0x2;

/// `%APPDATA%` (roaming). Empty when Windows has none.
pub fn app_data() -> String {
    std::env::var("APPDATA").unwrap_or_default()
}

/// `%APPDATA%\tidemark`, or `TIDEMARK_DATA_DIR`, made once.
pub fn support_dir() -> &'static Path {
    static SUPPORT: OnceLock<PathBuf> = OnceLock::new();
    SUPPORT.get_or_init(|| {
        let dir = resolve_support_dir(
            std::env::var("TIDEMARK_DATA_DIR").ok().as_deref(),
            &app_data(),
            &std::env::temp_dir(),
        );
        let _ = std::fs::create_dir_all(&dir);
        dir
    })
}

/// The pure part of [`support_dir`], so tests need no process-global env.
pub fn resolve_support_dir(over: Option<&str>, app_data: &str, temp: &Path) -> PathBuf {
    if let Some(dir) = over.filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    let base = if app_data.is_empty() {
        temp.to_path_buf()
    } else {
        PathBuf::from(app_data)
    };
    base.join(crate::legacy::SUPPORT_DIR)
}

pub fn settings_file() -> PathBuf {
    support_dir().join("settings.json")
}

pub fn log_file() -> PathBuf {
    support_dir().join("failure.log")
}

static LOG_GATE: Mutex<()> = Mutex::new(());

/// One line to stderr and to `failure.log`. Logging never takes the app down.
pub fn logf(message: &str) {
    eprintln!("tidemark-quota: {message}");
    let _gate = LOG_GATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file())
    {
        let _ = writeln!(f, "{message}");
    }
}

/// One line to stderr and `failure.log`, with `format!` arguments.
#[macro_export]
macro_rules! logf {
    ($($arg:tt)*) => {
        $crate::core_io::logf(&format!($($arg)*))
    };
}

fn wide(path: &Path) -> Vec<u16> {
    let mut out: Vec<u16> = path.as_os_str().encode_wide().collect();
    out.push(0);
    out
}

/// A Windows error as the Win32 code `io::Error` callers expect. The crate
/// hands back `HRESULT_FROM_WIN32`, where `locked` would not recognise
/// `ERROR_ACCESS_DENIED`.
fn io_error(e: windows::core::Error) -> io::Error {
    let hr = e.code().0 as u32;
    let code = if hr & 0xFFFF_0000 == 0x8007_0000 {
        (hr & 0xFFFF) as i32
    } else {
        hr as i32
    };
    io::Error::from_raw_os_error(code)
}

/// `core.Open`: a read handle that lets others rename or delete the file.
pub fn share_open(path: &Path) -> io::Result<File> {
    let name = wide(path);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(io_error)?;
    Ok(unsafe { File::from_raw_handle(handle.0 as _) })
}

/// `core.ReadFile`: the whole file, opened with [`share_open`].
pub fn share_read_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut f = share_open(path)?;
    let mut out = Vec::new();
    f.read_to_end(&mut out)?;
    Ok(out)
}

/// `core.Rename`: replace the target, retrying while a handle keeps it locked.
///
/// `MoveFileExW` is tried first. When it answers "access denied" the rename is
/// retried with `FileRenameInfoEx` POSIX semantics, which works while another
/// handle is open. Both are retried with a doubling wait for about two seconds,
/// covering an antivirus scan of the temporary file.
pub fn rename_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut wait = Duration::from_millis(1);
    loop {
        match rename_once(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if !locked(&e) || wait > Duration::from_secs(2) => return Err(e),
            Err(_) => {
                std::thread::sleep(wait);
                wait *= 2;
            }
        }
    }
}

fn rename_once(from: &Path, to: &Path) -> io::Result<()> {
    let old = wide(from);
    let new = wide(to);
    match unsafe {
        MoveFileExW(
            PCWSTR(old.as_ptr()),
            PCWSTR(new.as_ptr()),
            MOVEFILE_REPLACE_EXISTING,
        )
    } {
        Ok(()) => Ok(()),
        Err(e) => {
            let err = io_error(e);
            if err.raw_os_error() != Some(ERROR_ACCESS_DENIED.0 as i32) {
                return Err(err);
            }
            posix_rename(from, to).map_err(|_| err)
        }
    }
}

fn locked(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(code)
            if code == ERROR_ACCESS_DENIED.0 as i32 || code == ERROR_SHARING_VIOLATION.0 as i32
    )
}

/// `core.posixRename`: `FileRenameInfoEx` with POSIX semantics.
fn posix_rename(from: &Path, to: &Path) -> io::Result<()> {
    let old = wide(from);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(old.as_ptr()),
            DELETE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .map_err(io_error)?;
    let result = {
        let mut name: Vec<u16> = to.as_os_str().encode_wide().collect();
        name.push(0);
        // Without the NUL: FileNameLength says how long it is.
        let name = &name[..name.len() - 1];
        let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
        let size = offset + name.len() * 2 + 2;
        let words = size.div_ceil(8);
        let mut buffer = vec![0u64; words];
        let info = buffer.as_mut_ptr() as *mut FILE_RENAME_INFO;
        unsafe {
            (*info).Anonymous.Flags =
                FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS;
            (*info).RootDirectory = HANDLE::default();
            (*info).FileNameLength = (name.len() * 2) as u32;
            let dst = (buffer.as_mut_ptr() as *mut u8).add(offset) as *mut u16;
            std::ptr::copy_nonoverlapping(name.as_ptr(), dst, name.len());
            SetFileInformationByHandle(
                handle,
                FileRenameInfoEx,
                buffer.as_ptr() as *const core::ffi::c_void,
                size as u32,
            )
        }
        .map_err(io_error)
    };
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

/// Write `bytes` to `path.tmp`, then rename it over `path`. The target is never
/// partial: a failed rename leaves the old file intact.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    rename_retry(&tmp, path)
}

/// `core.TextOf`: a file's bytes as `File.ReadAllText` makes them text.
pub fn text_of(bytes: &[u8]) -> String {
    if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        return utf16_lossy(&bytes[2..], true);
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        return utf16_lossy(&bytes[2..], false);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn utf16_lossy(bytes: &[u8], little_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little_endian {
                u16::from(pair[0]) | (u16::from(pair[1]) << 8)
            } else {
                (u16::from(pair[0]) << 8) | u16::from(pair[1])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

/// Read a file as text, with the BOM rules above.
pub fn read_text_file(path: &Path) -> io::Result<String> {
    Ok(text_of(&share_read_file(path)?))
}

/// Whether a JWT access token's payload `exp` is within 60 s of `now`, the
/// margin that lets the renewal wrapper act before the next request is
/// guaranteed to be refused. A token that is not a decodable JWT proves
/// nothing, so it is not called expired.
pub fn jwt_expired(token: &str, now: DateTime<Utc>) -> bool {
    let Some(payload) = token.split('.').nth(1) else {
        return false;
    };
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(payload) else {
        return false;
    };
    let Ok(root) = parse_json(&text_of(&bytes)) else {
        return false;
    };
    root.get("exp")
        .and_then(JsonValue::as_f64)
        .is_some_and(|exp| exp <= (now.timestamp() + 60) as f64)
}

// MARK: JSON

/// A parsed JSON value. Objects keep their order and duplicates, since a class
/// reads its properties in file order and the last of two wins. A number keeps
/// its text as written.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    pub fn is_null(&self) -> bool {
        matches!(self, JsonValue::Null)
    }

    /// The property's value; the last one when a name repeats.
    pub fn get(&self, name: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(props) => props
                .iter()
                .rev()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// A finite number, as Go's `F64` reads one.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsonValue::Num(text) => text.parse::<f64>().ok().filter(|f| f.is_finite()),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            JsonValue::Num(text) if !text.contains(['.', 'e', 'E']) => text.parse().ok(),
            _ => None,
        }
    }

    pub fn items(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn props(&self) -> Option<&[(String, JsonValue)]> {
        match self {
            JsonValue::Object(props) => Some(props),
            _ => None,
        }
    }

    /// The value as compact JSON with the parser's order and number text.
    pub fn compact(&self) -> String {
        let mut out = String::new();
        self.write_compact(&mut out);
        out
    }

    fn write_compact(&self, out: &mut String) {
        match self {
            JsonValue::Null => out.push_str("null"),
            JsonValue::Bool(true) => out.push_str("true"),
            JsonValue::Bool(false) => out.push_str("false"),
            JsonValue::Num(text) => out.push_str(text),
            JsonValue::Str(s) => crate::protocol::write_json_string(s, out),
            JsonValue::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_compact(out);
                }
                out.push(']');
            }
            JsonValue::Object(props) => {
                out.push('{');
                for (i, (key, value)) in props.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    crate::protocol::write_json_string(key, out);
                    out.push(':');
                    value.write_compact(out);
                }
                out.push('}');
            }
        }
    }
}

/// `core.ParseJSON`: one document, no comments, no trailing commas, only the
/// four JSON whitespace characters, nothing after the value, depth at most 64.
pub fn parse_json(text: &str) -> Result<JsonValue, String> {
    let mut parser = Parser {
        bytes: text.as_bytes(),
        at: 0,
        depth: 0,
    };
    parser.ws();
    if parser.at == parser.bytes.len() {
        return Err("empty document".to_string());
    }
    let value = parser.value()?;
    parser.ws();
    if parser.at != parser.bytes.len() {
        return Err(format!("content after the value at {}", parser.at));
    }
    Ok(value)
}

/// Parse a file's bytes as text first, with the BOM and lossy rules.
pub fn parse_json_bytes(bytes: &[u8]) -> Result<JsonValue, String> {
    parse_json(&text_of(bytes))
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self, i: usize) -> Option<u8> {
        self.bytes.get(i).copied()
    }

    fn ws(&mut self) {
        while let Some(c) = self.peek(self.at) {
            if matches!(c, b' ' | b'\t' | b'\n' | b'\r') {
                self.at += 1;
            } else {
                break;
            }
        }
    }

    fn value(&mut self) -> Result<JsonValue, String> {
        match self.peek(self.at) {
            None => Err(format!("unexpected character at {}", self.at)),
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(JsonValue::Str(self.string()?)),
            Some(b't') => self.literal("true", JsonValue::Bool(true)),
            Some(b'f') => self.literal("false", JsonValue::Bool(false)),
            Some(b'n') => self.literal("null", JsonValue::Null),
            Some(c) if c == b'-' || c.is_ascii_digit() => self.number(),
            Some(_) => Err(format!("unexpected character at {}", self.at)),
        }
    }

    fn literal(&mut self, word: &str, value: JsonValue) -> Result<JsonValue, String> {
        if self.bytes[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            Ok(value)
        } else {
            Err(format!("bad literal at {}", self.at))
        }
    }

    fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > 64 {
            return Err("deeper than 64".to_string());
        }
        Ok(())
    }

    fn object(&mut self) -> Result<JsonValue, String> {
        self.enter()?;
        self.at += 1;
        let mut out: Vec<(String, JsonValue)> = Vec::new();
        self.ws();
        if self.peek(self.at) == Some(b'}') {
            self.at += 1;
            self.depth -= 1;
            return Ok(JsonValue::Object(out));
        }
        loop {
            self.ws();
            if self.peek(self.at) != Some(b'"') {
                return Err(format!("expected a property name at {}", self.at));
            }
            let key = self.string()?;
            self.ws();
            if self.peek(self.at) != Some(b':') {
                return Err(format!("expected ':' at {}", self.at));
            }
            self.at += 1;
            self.ws();
            let value = self.value()?;
            out.push((key, value));
            self.ws();
            match self.peek(self.at) {
                Some(b',') => {
                    self.at += 1;
                    continue;
                }
                Some(b'}') => {
                    self.at += 1;
                    break;
                }
                _ => return Err(format!("expected ',' or '}}' at {}", self.at)),
            }
        }
        self.depth -= 1;
        Ok(JsonValue::Object(out))
    }

    fn array(&mut self) -> Result<JsonValue, String> {
        self.enter()?;
        self.at += 1;
        let mut out: Vec<JsonValue> = Vec::new();
        self.ws();
        if self.peek(self.at) == Some(b']') {
            self.at += 1;
            self.depth -= 1;
            return Ok(JsonValue::Array(out));
        }
        loop {
            self.ws();
            out.push(self.value()?);
            self.ws();
            match self.peek(self.at) {
                Some(b',') => {
                    self.at += 1;
                    continue;
                }
                Some(b']') => {
                    self.at += 1;
                    break;
                }
                _ => return Err(format!("expected ',' or ']' at {}", self.at)),
            }
        }
        self.depth -= 1;
        Ok(JsonValue::Array(out))
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while matches!(self.peek(self.at), Some(c) if c.is_ascii_digit()) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Result<JsonValue, String> {
        let start = self.at;
        if self.peek(self.at) == Some(b'-') {
            self.at += 1;
        }
        match self.peek(self.at) {
            Some(b'0') => self.at += 1,
            Some(c) if (b'1'..=b'9').contains(&c) => {
                self.digits();
            }
            _ => return Err(format!("bad number at {start}")),
        }
        if self.peek(self.at) == Some(b'.') {
            self.at += 1;
            if self.digits() == 0 {
                return Err(format!("bad number at {start}"));
            }
        }
        if matches!(self.peek(self.at), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(self.at), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return Err(format!("bad number at {start}"));
            }
        }
        let text = String::from_utf8_lossy(&self.bytes[start..self.at]).into_owned();
        Ok(JsonValue::Num(text))
    }

    fn hex4(&mut self) -> Result<u16, String> {
        if self.at + 4 > self.bytes.len() {
            return Err("short \\u escape".to_string());
        }
        let mut value: u16 = 0;
        for i in 0..4 {
            let c = self.bytes[self.at + i];
            let digit = match c {
                b'0'..=b'9' => u16::from(c - b'0'),
                b'a'..=b'f' => u16::from(c - b'a' + 10),
                b'A'..=b'F' => u16::from(c - b'A' + 10),
                _ => return Err("bad \\u escape".to_string()),
            };
            value = value * 16 + digit;
        }
        self.at += 4;
        Ok(value)
    }

    fn string(&mut self) -> Result<String, String> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let start = self.at;
            while let Some(c) = self.peek(self.at) {
                if c == b'"' || c == b'\\' || c < 0x20 {
                    break;
                }
                self.at += 1;
            }
            // Input is already valid UTF-8, so a slice boundary is a char boundary.
            out.push_str(&String::from_utf8_lossy(&self.bytes[start..self.at]));
            match self.peek(self.at) {
                None => return Err("unterminated string".to_string()),
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.at += 1;
                    let Some(escape) = self.peek(self.at) else {
                        return Err("open escape".to_string());
                    };
                    self.at += 1;
                    match escape {
                        b'"' | b'\\' | b'/' => out.push(escape as char),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let high = self.hex4()?;
                            match high {
                                0xD800..=0xDBFF => {
                                    if !self.bytes[self.at..].starts_with(b"\\u") {
                                        return Err("lone surrogate".to_string());
                                    }
                                    self.at += 2;
                                    let low = self.hex4()?;
                                    if !(0xDC00..=0xDFFF).contains(&low) {
                                        return Err("lone surrogate".to_string());
                                    }
                                    let scalar = 0x10000
                                        + ((u32::from(high) - 0xD800) << 10)
                                        + (u32::from(low) - 0xDC00);
                                    out.push(char::from_u32(scalar).ok_or("lone surrogate")?);
                                }
                                0xDC00..=0xDFFF => return Err("lone surrogate".to_string()),
                                _ => {
                                    out.push(char::from_u32(u32::from(high)).unwrap_or('\u{FFFD}'))
                                }
                            }
                        }
                        _ => return Err(format!("bad escape at {}", self.at)),
                    }
                }
                Some(_) => return Err(format!("control character in a string at {}", self.at)),
            }
        }
    }
}

/// The file name of a path without its extension, for readers that key by tool.
pub fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(OsStr::to_string_lossy)
        .unwrap_or_default()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    #[test]
    fn jwt_expiry_needs_a_decodable_payload() {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use base64::Engine as _;
        use chrono::{TimeZone, Utc};
        let now = Utc.with_ymd_and_hms(2026, 11, 15, 1, 30, 0).unwrap();
        let jwt = |payload: &str| {
            format!(
                "{}.{}.x",
                URL_SAFE_NO_PAD.encode(b"{\"alg\":\"none\"}"),
                URL_SAFE_NO_PAD.encode(payload)
            )
        };
        assert!(jwt_expired(&jwt(r#"{"exp":1700000000}"#), now));
        assert!(jwt_expired(
            &jwt(&format!(r#"{{"exp":{}}}"#, now.timestamp() + 59)),
            now
        ));
        assert!(!jwt_expired(
            &jwt(&format!(r#"{{"exp":{}}}"#, now.timestamp() + 61)),
            now
        ));
        for not_a_jwt in ["", "synthetic-token", "a.b", "a.!!!!.c", "a.b.c"] {
            assert!(!jwt_expired(not_a_jwt, now), "{not_a_jwt}");
        }
    }

    #[test]
    fn share_open_allows_rename_while_streaming() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("index.dat");
        std::fs::write(&target, b"0").expect("write");
        let held = share_open(&target).expect("open");
        let tmp = dir.path().join("index.dat.tmp");
        std::fs::write(&tmp, b"1").expect("tmp");
        rename_retry(&tmp, &target).expect("rename over a file being streamed");
        assert_eq!(share_read_file(&target).expect("read"), b"1");
        drop(held);
    }

    #[test]
    fn share_read_file_allows_rename_while_open() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("index.dat");
        std::fs::write(&target, b"0").expect("write");
        let stop = Arc::new(AtomicBool::new(false));
        let failures = Arc::new(AtomicUsize::new(0));
        let reader = {
            let target = target.clone();
            let stop = Arc::clone(&stop);
            let failures = Arc::clone(&failures);
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    if share_read_file(&target).is_err() {
                        failures.fetch_add(1, Ordering::SeqCst);
                    }
                }
            })
        };
        for i in 0..100 {
            let tmp = target.with_extension("tmp");
            std::fs::write(&tmp, i.to_string()).expect("tmp");
            rename_retry(&tmp, &target).expect("rename while read");
        }
        stop.store(true, Ordering::SeqCst);
        reader.join().expect("reader");
        assert_eq!(failures.load(Ordering::SeqCst), 0, "reads failed");
        assert_eq!(share_read_file(&target).expect("read"), b"99");
    }

    #[test]
    fn atomic_rename_retry_survives_two_second_deny() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("settings.json");
        let tmp = dir.path().join("settings.json.tmp");
        std::fs::write(&target, b"old").expect("old");
        std::fs::write(&tmp, b"new").expect("new");
        let marker = dir.path().join("held");
        // A second process holds the target with FILE_SHARE_READ only, which
        // refuses both MoveFileExW and the POSIX rename until it closes.
        let script = format!(
            "$f=[IO.File]::Open('{}','Open','Read','Read'); Set-Content -Path '{}' -Value 'ready'; Start-Sleep -Milliseconds 1200; $f.Close()",
            target.display(),
            marker.display()
        );
        let mut helper = Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .spawn()
            .expect("helper");
        let deadline = Instant::now() + Duration::from_secs(15);
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(marker.exists(), "helper never held the file");
        let started = Instant::now();
        rename_retry(&tmp, &target).expect("rename after the deny");
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(3), "took {elapsed:?}");
        assert_eq!(std::fs::read(&target).expect("read"), b"new");
        let _ = helper.wait();
    }

    #[test]
    fn write_atomic_leaves_no_partial_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("settings.json");
        write_atomic(&target, b"first").expect("first");
        write_atomic(&target, b"second").expect("second");
        assert_eq!(std::fs::read(&target).expect("read"), b"second");
        assert!(!dir.path().join("settings.json.tmp").exists());
    }

    #[test]
    fn parse_json_preserves_key_order_and_depth_64() {
        let value = parse_json(r#" {"a":1,"a":"\u00e9\uD83D\uDC4B\/","n":-0.5e+2} "#).unwrap();
        let JsonValue::Object(props) = &value else {
            panic!("not an object");
        };
        assert_eq!(props[0].0, "a");
        assert_eq!(props[1].0, "a");
        assert_eq!(props[2].0, "n");
        // Duplicate keys keep both, and Get reads the last.
        assert_eq!(value.get("a").unwrap().as_str(), Some("é👋/"));
        assert_eq!(value.get("n").unwrap().as_f64(), Some(-50.0));

        let ok = format!("{}{}", "[".repeat(64), "]".repeat(64));
        assert!(parse_json(&ok).is_ok(), "64 deep is allowed");
        let deep = format!("{}{}", "[".repeat(65), "]".repeat(65));
        assert!(parse_json(&deep).is_err(), "65 deep is refused");

        for bad in [
            "",
            " ",
            "{",
            r#"{"a":1,}"#,
            "[1,]",
            "// c\n{}",
            "{} x",
            "01",
            "1.",
            ".5",
            "+1",
            "'a'",
            "\"a\u{1}\"",
            r#""\x""#,
            r#""\uD800""#,
            r#""\uDC00""#,
            "NaN",
            "{a:1}",
            "\u{a0}{}",
            "tru",
        ] {
            assert!(parse_json(bad).is_err(), "{bad:?} parsed");
        }
    }

    #[test]
    fn text_of_follows_the_byte_order_mark() {
        let cases: &[(&[u8], &str)] = &[
            (b"\xEF\xBB\xBF{}", "{}"),
            (b"\xFF\xFE{\x00}\x00", "{}"),
            (b"a\xFFb", "a\u{FFFD}b"),
            (b"a\xFF\xFEb", "a\u{FFFD}\u{FFFD}b"),
            (b"a\xE2\x82b", "a\u{FFFD}b"),
            (b"\xF0\x9F\x91", "\u{FFFD}"),
            (b"\xED\xA0\x80", "\u{FFFD}\u{FFFD}\u{FFFD}"),
        ];
        for (bytes, want) in cases {
            assert_eq!(&text_of(bytes), want, "{bytes:?}");
        }
    }

    #[test]
    fn parse_json_reads_utf16_documents() {
        let value = parse_json_bytes(b"\xFF\xFE{\x00\"\x00a\x00\"\x00:\x001\x00}\x00").unwrap();
        assert_eq!(value.get("a").unwrap().as_i64(), Some(1));
    }
}
