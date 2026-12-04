//! The local watch: one thread for every local quota signal (ADR 0001).
//!
//! The thread waits on the status-line relays' named events and, every
//! [`LOCAL_WATCH_POLL`], stats the providers' own files. A quota push from a
//! provider's file or relay goes to [`Poller::observe`] with no HTTP request and
//! no process; activity becomes one debounced [`Poller::trigger`]. Each tick then
//! asks the poller to start whatever is due, so a debounced trigger or a
//! post-reset wake starts within one tick.
//!
//! Files are stat-ed by path and no handle is held between ticks: providers
//! replace files by rename and checkpoint their WALs, which would silently end
//! a change-notification handle.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, SetEvent, WaitForMultipleObjects, EVENT_MODIFY_STATE,
};

use crate::antigravity_feed::{antigravity_statusline_push, ANTIGRAVITY_SNAPSHOT_EVENT};
use crate::claude_watch::{claude_statusline_push, ClaudeConfigWatch, CLAUDE_SNAPSHOT_EVENT};
use crate::model::Reading;
use crate::readers::codex::CodexRolloutWatch;
use crate::readers::grokbot::GrokBotWatch;
use crate::readers::qoder::QoderDesktopWatch;
use crate::roster::{
    ANTIGRAVITY, CLAUDE, CODEX, COMMANDCODE, COPILOT, DEVIN, GROKBOT, KIRO, OPENCODE, OPENDESIGN,
    QODER,
};
use crate::schedule::Poller;

/// One stat pass every 500 ms: a handful of syscalls, no HTTP, no process.
pub const LOCAL_WATCH_POLL: Duration = Duration::from_millis(500);

/// What one provider's own files said on one tick.
#[derive(Debug, Default)]
pub struct LocalSignal {
    /// A complete quota reading carrying its provider's observation time.
    pub push: Option<Reading>,
    /// The provider just worked, so one debounced remote read is owed.
    pub trigger: bool,
}

fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A named auto-reset event owned by its creator. A relay signals it by name
/// after writing a snapshot.
pub struct NamedEvent(HANDLE);

impl NamedEvent {
    /// Creates the event, or opens it when it exists. `None` only when the name
    /// cannot be created, which leaves the stat tick as the only source.
    pub fn create(name: &str) -> Option<Self> {
        let name = wide(name);
        unsafe { CreateEventW(None, false, false, PCWSTR(name.as_ptr())) }
            .ok()
            .map(NamedEvent)
    }

    pub fn signal(&self) -> bool {
        unsafe { SetEvent(self.0).is_ok() }
    }
}

impl Drop for NamedEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Signals a named event. Without a running Tidemark no event exists, so this is
/// one failed `OpenEventW` and returns in well under a millisecond.
pub fn signal_named_event(name: &str) -> bool {
    let name = wide(name);
    unsafe {
        let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr())) else {
            return false;
        };
        let signalled = SetEvent(event).is_ok();
        let _ = CloseHandle(event);
        signalled
    }
}

/// A private event name for a test, so parallel runs never share one wait.
pub fn test_event_name(base: &str, scope: &str) -> String {
    format!("{base}-{scope}")
}

