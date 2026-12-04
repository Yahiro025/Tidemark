//! Starting a tool as a hidden child (`internal/proc`).
//!
//! Every child is created with `CREATE_NO_WINDOW` and put in its own Job Object
//! with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so a timeout, an output cap, or a
//! dropped handle kills the whole tree. `.cmd`/`.bat` shims go through
//! `System32\cmd.exe` with Rust std's argument quoting, which refuses data cmd
//! cannot take (`\r`, `\n`, NUL).

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS, HDESK,
};
use windows::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, OpenProcess, ResumeThread, TerminateProcess,
    WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    STARTUPINFOW,
};

/// `CREATE_NO_WINDOW`, exported so the test and the spawn path share one value.
pub const CREATE_NO_WINDOW_FLAG: u32 = CREATE_NO_WINDOW.0;

/// `proc.Home`: where tools are started.
pub fn home_dir() -> String {
    std::env::var("USERPROFILE").unwrap_or_else(|_| "\\".to_string())
}

/// `proc.OnPath`: the first match on PATH, with Windows' executable suffixes.
pub fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let extensions: Vec<String> = match std::env::var("PATHEXT") {
        Ok(pathext) if !pathext.is_empty() => pathext
            .split(';')
            .filter(|e| !e.is_empty())
            .map(str::to_string)
            .collect(),
        _ => vec![".EXE".into(), ".CMD".into(), ".BAT".into()],
    };
    for dir in std::env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for ext in &extensions {
            let candidate = path_join(&dir, &format!("{name}{ext}"));
            if is_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// `proc.Find`: PATH, else Kiro's install folder on Windows.
pub fn find_exe(name: &str) -> Option<PathBuf> {
    if let Some(found) = on_path(name) {
        return Some(found);
    }
    if name == "kiro-cli" {
        if let Some(found) = kiro_installed() {
            return Some(found);
        }
    }
    None
}

fn kiro_installed() -> Option<PathBuf> {
    for root in [
        std::env::var_os("ProgramFiles"),
        std::env::var_os("LOCALAPPDATA"),
    ]
    .into_iter()
    .flatten()
    {
        let candidate = PathBuf::from(root).join("Kiro-Cli").join("kiro-cli.exe");
        if is_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file())
        .unwrap_or(false)
}

/// Rust's `Path::join` for a plain name: a separator added unless the folder
/// ends with one (or is a bare drive, `C:`), and nothing cleaned.
fn path_join(dir: &Path, name: &str) -> PathBuf {
    let mut text = dir.as_os_str().to_owned();
    let bytes: Vec<u16> = text.encode_wide().collect();
    let needs_separator = match bytes.last() {
        None => false,
        Some(&last) if last == u16::from(b'\\') || last == u16::from(b'/') => false,
        Some(_) => !(bytes.len() == 2 && bytes[1] == u16::from(b':')),
    };
    if needs_separator {
        text.push("\\");
    }
    text.push(name);
    PathBuf::from(text)
}

/// Rust std's `append_bat_arg`: quote when cmd could read the text as syntax,
/// double an inner quote, and stop `%VAR%` from expanding.
pub fn quote_bat_arg(arg: &str) -> Result<String, String> {
    if arg.contains(['\r', '\n']) {
        return Err("batch file arguments are invalid".to_string());
    }
    if arg.contains('\0') {
        return Err("nul byte found in provided data".to_string());
    }
    let mut quote = arg.is_empty() || arg.ends_with('\\');
    for c in arg.chars() {
        let plain = c.is_ascii_alphanumeric() || "#$*+-./:?@\\_".contains(c);
        if (!plain && (c as u32) < 0x80) || c.is_control() {
            quote = true;
        }
    }
    let mut out = String::new();
    if quote {
        out.push('"');
    }
    let mut backslashes = 0usize;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        if c == '"' {
            out.push_str(&"\\".repeat(backslashes));
            out.push('"');
        } else if c == '%' || c == '\r' {
            out.push_str("%%cd:~,");
        }
        backslashes = 0;
        out.push(c);
    }
    if quote {
        out.push_str(&"\\".repeat(backslashes));
        out.push('"');
    }
    Ok(out)
}

