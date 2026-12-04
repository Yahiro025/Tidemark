//! Codex rollout tail (`quota/codex_tail.go`, `quota/codex_stream.go`).
//!
//! Rollouts reach hundreds of MB and only the last accepted line matters, so the
//! scan walks backwards from the end in fixed windows. The newest line is
//! usually under 10 KB from the end, so one 256 KiB window settles it. Lines over
//! 64 KiB use the bounded streaming projection, which validates the whole
//! document without holding it.

use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

use chrono::{DateTime, Utc};

use crate::core_io::{self, JsonValue};
use crate::model::Reading;
use crate::num;

use super::codex::parse_codex_line;

/// How much each backward step reads.
pub const CODEX_TAIL_WINDOW: usize = 256 << 10;
/// The longest line the fast path holds; larger lines stream.
pub const CODEX_LINE_CAP: usize = 64 << 10;

const LIMITS_KEY: &[u8] = b"\"rate_limits\"";
const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// Random access to a file's bytes, as Go's `io.ReaderAt`. A short read must be
/// an error so a rollout that shrank mid-scan is retried instead of trusted.
pub trait ReaderAt {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;
}

impl ReaderAt for std::fs::File {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        use std::os::windows::fs::FileExt;
        let n = self.seek_read(buf, offset)?;
        if n < buf.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "short read at the end of the file",
            ));
        }
        Ok(n)
    }
}

impl ReaderAt for &[u8] {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let offset = offset as usize;
        if offset >= self.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "offset past the end",
            ));
        }
        let n = buf.len().min(self.len() - offset);
        buf[..n].copy_from_slice(&self[offset..offset + n]);
        if n < buf.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "short read at the end of the slice",
            ));
        }
        Ok(n)
    }
}

/// `quota.rolloutLimits`: one rollout file's newest accepted rate-limits line,
/// opened with the share modes Codex's writer needs.
pub fn rollout_limits(path: &Path, now: DateTime<Utc>) -> io::Result<Option<Reading>> {
    let file = core_io::share_open(path)?;
    let mut last_err = None;
    // Codex may rewrite the file while it is scanned. Reads past the size taken
    // at the start come up short; start over at the new size instead of showing
    // Codex as failed.
    for _ in 0..3 {
        match rollout_scan_once(&file, now) {
            Ok(reading) => return Ok(reading),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => last_err = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "the rollout kept shrinking")
    }))
}

fn rollout_scan_once(file: &std::fs::File, now: DateTime<Utc>) -> io::Result<Option<Reading>> {
    let size = file.metadata()?.len() as i64;
    if size >= 2 {
        let mut bom = [0u8; 2];
        file.read_at(&mut bom, 0)?;
        if bom == [0xFF, 0xFE] || bom == [0xFE, 0xFF] {
            return last_rate_limits_utf16(file, size, now, bom);
        }
    }
    last_rate_limits(file, size, now, CODEX_TAIL_WINDOW, CODEX_LINE_CAP)
}