/// The running watch. Dropping it stops and joins the thread.
pub struct LocalWatch {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl LocalWatch {
    pub fn stop(&mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for LocalWatch {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts the watch on the shipping event names.
pub fn start_local_watch(poller: Arc<Poller>) -> LocalWatch {
    start_local_watch_named(poller, CLAUDE_SNAPSHOT_EVENT, ANTIGRAVITY_SNAPSHOT_EVENT)
}

/// The same watch on chosen event names, so a test never shares a wait with a
/// running Tidemark.
pub fn start_local_watch_named(
    poller: Arc<Poller>,
    claude_event: &str,
    antigravity_event: &str,
) -> LocalWatch {
    let (stop, stopped) = std::sync::mpsc::channel();
    let names = [claude_event.to_string(), antigravity_event.to_string()];
    let thread = std::thread::Builder::new()
        .name("quota-local-watch".to_string())
        .spawn(move || run(poller, stopped, names))
        .ok();
    LocalWatch {
        stop: Some(stop),
        thread,
    }
}

fn run(poller: Arc<Poller>, stopped: Receiver<()>, names: [String; 2]) {
    // Created on this thread: an event handle and the Claude config reader are
    // not `Send`.
    let events = names.map(|name| NamedEvent::create(&name));
    let (slots, handles): (Vec<usize>, Vec<HANDLE>) = events
        .iter()
        .enumerate()
        .filter_map(|(slot, event)| event.as_ref().map(|event| (slot, event.0)))
        .unzip();
    let mut sources = Sources::new(Arc::clone(&poller));
    let mut next_tick = Instant::now();
    loop {
        match stopped.try_recv() {
            Ok(()) | Err(TryRecvError::Disconnected) => return,
            Err(TryRecvError::Empty) => {}
        }
        let wait = next_tick.saturating_duration_since(Instant::now());
        match wait_any(&slots, &handles, wait) {
            Some(0) => observe(&poller, CLAUDE, claude_statusline_push(Utc::now())),
            Some(1) => observe(
                &poller,
                ANTIGRAVITY,
                antigravity_statusline_push(Utc::now()),
            ),
            _ => {}
        }
        if Instant::now() >= next_tick {
            sources.tick(Utc::now());
            poller.refresh(false);
            next_tick = Instant::now() + LOCAL_WATCH_POLL;
        }
    }
}

/// Waits up to `wait` for one event and returns its slot.
fn wait_any(slots: &[usize], handles: &[HANDLE], wait: Duration) -> Option<usize> {
    if handles.is_empty() {
        std::thread::sleep(wait);
        return None;
    }
    let millis = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX);
    let waited = unsafe { WaitForMultipleObjects(handles, false, millis) };
    if waited == WAIT_FAILED {
        // A broken handle must not spin the thread; the stat tick still runs.
        std::thread::sleep(Duration::from_millis(100));
        return None;
    }
    let index = waited.0.checked_sub(WAIT_OBJECT_0.0)?;
    slots.get(index as usize).copied()
}

fn observe(poller: &Poller, id: &str, reading: Option<Reading>) {
    if let Some(reading) = reading {
        poller.observe(id, reading);
    }
}

fn apply(poller: &Poller, id: &str, signal: LocalSignal) {
    observe(poller, id, signal.push);
    if signal.trigger {
        poller.trigger(id);
    }
}

/// How often `**` directories are re-listed. Between rescans only the kept
/// paths are stat-ed, so the steady 500 ms tick stays a handful of syscalls.
pub const STAT_RESCAN_INTERVAL: Duration = Duration::from_secs(10);
/// How often the process list is scanned for provider apps.
pub const PROCESS_SCAN_INTERVAL: Duration = Duration::from_secs(10);

/// Newest files kept per pattern provider; a newly appeared newest file counts
/// as a change. Small on purpose: only the latest turn matters for a trigger.
const KEEP_NEWEST: usize = 4;
/// Entries examined per provider per rescan; enumeration stops here.
const MAX_ENUM_ENTRIES: usize = 4096;
/// Subdirectories descended into per level per rescan, newest first. A new
/// session creates entries along its whole path, so its directories sort
/// first and still surface. Known gap: a resumed session whose directory has
/// fallen outside the newest 8 is caught by the idle heartbeat, not the
/// trigger — accepted for battery (ADR 0001).
const MAX_FANOUT: usize = 8;
/// Recursion depth for `**` patterns.
const MAX_WALK_DEPTH: u8 = 8;

/// Where the watched providers keep their local files, resolved from the
/// environment on every rescan so tests can redirect them with temp dirs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Roots {
    /// `%LOCALAPPDATA%` (Kiro).
    pub local_app_data: PathBuf,
    /// `%APPDATA%` (Devin).
    pub app_data: PathBuf,
    /// `~` (Copilot, Antigravity, Command Code, Qoder, OpenCode).
    pub home: PathBuf,
}

impl Roots {
    /// Reads the live environment. Called on every rescan, never cached.
    pub fn from_env() -> Self {
        Roots {
            local_app_data: std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_default(),
            app_data: std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .unwrap_or_default(),
            home: PathBuf::from(crate::proc_win::home_dir()),
        }
    }

    pub fn new(local_app_data: PathBuf, app_data: PathBuf, home: PathBuf) -> Self {
        Roots {
            local_app_data,
            app_data,
            home,
        }
    }
}

/// One path's stat stamp: mtime, length and presence. Compared as a triple so
/// an append (same mtime tick, new length) and a fresh file both fire.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FileStamp {
    modified: i64,
    len: u64,
    present: bool,
}

fn mtime_nanos(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|age| age.as_nanos() as i64)
        .unwrap_or(0)
}