/// The command line Rust std builds for a `.cmd`/`.bat`: `System32\cmd.exe`
/// with `/e:ON /v:OFF /d /c`, the script quoted, and every argument escaped.
pub fn bat_command_line(script: &str, args: &[String]) -> Result<String, String> {
    if script.contains(['"', '\0', '\r', '\n']) || script.ends_with('\\') {
        return Err(
            "batch file path contains an invalid character or trailing backslash".to_string(),
        );
    }
    let mut line = String::from("cmd.exe /e:ON /v:OFF /d /c \"");
    line.push('"');
    line.push_str(script);
    line.push('"');
    for arg in args {
        line.push(' ');
        line.push_str(&quote_bat_arg(arg)?);
    }
    line.push('"');
    Ok(line)
}

/// `System32` from the Windows folder, for the batch shim.
pub fn system32() -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("windir"))
        .unwrap_or_else(|| OsString::from(r"C:\Windows"));
    PathBuf::from(root).join("System32")
}

/// A Windows error as the Win32 code `io::Error` callers expect.
fn io_error(e: windows::core::Error) -> io::Error {
    let hr = e.code().0 as u32;
    let code = if hr & 0xFFFF_0000 == 0x8007_0000 {
        (hr & 0xFFFF) as i32
    } else {
        hr as i32
    };
    io::Error::from_raw_os_error(code)
}

/// A Job Object that kills everything in it when its last handle closes.
pub struct JobHandle(HANDLE);

// The raw handle is only used by the owning runner.
unsafe impl Send for JobHandle {}
unsafe impl Sync for JobHandle {}

impl JobHandle {
    fn create() -> io::Result<Self> {
        let job = unsafe { CreateJobObjectW(None, None) }.map_err(io_error)?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if let Err(e) = set {
            unsafe {
                let _ = CloseHandle(job);
            }
            return Err(io_error(e));
        }
        Ok(JobHandle(job))
    }