/// `quota.lastRateLimits`: the last line, in file order, that holds
/// `"rate_limits"` and that [`parse_codex_line`] accepts. Lines end at `\n` or
/// `\r`, and the unterminated last line counts. `size` is read once, so bytes
/// appended meanwhile are ignored.
pub fn last_rate_limits<R: ReaderAt + ?Sized>(
    r: &R,
    size: i64,
    now: DateTime<Utc>,
    window: usize,
    line_cap: usize,
) -> io::Result<Option<Reading>> {
    if size <= 0 || window == 0 {
        return Ok(None);
    }
    // No line is longer than the file, so a small file keeps the line buffer small.
    let limit = line_cap.min(size as usize);
    let mut buf = vec![0u8; window.min(size as usize)];
    // The back of a line whose front lies in an earlier window, filled from the
    // right so a finished line is one slice. Allocated on first use.
    let mut store: Vec<u8> = Vec::new();
    let mut start = limit;
    let mut skipping = false;
    let mut line_end = size;
    let mut scratch: Vec<u8> = Vec::new();

    let mut pos = size;
    while pos > 0 {
        let n = (buf.len() as i64).min(pos) as usize;
        pos -= n as i64;
        let chunk = &mut buf[..n];
        let got = r.read_at(chunk, pos as u64)?;
        if got < n {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the rollout is shorter than its measured size",
            ));
        }
        let mut end = n;
        let mut i = n as i64 - 1;
        while i >= 0 {
            let at = i as usize;
            if chunk[at] != b'\n' && chunk[at] != b'\r' {
                i -= 1;
                continue;
            }
            if !skipping {
                let front = &chunk[at + 1..end];
                if front.len() <= start {
                    let line: &[u8] = if start == limit {
                        front
                    } else {
                        if store.is_empty() {
                            store = vec![0u8; limit];
                        }
                        let from = start - front.len();
                        store[from..start].copy_from_slice(front);
                        // The stored back runs from `start` to the buffer's end,
                        // so the whole line is the front plus that tail.
                        &store[from..]
                    };
                    if let Some(reading) = accept(line, false, now) {
                        return Ok(Some(reading));
                    }
                } else {
                    skipping = true;
                }
            }
            if skipping {
                if let Some(reading) = large(r, pos + i + 1, line_end, 0, false, now, &mut scratch)?
                {
                    return Ok(Some(reading));
                }
            }
            line_end = pos + i;
            skipping = false;
            start = limit;
            end = at;
            i -= 1;
        }
        // chunk[:end] is the back of a line that begins in an earlier window.
        if end > 0 && !skipping {
            if end > start {
                skipping = true;
                start = limit;
            } else {
                if store.is_empty() {
                    store = vec![0u8; limit];
                }
                start -= end;
                store[start..start + end].copy_from_slice(&chunk[..end]);
            }
        }
    }
    // What is stored now is the line that begins at offset 0.
    if !skipping && start < limit {
        if let Some(reading) = accept(&store[start..], true, now) {
            return Ok(Some(reading));
        }
    }
    if skipping {
        return large(r, 0, line_end, 0, true, now, &mut scratch);
    }
    Ok(None)
}

fn accept(line: &[u8], first: bool, now: DateTime<Utc>) -> Option<Reading> {
    if !contains(line, LIMITS_KEY) {
        return None;
    }
    // `ReadAllText` drops a UTF-8 BOM; only the first line can carry one.
    let line = if first {
        line.strip_prefix(&UTF8_BOM[..]).unwrap_or(line)
    } else {
        line
    };
    parse_codex_line(&core_io::text_of(line), now)
}

fn large<R: ReaderAt + ?Sized>(
    r: &R,
    start: i64,
    end: i64,
    encoding: u8,
    first: bool,
    now: DateTime<Utc>,
    scratch: &mut Vec<u8>,
) -> io::Result<Option<Reading>> {
    oversized_codex(r, start, end, encoding, first, now, scratch)
}

/// `quota.lastRateLimitsUTF16`: UTF-16 delimiters are found on code-unit
/// boundaries; only candidate lines are decoded, through the same lossy decoder
/// the legacy whole-file read used.
fn last_rate_limits_utf16<R: ReaderAt + ?Sized>(
    r: &R,
    size: i64,
    now: DateTime<Utc>,
    bom: [u8; 2],
) -> io::Result<Option<Reading>> {
    let end = size - (size - 2) % 2; // discard an incomplete final code unit
    let mut buf = vec![0u8; CODEX_TAIL_WINDOW];
    let mut line = vec![0u8; CODEX_LINE_CAP + 2];
    line[0] = bom[0];
    line[1] = bom[1];
    let mut needle = vec![0u8; 2 * LIMITS_KEY.len()];
    for (i, &c) in LIMITS_KEY.iter().enumerate() {
        if bom[0] == 0xFF {
            needle[2 * i] = c;
        } else {
            needle[2 * i + 1] = c;
        }
    }
    let encoding = if bom[0] == 0xFE { 2 } else { 1 };
    let mut start = line.len();
    let mut skipping = false;
    let mut line_end = end;
    let mut scratch: Vec<u8> = Vec::new();

    let mut pos = end;
    while pos > 2 {
        let n = (buf.len() as i64).min(pos - 2) as usize;
        pos -= n as i64;
        let chunk = &mut buf[..n];
        let got = r.read_at(chunk, pos as u64)?;
        if got != n {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the rollout is shorter than its measured size",
            ));
        }
        if n >= 2 {
            let mut i = n - 2;
            loop {
                let unit = if bom[0] == 0xFE {
                    (u16::from(chunk[i]) << 8) | u16::from(chunk[i + 1])
                } else {
                    u16::from(chunk[i]) | (u16::from(chunk[i + 1]) << 8)
                };
                if unit == u16::from(b'\r') || unit == u16::from(b'\n') {
                    if !skipping && start < line.len() && contains(&line[start..], &needle) {
                        line[start - 2..start].copy_from_slice(&bom);
                        let text = core_io::text_of(&line[start - 2..]);
                        if text.contains("\"rate_limits\"") {
                            if let Some(reading) = parse_codex_line(&text, now) {
                                return Ok(Some(reading));
                            }
                        }
                    }
                    if skipping {
                        if let Some(reading) = large(
                            r,
                            pos + i as i64 + 2,
                            line_end,
                            encoding,
                            false,
                            now,
                            &mut scratch,
                        )? {
                            return Ok(Some(reading));
                        }
                    }
                    line_end = pos + i as i64;
                    start = line.len();
                    skipping = false;
                } else if !skipping {
                    if start <= 2 {
                        skipping = true;
                    } else {
                        start -= 2;
                        line[start..start + 2].copy_from_slice(&chunk[i..i + 2]);
                    }
                }
                if i == 0 {
                    break;
                }
                i -= 2;
            }
        }
    }
    if !skipping && start < line.len() && contains(&line[start..], &needle) {
        line[start - 2..start].copy_from_slice(&bom);
        let text = core_io::text_of(&line[start - 2..]);
        if text.contains("\"rate_limits\"") {
            return Ok(parse_codex_line(&text, now));
        }
    }
    if skipping {
        return large(r, 2, line_end, encoding, false, now, &mut scratch);
    }
    Ok(None)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