/// Stat only: never opens the file, so WAL checkpoints and renames between
/// ticks cannot strand a handle and a ~1 GB SQLite DB costs one syscall.
fn stamp_of(path: &Path) -> FileStamp {
    let Ok(meta) = std::fs::metadata(path) else {
        return FileStamp::default();
    };
    FileStamp {
        modified: mtime_nanos(&meta),
        len: meta.len(),
        present: true,
    }
}

/// The directory shape behind one watched glob.
#[derive(Clone, Copy)]
enum PatternKind {
    /// `base/*/events.jsonl`: one level (Copilot session-state).
    SessionState,
    /// `base/*.db-wal`: flat (Antigravity conversations).
    FlatDbWal,
    /// `base/**/*.jsonl`: recursive (Command Code projects).
    RecursiveJsonl,
    /// `base/**/segments/*.jsonl`: recursive, files directly in a `segments`
    /// dir (Qoder session segments).
    SegmentsJsonl,
}

/// One trigger provider's watched paths. `singles` always wanted (absent
/// included, so a file appearing later fires); pattern matches are re-listed
/// on rescan and only the newest few are kept.
struct Slot {
    id: &'static str,
    singles: Vec<PathBuf>,
    dir: Option<PathBuf>,
    patterns: Vec<(PathBuf, PatternKind)>,
    wanted: Vec<PathBuf>,
    stamps: Vec<(PathBuf, FileStamp)>,
    candidates: Vec<(i64, PathBuf)>,
    /// A slot records its baseline silently the first time it is polled while
    /// visible, so startup never fires. A hidden slot stays unprimed, so
    /// showing it later also starts quiet.
    primed: bool,
}

/// Stat-only activity triggers for the seven polled providers (ADR 0001
/// table). Claude, Codex, Grok Bot and Qoder Desktop already push from their
/// own sources above and are not watched here.
///
/// Steady-state cost is one `metadata` syscall per kept path; re-lists run at
/// most every [`STAT_RESCAN_INTERVAL`] with bounded enumeration. No file is
/// ever opened and no handle is held between ticks.
pub struct StatTriggers {
    roots: Roots,
    follow_env: bool,
    slots: Vec<Slot>,
    last_rescan: Option<DateTime<Utc>>,
    /// Entries examined per provider per rescan; tests shrink it to prove
    /// the cap drops the oldest entries, never arbitrary ones.
    cap: usize,
}

impl Default for StatTriggers {
    fn default() -> Self {
        Self::new()
    }
}

impl StatTriggers {
    /// Watches the live environment, re-read on every rescan.
    pub fn new() -> Self {
        StatTriggers {
            roots: Roots::from_env(),
            follow_env: true,
            slots: default_slots(),
            last_rescan: None,
            cap: MAX_ENUM_ENTRIES,
        }
    }

    /// Watches fixed roots; rescans never touch the environment.
    pub fn with_roots(roots: Roots) -> Self {
        StatTriggers {
            roots,
            follow_env: false,
            slots: default_slots(),
            last_rescan: None,
            cap: MAX_ENUM_ENTRIES,
        }
    }

    /// Shrinks the per-rescan enumeration cap (tests only).
    pub fn with_cap(mut self, cap: usize) -> Self {
        self.cap = cap.max(1);
        self
    }