    fn assign(&self, pid: u32) {
        let process = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) };
        match process {
            Ok(handle) => {
                let assigned = unsafe { AssignProcessToJobObject(self.0, handle) };
                unsafe {
                    let _ = CloseHandle(handle);
                }
                if let Err(e) = assigned {
                    // A parent job without nesting support is not fatal: the
                    // timeout still kills the direct child.
                    crate::logf!("child job: couldn't add pid {pid} ({e:?})");
                }
            }
            Err(e) => crate::logf!("child job: couldn't open pid {pid} ({e:?})"),
        }
    }

    fn terminate(&self) {
        unsafe {
            let _ = TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for JobHandle {
    fn drop(&mut self) {
        self.terminate();
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// A started child plus the job that owns its tree. Dropping it kills the tree.
pub struct ProcChild {
    job: JobHandle,
    child: Child,
}

impl ProcChild {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn wait(&mut self) -> io::Result<i32> {
        Ok(self.child.wait()?.code().unwrap_or(-1))
    }

    pub fn kill_tree(&mut self) {
        self.job.terminate();
        let _ = self.child.kill();
    }
}

/// Sequence for desktop names this process has made.
static DESKTOP_SEQ: AtomicU32 = AtomicU32::new(0);

/// A GUI app started on a private desktop, owned by a kill-on-close job.
/// Dropping it terminates the whole tree and closes the desktop.
pub struct HiddenApp {
    job: JobHandle,
    desktop: HDESK,
    pid: u32,
}

impl HiddenApp {
    /// The direct child's pid.
    pub fn pid(&self) -> u32 {
        self.pid
    }
}

impl Drop for HiddenApp {
    fn drop(&mut self) {
        self.job.terminate();
        unsafe {
            let _ = CloseDesktop(self.desktop);
        }
    }
}

/// Start `exe` on a private desktop, in its own kill-on-close job, so none of
/// the windows it creates ever reach the user's screen.
///
/// The login-start flag is not enough: measured on the real signed-in profile,
/// `Grok Bot.exe --opened-at-login` still showed its main window within 3 s.
/// A process created with `lpDesktop` set to a desktop made here runs normally
/// — it refreshed its sign-in 2.4 s after start — while every window it makes
/// lives on a desktop the user never sees. `CREATE_NO_WINDOW` keeps any
/// console hidden too.
pub fn start_hidden(exe: &Path, args: &[&str]) -> io::Result<HiddenApp> {
    let job = JobHandle::create()?;
    let name = format!(
        "TidemarkRenew-{}-{}",
        std::process::id(),
        DESKTOP_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let mut name_wide = wide(OsStr::new(&name));
    let desktop = unsafe {
        CreateDesktopW(
            PCWSTR(name_wide.as_ptr()),
            PCWSTR::null(),
            None,
            DESKTOP_CONTROL_FLAGS(0),
            GENERIC_ALL.0,
            None,
        )
    }
    .map_err(io_error)?;

    let mut command = Vec::new();
    append_quoted(&mut command, exe.as_os_str(), true);
    for arg in args {
        command.push(u16::from(b' '));
        append_quoted(&mut command, OsStr::new(arg), false);
    }
    command.push(0);
    let exe_wide = wide(exe.as_os_str());
    let directory = exe.parent().map(|dir| wide(dir.as_os_str()));

    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(name_wide.as_mut_ptr()),
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    let created = unsafe {
        CreateProcessW(
            PCWSTR(exe_wide.as_ptr()),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_SUSPENDED | CREATE_NO_WINDOW,
            None,
            directory
                .as_ref()
                .map_or(PCWSTR::null(), |dir| PCWSTR(dir.as_ptr())),
            &startup,
            &mut info,
        )
    };
    if let Err(error) = created {
        unsafe {
            let _ = CloseDesktop(desktop);
        }
        return Err(io_error(error));
    }
    // Assign while still suspended, so a fast child cannot start work outside
    // the job. Unlike a CLI child, an app left outside the job would keep its
    // single-instance lock on a desktop nobody sees, so the user could never
    // open it again: refuse to start it at all.
    let assigned = unsafe { AssignProcessToJobObject(job.0, info.hProcess) };
    let resumed =
        assigned
            .map_err(io_error)
            .and_then(|()| match unsafe { ResumeThread(info.hThread) } {
                u32::MAX => Err(io::Error::last_os_error()),
                _ => Ok(()),
            });
    unsafe {
        if resumed.is_err() {
            let _ = TerminateProcess(info.hProcess, 1);
        }
        let _ = CloseHandle(info.hThread);
        let _ = CloseHandle(info.hProcess);
    }
    if let Err(error) = resumed {
        unsafe {
            let _ = CloseDesktop(desktop);
        }
        return Err(error);
    }
    Ok(HiddenApp {
        job,
        desktop,
        pid: info.dwProcessId,
    })
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// The MSVC CRT's argument quoting, so a quoted command line reaches the app
/// as the arguments it was given. `force` keeps the executable token quoted.
fn append_quoted(line: &mut Vec<u16>, arg: &OsStr, force: bool) {
    let units: Vec<u16> = arg.encode_wide().collect();
    let quote = force
        || units.is_empty()
        || units.iter().any(|&unit| {
            unit == u16::from(b' ') || unit == u16::from(b'\t') || unit == u16::from(b'"')
        });
    if !quote {
        line.extend_from_slice(&units);
        return;
    }
    line.push(u16::from(b'"'));
    let mut backslashes = 0;
    for unit in units {
        if unit == u16::from(b'\\') {
            backslashes += 1;
            continue;
        }
        let doubled = if unit == u16::from(b'"') {
            backslashes * 2 + 1
        } else {
            backslashes
        };
        line.extend(std::iter::repeat_n(u16::from(b'\\'), doubled));
        backslashes = 0;
        line.push(unit);
    }
    line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes * 2));
    line.push(u16::from(b'"'));
}

/// ADR guardrail 5: at most two CLI children run at once, so startup and
/// popover-open bursts never stack five CLI runtimes in RAM. Waiting for a
/// permit does not consume the run's own timeout: the deadline starts after
/// the acquire. `run` is the only holder; nothing it calls acquires again.
static PERMITS: LazyLock<Mutex<usize>> = LazyLock::new(|| Mutex::new(2));
static PERMIT_WAIT: LazyLock<Condvar> = LazyLock::new(Condvar::new);

/// Held while one bounded child runs; dropping it hands the permit on. The
/// guard (not manual release) covers every error path out of `run`.
struct PermitGuard;

impl Drop for PermitGuard {
    fn drop(&mut self) {
        let mut held = PERMITS.lock().unwrap_or_else(|held| held.into_inner());
        *held += 1;
        PERMIT_WAIT.notify_one();
    }
}

fn acquire_permit() -> PermitGuard {
    let mut held = PERMITS.lock().unwrap_or_else(|held| held.into_inner());
    while *held == 0 {
        held = PERMIT_WAIT
            .wait(held)
            .unwrap_or_else(|held| held.into_inner());
    }
    *held -= 1;
    PermitGuard
}

/// A bounded child run.
pub struct ProcRunner {
    program: OsString,
    args: Vec<OsString>,
    timeout: Duration,
    output_cap: Option<usize>,
    envs: Vec<(OsString, OsString)>,
    current_dir: Option<PathBuf>,
    stdin_until: Option<(Vec<u8>, Vec<u8>)>,
}

/// What one bounded run produced.
#[derive(Clone, Debug, Default)]
pub struct ProcOutput {
    pub pid: u32,
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    pub overflow: bool,
}

impl ProcRunner {
    pub fn new(program: impl AsRef<OsStr>, args: &[&str]) -> Self {
        ProcRunner {
            program: program.as_ref().to_owned(),
            args: args.iter().map(OsString::from).collect(),
            timeout: Duration::from_secs(15),
            output_cap: None,
            envs: Vec::new(),
            current_dir: None,
            stdin_until: None,
        }
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Pipe `bytes` to the child's stdin, then hold stdin open until the
    /// stdout reader has seen `close_after` (or the child ends or times out),
    /// then drop it so the child sees EOF. `codex app-server` exits on stdin
    /// EOF and drops a JSON-RPC request still in flight: writing the requests
    /// and closing at once exited in 0.37 s without refreshing, so the caller
    /// waits for the response marker first. Without this call stdin stays
    /// `Stdio::null()`.
    pub fn stdin_until(mut self, bytes: &[u8], close_after: &[u8]) -> Self {
        self.stdin_until = Some((bytes.to_vec(), close_after.to_vec()));
        self
    }

    pub fn output_cap(mut self, bytes: usize) -> Self {
        self.output_cap = Some(bytes);
        self
    }

    pub fn env(mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> Self {
        self.envs
            .push((key.as_ref().to_owned(), value.as_ref().to_owned()));
        self
    }

    pub fn current_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.current_dir = Some(dir.as_ref().to_path_buf());
        self
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        command.stdin(if self.stdin_until.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        command.creation_flags(CREATE_NO_WINDOW_FLAG);
        for (key, value) in &self.envs {
            command.env(key, value);
        }
        if let Some(dir) = &self.current_dir {
            command.current_dir(dir);
        }
        command
    }

    /// Start the child in its own job, without waiting.
    pub fn spawn(&self) -> io::Result<ProcChild> {
        let child = self.command().spawn()?;
        let job = JobHandle::create()?;
        job.assign(child.id());
        Ok(ProcChild { job, child })
    }

    /// Run to exit, a deadline, or the output cap. A timeout or an overrun kills
    /// the whole tree.
    pub fn run(self) -> io::Result<ProcOutput> {
        // Acquire before spawning; the child's deadline starts after this.
        let _permit = acquire_permit();
        let mut spawned = self.spawn()?;
        let pid = spawned.pid();
        let overflow = Arc::new(AtomicBool::new(false));
        let stdout = spawned.child.stdout.take();
        let stderr = spawned.child.stderr.take();
        let mut close_signal = None;
        let mut stdin_job = None;
        if let Some((bytes, close_after)) = self.stdin_until {
            let (sender, receiver) = mpsc::channel();
            close_signal = Some((close_after, sender));
            stdin_job = Some((bytes, receiver));
        }
        let out_reader = stdout
            .map(|reader| read_bounded(reader, self.output_cap, overflow.clone(), close_signal));
        let err_reader =
            stderr.map(|reader| read_bounded(reader, self.output_cap, overflow.clone(), None));
        let writer =
            stdin_job
                .zip(spawned.child.stdin.take())
                .map(|((bytes, receiver), mut stdin)| {
                    std::thread::spawn(move || {
                        let _ = stdin.write_all(&bytes);
                        let _ = stdin.flush();
                        // The stdout reader signals on the marker; a sender dropped
                        // at EOF or after the tree kill also releases this wait.
                        let _ = receiver.recv();
                    })
                });

        let deadline = Instant::now() + self.timeout;
        let mut timed_out = false;
        let code;
        loop {
            if overflow.load(Ordering::SeqCst) {
                spawned.kill_tree();
            }
            match spawned.child.try_wait()? {
                Some(status) => {
                    code = status.code().unwrap_or(-1);
                    break;
                }
                None if Instant::now() >= deadline => {
                    timed_out = true;
                    spawned.kill_tree();
                }
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        // Killing the job closes inherited pipe ends, so the readers return.
        drop(spawned);
        let (stdout, out_overflow) = out_reader.map(join_reader).unwrap_or_default();
        let (stderr, err_overflow) = err_reader.map(join_reader).unwrap_or_default();
        // The stdout reader has ended, so its sender is gone and the writer
        // can drop stdin. Joining keeps it from outliving the run.
        if let Some(writer) = writer {
            let _ = writer.join();
        }
        Ok(ProcOutput {
            pid,
            code,
            stdout,
            stderr,
            timed_out,
            overflow: out_overflow || err_overflow,
        })
    }
}

fn read_bounded(
    mut reader: impl Read + Send + 'static,
    cap: Option<usize>,
    overflow: Arc<AtomicBool>,
    mut close_signal: Option<(Vec<u8>, mpsc::Sender<()>)>,
) -> std::thread::JoinHandle<(Vec<u8>, bool)> {
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut buffer = [0u8; 8192];
        let mut over = false;
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    if let Some(cap) = cap {
                        if out.len() + n > cap {
                            let room = cap.saturating_sub(out.len());
                            out.extend_from_slice(&buffer[..room]);
                            over = true;
                            overflow.store(true, Ordering::SeqCst);
                            // Keep draining so the child never blocks on a full
                            // pipe while the runner terminates it.
                            continue;
                        }
                    }
                    out.extend_from_slice(&buffer[..n]);
                    let matched = close_signal.as_ref().is_some_and(|(pattern, _)| {
                        !pattern.is_empty()
                            && out.windows(pattern.len()).any(|window| window == pattern)
                    });
                    if matched {
                        if let Some((_, sender)) = close_signal.take() {
                            let _ = sender.send(());
                        }
                    }
                }
                Err(_) => break,
            }
        }
        (out, over)
    })
}

fn join_reader(handle: std::thread::JoinHandle<(Vec<u8>, bool)>) -> (Vec<u8>, bool) {
    handle.join().unwrap_or_default()
}

/// Whether a pid is still running, for the tree-kill tests.
pub fn process_alive(pid: u32) -> bool {
    let process = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
    };
    let Ok(handle) = process else {
        return false;
    };
    let mut code = 0u32;
    let running = unsafe { GetExitCodeProcess(handle, &mut code) }.is_ok() && code == 259;
    if !running {
        unsafe {
            let _ = CloseHandle(handle);
        }
        return false;
    }
    let waited = unsafe { WaitForSingleObject(handle, 0) };
    unsafe {
        let _ = CloseHandle(handle);
    }
    waited == WAIT_TIMEOUT
}

/// Whether a pid's process handle is already signalled.
pub fn process_exited(pid: u32) -> bool {
    let process = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
    };
    match process {
        Ok(handle) => {
            let waited = unsafe { WaitForSingleObject(handle, 0) };
            unsafe {
                let _ = CloseHandle(handle);
            }
            waited == WAIT_OBJECT_0
        }
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_app_runs_and_dies_with_its_handle() {
        let exe = system32().join("cmd.exe");
        let app = start_hidden(&exe, &["/c", "ping -n 30 127.0.0.1 >nul"]).expect("start");
        let pid = app.pid();
        assert!(process_alive(pid), "the hidden child did not start");
        drop(app);
        let deadline = Instant::now() + Duration::from_secs(2);
        while process_alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!process_alive(pid), "child {pid} survived its hidden app");
    }

    #[test]
    fn hidden_app_writes_a_file_while_it_runs() {
        let dir = tempfile::tempdir().expect("temp dir");
        let marker = dir.path().join("ran");
        let command = format!("copy /y nul {}", marker.display());
        let exe = system32().join("cmd.exe");
        // Holds the job and desktop open until the end of the test.
        let _app = start_hidden(&exe, &["/c", &command]).expect("start");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(marker.exists(), "the hidden child never wrote its file");
    }

    #[test]
    fn bat_argument_quoting_matches_std() {
        assert_eq!(quote_bat_arg("plain").unwrap(), "plain");
        assert_eq!(quote_bat_arg("with space").unwrap(), "\"with space\"");
        assert_eq!(quote_bat_arg("").unwrap(), "\"\"");
        assert_eq!(quote_bat_arg("a\"b").unwrap(), "\"a\"\"b\"");
        assert_eq!(quote_bat_arg("a%b").unwrap(), "\"a%%cd:~,%b\"");
        assert_eq!(quote_bat_arg("trailing\\").unwrap(), "\"trailing\\\"");
        assert!(quote_bat_arg("a\rb").is_err());
        assert!(quote_bat_arg("a\nb").is_err());
        assert!(quote_bat_arg("a\0b").is_err());
        assert!(bat_command_line("a\"b.cmd", &[]).is_err());
        assert!(bat_command_line("a.cmd", &["x\ny".into()]).is_err());
        assert_eq!(
            bat_command_line("C:\\a b\\x.cmd", &["one".into()]).unwrap(),
            "cmd.exe /e:ON /v:OFF /d /c \"\"C:\\a b\\x.cmd\" one\""
        );
    }

    #[test]
    fn create_no_window_is_set() {
        assert_eq!(CREATE_NO_WINDOW_FLAG, 0x0800_0000);
        let out = ProcRunner::new("cmd.exe", &["/c", "echo", "ok"])
            .timeout(Duration::from_secs(10))
            .run()
            .expect("spawn");
        assert_eq!(out.code, 0);
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok");
        assert!(!out.timed_out);
    }

    #[test]
    fn proc_runner_timeout_kills_the_whole_tree() {
        let started = Instant::now();
        let out = ProcRunner::new("cmd.exe", &["/c", "ping -n 30 127.0.0.1 >nul"])
            .timeout(Duration::from_millis(250))
            .run()
            .expect("spawn");
        assert!(out.timed_out, "expected a timeout");
        assert!(started.elapsed() < Duration::from_secs(5));
        let deadline = Instant::now() + Duration::from_secs(2);
        while process_alive(out.pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!process_alive(out.pid), "child {} survived", out.pid);
    }

    #[test]
    fn proc_runner_output_cap_kills_the_child() {
        let out = ProcRunner::new(
            "cmd.exe",
            &["/c", "for /L %i in (1,1,100000) do @echo 0123456789"],
        )
        .timeout(Duration::from_secs(30))
        .output_cap(1024)
        .run()
        .expect("spawn");
        assert!(out.overflow, "expected the cap to trip");
        assert!(out.stdout.len() <= 1024, "{} bytes", out.stdout.len());
        assert!(!out.timed_out);
    }

    #[test]
    fn job_object_kills_tree_on_handle_close() {
        let child = ProcRunner::new("cmd.exe", &["/c", "ping -n 30 127.0.0.1 >nul"])
            .spawn()
            .expect("spawn");
        let pid = child.pid();
        assert!(process_alive(pid));
        drop(child);
        let deadline = Instant::now() + Duration::from_secs(2);
        while process_alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!process_alive(pid), "child {pid} survived its job handle");
    }

    #[test]
    fn stdin_until_releases_stdin_after_the_marker() {
        // findstr buffers its stdout until EOF, so the child here flushes
        // each line for the reader to see the marker while stdin is open.
        let started = Instant::now();
        let out = ProcRunner::new(
            "powershell.exe",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "while (($line = [Console]::In.ReadLine()) -ne $null) { [Console]::Out.WriteLine($line); [Console]::Out.Flush() }",
            ],
        )
        .timeout(Duration::from_secs(10))
        .stdin_until(b"ping\r\n", b"ping")
        .run()
        .expect("spawn");
        assert!(!out.timed_out, "stdin was not closed after the marker");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("ping"),
            "missing echo: {:?}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    #[test]
    fn stdin_until_holds_stdin_until_the_deadline() {
        let started = Instant::now();
        let out = ProcRunner::new(
            "powershell.exe",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "while (($line = [Console]::In.ReadLine()) -ne $null) { [Console]::Out.WriteLine($line); [Console]::Out.Flush() }",
            ],
        )
        .timeout(Duration::from_millis(1500))
        .stdin_until(b"ping\r\n", b"never")
        .run()
        .expect("spawn");
        assert!(out.timed_out, "stdin closed without the marker");
        assert!(
            started.elapsed() >= Duration::from_millis(1400),
            "stdin closed before the deadline"
        );
    }
}