// MARK: bounded section readers

struct ExactSection<'a, R: ReaderAt + ?Sized> {
    r: &'a R,
    pos: i64,
    end: i64,
}

impl<R: ReaderAt + ?Sized> Read for ExactSection<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.end || buf.is_empty() {
            return Ok(0);
        }
        let want = (self.end - self.pos).min(buf.len() as i64) as usize;
        let n = self.r.read_at(&mut buf[..want], self.pos as u64)?;
        self.pos += n as i64;
        if n < want {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "short read inside the record",
            ));
        }
        Ok(n)
    }
}

/// `quota.utf16Reader`: decodes the same unpaired code units as `core.TextOf`.
struct Utf16Reader<R: Read> {
    r: BufReader<R>,
    le: bool,
    pending_unit: Option<u16>,
    decoded: Vec<u8>,
    at: usize,
}

impl<R: Read> Utf16Reader<R> {
    fn new(r: R, le: bool) -> Self {
        Utf16Reader {
            r: BufReader::new(r),
            le,
            pending_unit: None,
            decoded: Vec::new(),
            at: 0,
        }
    }

    fn unit(&mut self) -> io::Result<Option<u16>> {
        if let Some(unit) = self.pending_unit.take() {
            return Ok(Some(unit));
        }
        let mut pair = [0u8; 2];
        if self.r.read(&mut pair[..1])? == 0 {
            return Ok(None);
        }
        if self.r.read(&mut pair[1..2])? == 0 {
            return Ok(None);
        }
        Ok(Some(if self.le {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        }))
    }

    fn next_char(&mut self) -> io::Result<Option<char>> {
        let Some(unit) = self.unit()? else {
            return Ok(None);
        };
        if (0xD800..0xDC00).contains(&unit) {
            match self.unit()? {
                Some(low) if (0xDC00..0xE000).contains(&low) => {
                    let scalar =
                        0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
                    Ok(Some(char::from_u32(scalar).unwrap_or('\u{FFFD}')))
                }
                Some(low) => {
                    self.pending_unit = Some(low);
                    Ok(Some('\u{FFFD}'))
                }
                None => Ok(Some('\u{FFFD}')),
            }
        } else if (0xDC00..0xE000).contains(&unit) {
            Ok(Some('\u{FFFD}'))
        } else {
            Ok(Some(char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}')))
        }
    }
}

impl<R: Read> Read for Utf16Reader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let mut n = 0;
        while n < out.len() {
            if self.at < self.decoded.len() {
                let k = (out.len() - n).min(self.decoded.len() - self.at);
                out[n..n + k].copy_from_slice(&self.decoded[self.at..self.at + k]);
                self.at += k;
                n += k;
                continue;
            }
            self.decoded.clear();
            self.at = 0;
            match self.next_char()? {
                Some(c) => {
                    let mut buf = [0u8; 4];
                    self.decoded
                        .extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
                None => return Ok(n),
            }
        }
        Ok(n)
    }
}