    /// Which providers changed since the previous tick. Allocates; the thread
    /// uses [`StatTriggers::poll_filtered`] with a reused buffer instead.
    pub fn tick(&mut self, now: DateTime<Utc>) -> Vec<&'static str> {
        let mut out = Vec::new();
        self.poll_filtered(|_| true, now, &mut out);
        out
    }

    /// Appends the ids that changed to `out`. A provider reports at most once
    /// per tick; hidden providers are skipped without touching their files.
    pub fn poll_filtered(
        &mut self,
        is_on: impl Fn(&str) -> bool,
        now: DateTime<Utc>,
        out: &mut Vec<&'static str>,
    ) {
        let due = self.last_rescan.is_none_or(|last| {
            now.timestamp() - last.timestamp() >= STAT_RESCAN_INTERVAL.as_secs() as i64
        });
        // The environment is re-read only on rescan ticks (and the first
        // poll): three `getenv` calls must not sit on the 500 ms fast path.
        if self.follow_env && due {
            let roots = Roots::from_env();
            if roots != self.roots {
                // The ground moved (in practice only tests redirect the
                // environment): re-baseline quietly instead of firing once
                // per provider for paths that only look new.
                self.roots = roots;
                for slot in self.slots.iter_mut() {
                    slot.primed = false;
                }
            }
        }
        if due {
            self.last_rescan = Some(now);
        }
        // Split borrow: the plan comes from the current roots.
        let (slots, roots, cap) = (&mut self.slots, &self.roots, self.cap);
        for slot in slots.iter_mut() {
            if !is_on(slot.id) {
                continue;
            }
            let mut changed = false;
            // An unprimed slot always (re)builds its wanted set, so its first
            // visible poll records the baseline quietly even when the global
            // rescan is not due (e.g. it was hidden until now).
            if due || !slot.primed {
                changed |= rebuild_slot(slot, roots, !slot.primed, cap);
            }
            for (path, stamp) in slot.stamps.iter_mut() {
                let next = stamp_of(path);
                if !slot.primed {
                    *stamp = next;
                } else if next != *stamp {
                    *stamp = next;
                    changed = true;
                }
            }
            slot.primed = true;
            if changed {
                out.push(slot.id);
            }
        }
    }
}

fn default_slots() -> Vec<Slot> {
    [
        KIRO,
        COPILOT,
        DEVIN,
        ANTIGRAVITY,
        COMMANDCODE,
        QODER,
        OPENCODE,
    ]
    .iter()
    .map(|id| Slot {
        id,
        singles: Vec::new(),
        dir: None,
        patterns: Vec::new(),
        wanted: Vec::new(),
        stamps: Vec::new(),
        candidates: Vec::new(),
        primed: false,
    })
    .collect()
}

/// Recomputes one slot's wanted set from the current roots. Paths new to the
/// slot count as a change unless this is its first sight (`first`).
fn rebuild_slot(slot: &mut Slot, roots: &Roots, first: bool, cap: usize) -> bool {
    slot.singles.clear();
    slot.patterns.clear();
    slot.dir = None;
    plan_slot(
        slot.id,
        roots,
        &mut slot.singles,
        &mut slot.dir,
        &mut slot.patterns,
    );
    slot.wanted.clear();
    slot.wanted.extend(slot.singles.iter().cloned());
    if let Some(dir) = slot.dir.clone() {
        slot.wanted.push(dir.clone());
        slot.candidates.clear();
        newest_in_dir(&dir, &mut slot.candidates, cap);
        keep_newest(&mut slot.candidates);
        slot.wanted
            .extend(slot.candidates.iter().map(|(_, path)| path.clone()));
    }
    for i in 0..slot.patterns.len() {
        let (base, kind) = slot.patterns[i].clone();
        slot.candidates.clear();
        collect_pattern(&base, kind, &mut slot.candidates, cap);
        keep_newest(&mut slot.candidates);
        slot.wanted
            .extend(slot.candidates.iter().map(|(_, path)| path.clone()));
    }
    // `wanted` is ~14 paths; a linear scan beats a set here.
    slot.stamps.retain(|(path, _)| slot.wanted.contains(path));
    let mut changed = false;
    for i in 0..slot.wanted.len() {
        let path = slot.wanted[i].clone();
        if !slot.stamps.iter().any(|(known, _)| known == &path) {
            slot.stamps.push((path, stamp_of(&slot.wanted[i])));
            changed |= !first;
        }
    }
    changed
}

/// The fixed files and directory shapes for one provider id.
fn plan_slot(
    id: &str,
    roots: &Roots,
    singles: &mut Vec<PathBuf>,
    dir: &mut Option<PathBuf>,
    patterns: &mut Vec<(PathBuf, PatternKind)>,
) {
    let home = &roots.home;
    match id {
        KIRO => {
            singles.push(roots.local_app_data.join("kiro-cli").join("data.sqlite3"));
            *dir = Some(
                roots
                    .local_app_data
                    .join("kiro-cli")
                    .join("run")
                    .join("turn-markers"),
            );
        }
        COPILOT => {
            singles.push(home.join(".copilot").join("session-store.db-wal"));
            patterns.push((
                home.join(".copilot").join("session-state"),
                PatternKind::SessionState,
            ));
        }
        DEVIN => {
            singles.push(
                roots
                    .app_data
                    .join("devin")
                    .join("cli")
                    .join("sessions.db-wal"),
            );
        }
        ANTIGRAVITY => {
            patterns.push((
                home.join(".gemini")
                    .join("antigravity-cli")
                    .join("conversations"),
                PatternKind::FlatDbWal,
            ));
        }
        COMMANDCODE => {
            patterns.push((
                home.join(".commandcode").join("projects"),
                PatternKind::RecursiveJsonl,
            ));
        }
        QODER => {
            patterns.push((
                home.join(".qoder").join("logs").join("sessions"),
                PatternKind::SegmentsJsonl,
            ));
        }
        OPENCODE => {
            singles.push(
                home.join(".local")
                    .join("share")
                    .join("opencode")
                    .join("opencode.db-wal"),
            );
        }
        _ => {}
    }
}

/// One directory level, newest first. The ranking metadata comes from
/// `DirEntry::metadata`, which on Windows is the `FindNextFileW` data the
/// listing already returned: free, no extra syscall. It is ranking only —
/// change detection still uses a fresh `std::fs::metadata` per kept path.
/// A directory's mtime moves when an entry is created in it, so a new
/// session dir or file sorts before thousands of older siblings and the cap
/// drops the oldest entries, never arbitrary ones.
fn ranked_entries(dir: &Path) -> Vec<(i64, std::fs::FileType, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let (Ok(meta), Ok(kind)) = (entry.metadata(), entry.file_type()) else {
            continue;
        };
        out.push((mtime_nanos(&meta), kind, entry.path()));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    out
}

/// Newest direct files of one directory (Kiro turn-markers). A missing dir is
/// harmless: no candidates, no change. Ranked by the entries' own mtimes,
/// so stopping at [`KEEP_NEWEST`] keeps exactly the newest files.
fn newest_in_dir(dir: &Path, out: &mut Vec<(i64, PathBuf)>, cap: usize) {
    out.clear();
    for (n, (_, kind, path)) in ranked_entries(dir).into_iter().enumerate() {
        if n >= cap || out.len() >= KEEP_NEWEST {
            return;
        }
        if !kind.is_file() {
            continue;
        }
        push_if_file(&path, out, cap);
    }
}

fn collect_pattern(base: &Path, kind: PatternKind, out: &mut Vec<(i64, PathBuf)>, cap: usize) {
    out.clear();
    match kind {
        PatternKind::SessionState => {
            // Newest session dirs first: a fresh `events.jsonl` lives under
            // a freshly created dir. Only the newest [`MAX_FANOUT`] dirs are
            // entered; the kept set's per-tick stats cover ongoing sessions.
            let mut dirs = 0;
            for (n, (_, kind, path)) in ranked_entries(base).into_iter().enumerate() {
                if n >= cap || out.len() >= cap {
                    return;
                }
                if !kind.is_dir() {
                    continue;
                }
                if dirs >= MAX_FANOUT {
                    break;
                }
                dirs += 1;
                push_if_file(&path.join("events.jsonl"), out, cap);
            }
        }
        PatternKind::FlatDbWal => {
            // Ranked by the WALs' own mtimes: the first [`KEEP_NEWEST`]
            // matches are exactly the newest, and the rest can be skipped.
            for (n, (_, kind, path)) in ranked_entries(base).into_iter().enumerate() {
                if n >= cap || out.len() >= KEEP_NEWEST {
                    return;
                }
                if kind.is_file() && path.extension().is_some_and(|ext| ext == "db-wal") {
                    push_if_file(&path, out, cap);
                }
            }
        }
        PatternKind::RecursiveJsonl => {
            let mut seen = 0;
            walk_jsonl(base, 0, false, out, &mut seen, cap);
        }
        PatternKind::SegmentsJsonl => {
            let mut seen = 0;
            walk_jsonl(base, 0, true, out, &mut seen, cap);
        }
    }
}

fn push_if_file(path: &Path, out: &mut Vec<(i64, PathBuf)>, cap: usize) {
    if out.len() >= cap {
        return;
    }
    // Fresh metadata: feeds change detection, not just ranking.
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if !meta.is_file() {
        return;
    }
    out.push((mtime_nanos(&meta), path.to_path_buf()));
}