enum Input<'a, R: ReaderAt + ?Sized> {
    Utf8(ExactSection<'a, R>),
    Utf16(Utf16Reader<BufReader<ExactSection<'a, R>>>),
}

impl<R: ReaderAt + ?Sized> Read for Input<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Input::Utf8(r) => r.read(buf),
            Input::Utf16(r) => r.read(buf),
        }
    }
}

// MARK: streaming projection

struct CodexStream<R: Read> {
    r: BufReader<R>,
    err: Option<io::Error>,
    bad: bool,
}

impl<R: Read> CodexStream<R> {
    fn new(r: R) -> Self {
        CodexStream {
            r: BufReader::with_capacity(32 << 10, r),
            err: None,
            bad: false,
        }
    }

    fn peek(&mut self) -> Option<u8> {
        match self.r.fill_buf() {
            Ok(buf) => buf.first().copied(),
            Err(e) => {
                self.err = Some(e);
                self.bad = true;
                None
            }
        }
    }

    fn take(&mut self) -> Option<u8> {
        let mut byte = [0u8; 1];
        match self.r.read(&mut byte) {
            Ok(0) => {
                self.bad = true;
                None
            }
            Ok(_) => Some(byte[0]),
            Err(e) => {
                self.err = Some(e);
                self.bad = true;
                None
            }
        }
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.take();
        }
    }

    fn expect(&mut self, c: u8) {
        if self.take() != Some(c) {
            self.bad = true;
        }
    }

    fn read_char(&mut self) -> Option<char> {
        let first = self.take()?;
        if first < 0x80 {
            return Some(char::from(first));
        }
        let len = match first {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return Some('\u{FFFD}'),
        };
        let mut bytes = [0u8; 4];
        bytes[0] = first;
        for byte in bytes.iter_mut().take(len).skip(1) {
            let Some(next) = self.take() else {
                return Some('\u{FFFD}');
            };
            *byte = next;
        }
        match std::str::from_utf8(&bytes[..len]) {
            Ok(text) => text.chars().next(),
            Err(_) => Some('\u{FFFD}'),
        }
    }

    /// Validates every escape and captures a bounded key or timestamp. Mode 0
    /// validates only, 1 captures a key, 2 captures a trimmed timestamp.
    fn string_value(&mut self, mode: u8, keys: &[&str]) -> String {
        self.expect(b'"');
        let mut out: Vec<u8> = Vec::with_capacity(16);
        let mut overflow = false;
        let mut started = false;
        let mut space_after = false;
        let mut put = |r: char, out: &mut Vec<u8>, overflow: &mut bool| {
            if mode == 0 || *overflow {
                return;
            }
            if mode == 2 && r.is_whitespace() {
                if started {
                    space_after = true;
                }
                return;
            }
            if mode == 2 {
                if space_after {
                    *overflow = true;
                    return;
                }
                started = true;
            }
            let mut buf = [0u8; 4];
            let bytes = r.encode_utf8(&mut buf).as_bytes();
            if out.len() + bytes.len() > 128 || (mode == 2 && out.len() + bytes.len() > 42) {
                *overflow = true;
            }
            if !*overflow {
                out.extend_from_slice(bytes);
            }
        };
        while !self.bad {
            let Some(c) = self.peek() else {
                self.bad = true;
                break;
            };
            if c == b'"' {
                self.take();
                break;
            }
            if c < 0x20 {
                self.bad = true;
                break;
            }
            if c != b'\\' {
                let Some(r) = self.read_char() else {
                    self.bad = true;
                    break;
                };
                put(r, &mut out, &mut overflow);
                continue;
            }
            self.take();
            let Some(escape) = self.take() else {
                self.bad = true;
                break;
            };
            match escape {
                b'"' | b'\\' | b'/' => put(char::from(escape), &mut out, &mut overflow),
                b'b' => put('\u{8}', &mut out, &mut overflow),
                b'f' => put('\u{c}', &mut out, &mut overflow),
                b'n' => put('\n', &mut out, &mut overflow),
                b'r' => put('\r', &mut out, &mut overflow),
                b't' => put('\t', &mut out, &mut overflow),
                b'u' => {
                    let high = self.hex4();
                    if (0xD800..0xDC00).contains(&high) {
                        self.expect(b'\\');
                        self.expect(b'u');
                        let low = self.hex4();
                        if !(0xDC00..0xE000).contains(&low) {
                            self.bad = true;
                        } else {
                            let scalar = 0x10000
                                + ((u32::from(high) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            put(
                                char::from_u32(scalar).unwrap_or('\u{FFFD}'),
                                &mut out,
                                &mut overflow,
                            );
                        }
                    } else if (0xDC00..0xE000).contains(&high) {
                        self.bad = true;
                    } else {
                        put(
                            char::from_u32(u32::from(high)).unwrap_or('\u{FFFD}'),
                            &mut out,
                            &mut overflow,
                        );
                    }
                }
                _ => self.bad = true,
            }
        }
        if overflow {
            return "\0".to_string();
        }
        let text = String::from_utf8_lossy(&out).into_owned();
        match mode {
            1 if keys.contains(&text.as_str()) => text,
            1 => String::new(),
            2 => text,
            _ => String::new(),
        }
    }

    fn hex4(&mut self) -> u16 {
        let mut value = 0u16;
        for _ in 0..4 {
            let Some(c) = self.take() else {
                self.bad = true;
                return value;
            };
            value <<= 4;
            match c {
                b'0'..=b'9' => value += u16::from(c - b'0'),
                b'a'..=b'f' => value += u16::from(c - b'a' + 10),
                b'A'..=b'F' => value += u16::from(c - b'A' + 10),
                _ => self.bad = true,
            }
        }
        value
    }

    /// One JSON number, validated strictly. Only a window's number is kept; it
    /// is stored as the shortest decimal that reads back the same value, which
    /// is what `numOf` parses.
    fn number(&mut self, capture: bool) -> JsonValue {
        let neg = self.peek() == Some(b'-');
        if neg {
            self.take();
        }
        let mut digits: Vec<u8> = Vec::with_capacity(19);
        let mut total = 0usize;
        let mut dp_slow = 0i64;
        let mut sticky = false;
        let mut seen = false;
        let mut dot = false;

        fn push_digit(
            c: u8,
            seen: &mut bool,
            total: &mut usize,
            digits: &mut Vec<u8>,
            dp_slow: &mut i64,
            sticky: &mut bool,
        ) {
            if !*seen && c == b'0' {
                *dp_slow -= 1;
                return;
            }
            *seen = true;
            *total += 1;
            if digits.len() < 30 {
                digits.push(c - b'0');
            } else if c != b'0' {
                *sticky = true;
            }
        }

        match self.peek() {
            Some(b'0') => {
                self.take();
                push_digit(
                    b'0',
                    &mut seen,
                    &mut total,
                    &mut digits,
                    &mut dp_slow,
                    &mut sticky,
                );
            }
            Some(c) if c.is_ascii_digit() => {
                while let Some(c) = self.peek().filter(u8::is_ascii_digit) {
                    self.take();
                    push_digit(
                        c,
                        &mut seen,
                        &mut total,
                        &mut digits,
                        &mut dp_slow,
                        &mut sticky,
                    );
                }
            }
            _ => {
                self.bad = true;
                return JsonValue::Null;
            }
        }
        if self.peek() == Some(b'.') {
            dot = true;
            dp_slow = digits.len() as i64;
            self.take();
            if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.bad = true;
            }
            while let Some(c) = self.peek().filter(u8::is_ascii_digit) {
                self.take();
                push_digit(
                    c,
                    &mut seen,
                    &mut total,
                    &mut digits,
                    &mut dp_slow,
                    &mut sticky,
                );
            }
        }
        let mut exponent = 0i64;
        let mut exponent_sign = 1i64;
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.take();
            if matches!(self.peek(), Some(b'+' | b'-')) && self.take() == Some(b'-') {
                exponent_sign = -1;
            }
            if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.bad = true;
            }
            while let Some(c) = self.peek().filter(u8::is_ascii_digit) {
                self.take();
                if exponent < 10_000 {
                    exponent = exponent * 10 + i64::from(c - b'0');
                }
            }
        }
        exponent *= exponent_sign;
        if !capture {
            return JsonValue::Null;
        }
        if !seen {
            return JsonValue::Num(if neg { "-0".into() } else { "0".into() });
        }
        if !dot {
            dp_slow = digits.len() as i64;
        }
        dp_slow += exponent;
        let first = digits.len();
        let mut mantissa: String = digits.iter().map(|d| char::from(b'0' + d)).collect();
        let mut power = dp_slow - first as i64;
        if sticky {
            mantissa.push('1');
            power -= 1;
        }
        let sign = if neg { "-" } else { "" };
        let text = format!("{sign}{mantissa}e{power}");
        match text.parse::<f64>() {
            Ok(value) if value.is_finite() => JsonValue::Num(num::format_float_f(value)),
            _ => JsonValue::Null,
        }
    }

    /// Validates one JSON value and keeps only what a reading can use. Scope 1
    /// root, 2 payload, 3 limits, 4 a window, 5 the timestamp string, 6 a
    /// window's number.
    fn value(&mut self, scope: u8, depth: usize) -> JsonValue {
        self.ws();
        match self.peek() {
            None => {
                self.bad = true;
                JsonValue::Null
            }
            Some(b'{') => {
                if depth >= 64 {
                    self.bad = true;
                    return JsonValue::Null;
                }
                self.take();
                let keys: &[&str] = match scope {
                    1 => &["timestamp", "payload"],
                    2 => &["rate_limits"],
                    3 => &["primary", "secondary"],
                    4 => &[
                        "used_percent",
                        "resets_at",
                        "resets_in_seconds",
                        "window_minutes",
                    ],
                    _ => &[],
                };
                let mut props: Vec<(String, JsonValue)> = Vec::new();
                self.ws();
                if self.peek() == Some(b'}') {
                    self.take();
                    return JsonValue::Object(props);
                }
                while !self.bad {
                    self.ws();
                    if self.peek() != Some(b'"') {
                        self.bad = true;
                        break;
                    }
                    let key = self.string_value(if keys.is_empty() { 0 } else { 1 }, keys);
                    self.ws();
                    self.expect(b':');
                    let known = keys.contains(&key.as_str());
                    let child = if known {
                        if key == "timestamp" {
                            5
                        } else if scope == 4 {
                            6
                        } else {
                            scope + 1
                        }
                    } else {
                        0
                    };
                    let value = self.value(child, depth + 1);
                    if known {
                        props.push((key, value));
                    }
                    self.ws();
                    match self.take() {
                        Some(b'}') => break,
                        Some(b',') => {}
                        _ => {
                            self.bad = true;
                            break;
                        }
                    }
                }
                JsonValue::Object(props)
            }
            Some(b'[') => {
                if depth >= 64 {
                    self.bad = true;
                    return JsonValue::Null;
                }
                self.take();
                self.ws();
                if self.peek() == Some(b']') {
                    self.take();
                    return JsonValue::Array(Vec::new());
                }
                while !self.bad {
                    self.value(0, depth + 1);
                    self.ws();
                    match self.take() {
                        Some(b']') => break,
                        Some(b',') => {}
                        _ => {
                            self.bad = true;
                            break;
                        }
                    }
                }
                JsonValue::Array(Vec::new())
            }
            Some(b'"') => JsonValue::Str(self.string_value(if scope == 5 { 2 } else { 0 }, &[])),
            Some(b't') => {
                for c in b"true" {
                    self.expect(*c);
                }
                JsonValue::Bool(true)
            }
            Some(b'f') => {
                for c in b"false" {
                    self.expect(*c);
                }
                JsonValue::Bool(false)
            }
            Some(b'n') => {
                for c in b"null" {
                    self.expect(*c);
                }
                JsonValue::Null
            }
            Some(c) if c == b'-' || c.is_ascii_digit() => self.number(scope == 6),
            Some(_) => {
                self.bad = true;
                JsonValue::Null
            }
        }
    }
}