/// Bounded recursive walk for `**` patterns, newest first at every level so
/// the cap drops the oldest entries, never arbitrary ones. Each level enters
/// at most [`MAX_FANOUT`] subdirectories and considers at most
/// [`KEEP_NEWEST`] files. Symlinks are skipped (`file_type` does not follow
/// them), so cycles cannot loop it; `seen` caps entries examined. Fresh
/// `metadata` per match still feeds change detection.
fn walk_jsonl(
    dir: &Path,
    depth: u8,
    segments_only: bool,
    out: &mut Vec<(i64, PathBuf)>,
    seen: &mut usize,
    cap: usize,
) {
    if *seen >= cap || out.len() >= cap {
        return;
    }
    let mut dirs = 0;
    let mut files = 0;
    for (_, kind, path) in ranked_entries(dir) {
        if *seen >= cap || out.len() >= cap {
            return;
        }
        if kind.is_dir() {
            if dirs >= MAX_FANOUT {
                continue;
            }
            dirs += 1;
            *seen += 1;
            if depth < MAX_WALK_DEPTH {
                walk_jsonl(&path, depth + 1, segments_only, out, seen, cap);
            }
        } else if kind.is_file() {
            // Only the newest few files per level are considered at all.
            files += 1;
            if files > KEEP_NEWEST {
                continue;
            }
            *seen += 1;
            if path.extension().is_some_and(|ext| ext == "jsonl")
                && (!segments_only
                    || path
                        .parent()
                        .and_then(|parent| parent.file_name())
                        .is_some_and(|name| name == "segments"))
            {
                if let Ok(meta) = std::fs::metadata(&path) {
                    out.push((mtime_nanos(&meta), path));
                }
            }
        }
    }
}

/// Newest first (ties broken by path for determinism), keep [`KEEP_NEWEST`].
fn keep_newest(candidates: &mut Vec<(i64, PathBuf)>) {
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    candidates.truncate(KEEP_NEWEST);
}

/// Maps a process exe name to its provider, case-insensitively. Unknown names
/// map to nothing, so unrelated apps never hold a provider on its heartbeat.
pub fn process_ids<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<&'static str> {
    let mut out = Vec::new();
    for name in names {
        let id = if name.eq_ignore_ascii_case("open design.exe") {
            OPENDESIGN
        } else if name.eq_ignore_ascii_case("devin.exe") {
            DEVIN
        } else if name.eq_ignore_ascii_case("grok bot.exe") {
            GROKBOT
        } else if name.eq_ignore_ascii_case("opencode.exe") {
            OPENCODE
        } else {
            continue;
        };
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// Whether an exe by this name is running right now. The comparison is
/// case-insensitive and includes the extension, the way the ToolHelp snapshot
/// reports it.
pub(crate) fn process_running(name: &str) -> bool {
    let mut names = Vec::new();
    running_exe_names(&mut names);
    names
        .iter()
        .any(|running| running.eq_ignore_ascii_case(name))
}

/// The current exe names from a ToolHelp snapshot. One snapshot per call, no
/// handle held after it returns; the caller reuses `out`.
pub(crate) fn running_exe_names(out: &mut Vec<String>) {
    out.clear();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return;
        };
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let len = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            out.push(String::from_utf16_lossy(&entry.szExeFile[..len]));
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
}

/// Every provider's file source, polled once per tick. A hidden provider's
/// files are not touched.
struct Sources {
    poller: Arc<Poller>,
    claude_config: ClaudeConfigWatch,
    codex: CodexRolloutWatch,
    grokbot: GrokBotWatch,
    qoder: QoderDesktopWatch,
    triggers: StatTriggers,
    /// Reused trigger buffer: the steady tick allocates nothing.
    changed: Vec<&'static str>,
    /// Reused process-name buffer for the 10 s scan.
    proc_names: Vec<String>,
    last_proc_scan: Option<DateTime<Utc>>,
}

impl Sources {
    fn new(poller: Arc<Poller>) -> Self {
        Sources {
            claude_config: ClaudeConfigWatch::new(Arc::clone(&poller)),
            poller,
            codex: CodexRolloutWatch::default(),
            grokbot: GrokBotWatch::default(),
            qoder: QoderDesktopWatch::default(),
            triggers: StatTriggers::new(),
            changed: Vec::new(),
            proc_names: Vec::new(),
            last_proc_scan: None,
        }
    }

    fn tick(&mut self, now: DateTime<Utc>) {
        let poller = Arc::clone(&self.poller);
        if poller.is_on(CLAUDE) {
            self.claude_config.tick(now);
        }
        if poller.is_on(CODEX) {
            apply(&poller, CODEX, self.codex.tick(now));
        }
        if poller.is_on(GROKBOT) {
            apply(&poller, GROKBOT, self.grokbot.tick(now));
        }
        if poller.is_on(QODER) {
            apply(&poller, QODER, self.qoder.tick(now));
        }
        // Stat-only activity triggers: one debounced read per changed provider.
        // The buffer moves out and back so the borrow checker sees two
        // separate fields; its capacity (and zero steady-state allocation)
        // survives the round trip.
        let mut changed = std::mem::take(&mut self.changed);
        self.triggers
            .poll_filtered(|id| poller.is_on(id), now, &mut changed);
        for id in changed.drain(..) {
            poller.trigger(id);
        }
        self.changed = changed;
        // Provider apps on their active heartbeat while they run.
        let proc_due = self.last_proc_scan.is_none_or(|last| {
            now.timestamp() - last.timestamp() >= PROCESS_SCAN_INTERVAL.as_secs() as i64
        });
        if proc_due {
            self.last_proc_scan = Some(now);
            running_exe_names(&mut self.proc_names);
            for id in process_ids(self.proc_names.iter().map(String::as_str)) {
                poller.alive(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use chrono::TimeZone;

    fn tick_at(hour: u32, minute: u32, second: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 15, hour, minute, second)
            .unwrap()
    }

    fn roots_in(dir: &std::path::Path) -> Roots {
        Roots::new(dir.join("local"), dir.join("roaming"), dir.to_path_buf())
    }

    fn write_file(path: &std::path::Path, content: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("fixture dir");
        }
        std::fs::write(path, content).expect("fixture file");
    }

    #[test]
    fn signalling_without_a_listener_is_a_fast_no_op() {
        let name = test_event_name(
            CLAUDE_SNAPSHOT_EVENT,
            &format!("absent-{}", std::process::id()),
        );
        let started = Instant::now();
        assert!(!signal_named_event(&name));
        assert!(started.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn process_ids_maps_known_exes_case_insensitively() {
        assert_eq!(
            process_ids([
                "Open Design.exe",
                "DEVIN.EXE",
                "grok bot.exe",
                "opencode.exe"
            ]),
            [OPENDESIGN, DEVIN, GROKBOT, OPENCODE]
        );
        assert_eq!(process_ids(["oPeN dEsIgN.eXe"]), [OPENDESIGN]);
        // Unknown names, missing suffixes and duplicates never map.
        assert!(process_ids(["notepad.exe", "code.exe", "", "devin", "devin.exe.bak"]).is_empty());
        assert_eq!(
            process_ids(["devin.exe", "DEVIN.exe", "devin.exe"]),
            [DEVIN]
        );
    }

    #[test]
    fn stat_triggers_first_sight_is_quiet_then_append_fires_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let kiro_db = dir
            .path()
            .join("local")
            .join("kiro-cli")
            .join("data.sqlite3");
        write_file(&kiro_db, b"v1");
        let mut triggers = StatTriggers::with_roots(roots_in(dir.path()));
        // First observation only records the stamp: no trigger at startup.
        assert!(triggers.tick(tick_at(10, 0, 0)).is_empty());
        // Appending changes length: exactly one trigger for that provider.
        write_file(&kiro_db, b"v1-plus-more-bytes");
        assert_eq!(triggers.tick(tick_at(10, 0, 1)), [KIRO]);
        // Unchanged: nothing.
        assert!(triggers.tick(tick_at(10, 0, 2)).is_empty());
    }

    #[test]
    fn stat_triggers_new_pattern_file_fires_after_rescan() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = dir.path().join(".copilot").join("session-state");
        write_file(&session.join("s1").join("events.jsonl"), b"{}\n");
        let mut triggers = StatTriggers::with_roots(roots_in(dir.path()));
        assert!(triggers.tick(tick_at(10, 0, 0)).is_empty());
        // A new session appears but the rescan is not due yet: still quiet.
        write_file(&session.join("s2").join("events.jsonl"), b"{}\n");
        assert!(triggers.tick(tick_at(10, 0, 1)).is_empty());
        // Past the 10 s rescan: the new newest file fires once.
        assert_eq!(triggers.tick(tick_at(10, 0, 11)), [COPILOT]);
        assert!(triggers.tick(tick_at(10, 0, 12)).is_empty());
    }

    #[test]
    fn stat_triggers_missing_dirs_are_harmless() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut triggers = StatTriggers::with_roots(roots_in(dir.path()));
        assert!(triggers.tick(tick_at(10, 0, 0)).is_empty());
        assert!(triggers.tick(tick_at(10, 0, 11)).is_empty());
        assert!(triggers.tick(tick_at(10, 0, 22)).is_empty());
    }

    #[test]
    fn stat_triggers_skip_hidden_providers_until_shown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wal = dir
            .path()
            .join(".local")
            .join("share")
            .join("opencode")
            .join("opencode.db-wal");
        write_file(&wal, b"wal");
        let mut triggers = StatTriggers::with_roots(roots_in(dir.path()));
        // Hidden: no file work, and the slot stays unprimed.
        let mut out = Vec::new();
        triggers.poll_filtered(|_| false, tick_at(10, 0, 0), &mut out);
        assert!(out.is_empty());
        // First sight while visible records quietly even after the skip.
        assert!(triggers.tick(tick_at(10, 0, 1)).is_empty());
        write_file(&wal, b"wal-grew");
        assert_eq!(triggers.tick(tick_at(10, 0, 2)), [OPENCODE]);
    }