/// `quota.oversizedCodex`: prefilter on the decoded bytes, then stream-validate
/// the whole record. Storage stays bounded regardless of ignored value length.
fn oversized_codex<R: ReaderAt + ?Sized>(
    r: &R,
    start: i64,
    end: i64,
    encoding: u8,
    first: bool,
    now: DateTime<Utc>,
    scratch: &mut Vec<u8>,
) -> io::Result<Option<Reading>> {
    if scratch.len() < 32 << 10 {
        scratch.resize(32 << 10, 0);
    }
    let buf = scratch.as_mut_slice();
    let mut needle = LIMITS_KEY.to_vec();
    if encoding != 0 {
        let mut interleaved = vec![0u8; 2 * LIMITS_KEY.len()];
        for (i, &c) in LIMITS_KEY.iter().enumerate() {
            if encoding == 1 {
                interleaved[2 * i] = c;
            } else {
                interleaved[2 * i + 1] = c;
            }
        }
        needle = interleaved;
    }
    let mut found = false;
    let mut overlap = 0usize;
    let mut pos = start;
    while pos < end {
        let room = buf.len() - overlap;
        let n = room.min((end - pos) as usize);
        let got = r.read_at(&mut buf[overlap..overlap + n], pos as u64)?;
        if got != n {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "short read inside the record",
            ));
        }
        pos += n as i64;
        let total = n + overlap;
        let mut i = 0usize;
        while i + needle.len() <= total {
            let Some(j) = find(&buf[i..total], &needle) else {
                break;
            };
            let at = i + j;
            if encoding == 0 || (pos - total as i64 + at as i64 - start) % 2 == 0 {
                found = true;
                break;
            }
            i = at + 1;
        }
        if found {
            break;
        }
        overlap = total.min(needle.len().saturating_sub(1));
        buf.copy_within(total - overlap..total, 0);
    }
    if !found {
        return Ok(None);
    }

    let mut section = ExactSection { r, pos: start, end };
    let input = if encoding != 0 {
        Input::Utf16(Utf16Reader::new(BufReader::new(section), encoding == 1))
    } else {
        if first {
            let mut bom = [0u8; 3];
            let got = r.read_at(&mut bom, start as u64)?;
            if got != 3 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "short read at the record start",
                ));
            }
            if bom == UTF8_BOM {
                section.pos = start + 3;
            }
        }
        Input::Utf8(section)
    };
    let mut stream = CodexStream::new(input);
    let root = stream.value(1, 0);
    stream.ws();
    if stream.peek().is_some() {
        stream.bad = true;
    }
    if let Some(err) = stream.err.take() {
        return Err(err);
    }
    if stream.bad {
        return Ok(None);
    }
    Ok(parse_codex_line(&root.compact(), now))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, 29, 12, 0, 0).unwrap()
    }

    fn accepted(used: f64) -> String {
        format!(
            r#"{{"timestamp":"2026-10-29T11:00:00Z","type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"primary":{{"used_percent":{used},"window_minutes":300,"resets_at":{}}}}}}}}}"#,
            (now() + chrono::Duration::hours(2)).timestamp()
        )
    }

    #[test]
    fn the_last_accepted_line_wins() {
        let raw = format!("{}\nnoise\n{}\n", accepted(10.0), accepted(30.0));
        let got = last_rate_limits(&raw.as_bytes(), raw.len() as i64, now(), 64, CODEX_LINE_CAP)
            .expect("scan")
            .expect("reading");
        assert_eq!(got.used, Some(30.0));
    }

    #[test]
    fn a_truncated_final_line_falls_back_to_the_previous_one() {
        let raw = format!(
            "{}\n{}",
            accepted(10.0),
            r#"{"payload":{"rate_limits":{"primary":{"used_percent":4"#
        );
        let got = last_rate_limits(&raw.as_bytes(), raw.len() as i64, now(), 64, CODEX_LINE_CAP)
            .expect("scan")
            .expect("reading");
        assert_eq!(got.used, Some(10.0));
    }

    #[test]
    fn a_utf8_bom_is_dropped_only_from_the_first_line() {
        let raw = format!("\u{feff}{}", accepted(10.0));
        let got = last_rate_limits(&raw.as_bytes(), raw.len() as i64, now(), 64, CODEX_LINE_CAP)
            .expect("scan")
            .expect("reading");
        assert_eq!(got.used, Some(10.0));
    }

    #[test]
    fn oversized_lines_use_the_streaming_projection() {
        let line = format!(
            r#"{{"payload":{{"rate_limits":{{"primary":{{"used_percent":5}}}}}},"pad":"{}"}}"#,
            "x".repeat(100 << 10)
        );
        let raw = format!("{}\n", line);
        let got = last_rate_limits(
            &raw.as_bytes(),
            raw.len() as i64,
            now(),
            64 << 10,
            CODEX_LINE_CAP,
        )
        .expect("scan")
        .expect("reading");
        assert_eq!(got.used, Some(5.0));
    }

    /// The whole-file split the legacy reader used: `\n`, then `\r`, keeping
    /// the last line that holds the needle and that the parser accepts.
    fn oracle(text: &str, now: DateTime<Utc>) -> Option<Reading> {
        let mut last = None;
        for line in text.split('\n') {
            for piece in line.split('\r') {
                if !piece.contains("\"rate_limits\"") {
                    continue;
                }
                if let Some(reading) = parse_codex_line(piece, now) {
                    last = Some(reading);
                }
            }
        }
        last
    }

    #[test]
    fn every_window_size_matches_the_whole_file_split() {
        let rejected = [
            r#"{"payload":{"rate_limits":null}}"#,
            r#"{"payload":{"rate_limits":{"primary":{"used_percent":"x"}}}}"#,
            r#"{"payload":{"rate_limits":{"primary":{"used_percent":5,"resets_at":1e20}}}}"#,
        ];
        let raw = format!(
            "{}\n{}\r{}\r\n{}\n\r{}\n{}\r\n{}\r{}\r\n{}",
            accepted(5.0),
            "f".repeat(210),
            rejected[0],
            accepted(12.5),
            "z".repeat(333),
            rejected[1],
            accepted(40.0),
            "y".repeat(77),
            rejected[2],
        );
        let want = oracle(&raw, now()).expect("oracle");
        for window in 1..=300 {
            let got = last_rate_limits(
                &raw.as_bytes(),
                raw.len() as i64,
                now(),
                window,
                CODEX_LINE_CAP,
            )
            .unwrap_or_else(|e| panic!("window {window}: {e}"))
            .unwrap_or_else(|| panic!("window {window}: no reading"));
            assert_eq!(got, want, "window {window}");
        }
    }

    #[test]
    fn seeded_files_match_at_every_sampled_window() {
        // A tiny LCG keeps the file shapes varied without a dependency.
        let mut seed = 0x2026_1029u64;
        let mut next = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as usize
        };
        let rejected = [
            r#"{"payload":{"rate_limits":null}}"#,
            r#"{"payload":{"rate_limits":{"primary":{"used_percent":4"#,
            r#""rate_limits""#,
        ];
        for case in 0..40 {
            let mut raw = String::new();
            if next() % 8 == 0 {
                raw.push('\u{feff}');
            }
            let lines = 1 + next() % 12;
            for index in 0..lines {
                match next() % 6 {
                    0 | 1 => raw.push_str(&accepted((next() % 1000) as f64 / 10.0)),
                    2 => raw.push_str(rejected[next() % rejected.len()]),
                    3 => raw.push_str(&format!(
                        r#"{{"payload":{{"rate_limits":{{"primary":{{"used_percent":5}}}}}},"pad":"{}"}}"#,
                        "p".repeat(60 + next() % 80)
                    )),
                    _ => raw.push_str(&"q".repeat(next() % 120)),
                }
                if index + 1 < lines {
                    raw.push_str(["\n", "\r\n", "\r"][next() % 3]);
                }
            }
            let want = oracle(raw.trim_start_matches('\u{feff}'), now());
            for window in [1, 7, 64, 4096] {
                let got = last_rate_limits(
                    &raw.as_bytes(),
                    raw.len() as i64,
                    now(),
                    window,
                    CODEX_LINE_CAP,
                )
                .unwrap_or_else(|e| panic!("case {case}, window {window}: {e}"));
                assert_eq!(got, want, "case {case}, window {window}: {raw:?}");
            }
        }
    }

    #[test]
    fn utf16_boundary_crossing_the_window_keeps_the_legacy_answer() {
        let record = accepted(42.0);
        let text = format!("{record}\n{}", "x\n".repeat(CODEX_TAIL_WINDOW / 8));
        let mut raw = vec![0xFFu8, 0xFE];
        for unit in text.encode_utf16() {
            raw.extend_from_slice(&unit.to_le_bytes());
        }
        raw.push(0x7f); // an incomplete final code unit, ignored by the decoder
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("rollout.jsonl");
        std::fs::write(&path, &raw).expect("utf16 rollout");
        let want = oracle(&core_io::text_of(&raw), now()).expect("oracle");
        let got = rollout_limits(&path, now())
            .expect("scan")
            .expect("reading");
        assert_eq!(got, want);
    }
}