    #[test]
    fn stat_triggers_cap_keeps_the_newest_session() {
        // More session dirs than the cap, with the newest dir's name sorting
        // LAST: name-order enumeration would burn the cap inside the older
        // dirs and never examine the newest session. Newest-first ranking
        // examines it first.
        let dir = tempfile::tempdir().expect("tempdir");
        let sessions = dir.path().join(".qoder").join("logs").join("sessions");
        for n in 0..6 {
            write_file(
                &sessions
                    .join(format!("sess-aaa-{n}"))
                    .join("segments")
                    .join("old.jsonl"),
                b"{}\n",
            );
        }
        // Widen the mtime gap so the newest dir ranks first on any clock.
        std::thread::sleep(std::time::Duration::from_millis(25));
        let newest = sessions.join("sess-zzz").join("segments").join("new.jsonl");
        write_file(&newest, b"{}\n");
        let mut triggers = StatTriggers::with_roots(roots_in(dir.path())).with_cap(8);
        assert!(triggers.tick(tick_at(10, 0, 0)).is_empty());
        // A second turn in the newest session fires after the next rescan,
        // even though the cap cannot cover the older sessions.
        write_file(
            &sessions
                .join("sess-zzz")
                .join("segments")
                .join("new2.jsonl"),
            b"{}\n",
        );
        assert!(triggers.tick(tick_at(10, 0, 1)).is_empty());
        assert_eq!(triggers.tick(tick_at(10, 0, 11)), [QODER]);
    }

    #[test]
    fn walk_descends_only_into_the_newest_eight_subdirs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sessions = dir.path().join("sessions");
        for n in 0..10 {
            write_file(
                &sessions
                    .join(format!("sess-{n:02}"))
                    .join("segments")
                    .join("f.jsonl"),
                b"{}\n",
            );
            // Keep creation order == mtime order on any clock.
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut out = Vec::new();
        let mut seen = 0;
        walk_jsonl(&sessions, 0, true, &mut out, &mut seen, MAX_ENUM_ENTRIES);
        assert!(!out.is_empty());
        for (_, path) in &out {
            let sess = path
                .parent()
                .and_then(|parent| parent.parent())
                .and_then(|parent| parent.file_name())
                .expect("sess dir");
            // The two oldest sessions are never descended into.
            assert_ne!(sess, "sess-00", "{path:?}");
            assert_ne!(sess, "sess-01", "{path:?}");
        }
        // And the newest session still surfaces first.
        assert!(out
            .iter()
            .any(|(_, path)| path.ends_with("sess-09/segments/f.jsonl")));
    }
}
