//! Starting a tool as a hidden child (`internal/proc`).
//!
//! Every child is created with `CREATE_NO_WINDOW` and put in its own Job Object
//! with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so a timeout, an output cap, or a
//! dropped handle kills the whole tree. `.cmd`/`.bat` shims go through
//! `System32\cmd.exe` with Rust std's argument quoting, which refuses data cmd
//! cannot take (`\r`, `\n`, NUL).

use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, WaitForSingleObject, CREATE_NO_WINDOW,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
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

/// A bounded child run.
pub struct ProcRunner {
    program: OsString,
    args: Vec<OsString>,
    timeout: Duration,
    output_cap: Option<usize>,
    envs: Vec<(OsString, OsString)>,
    current_dir: Option<PathBuf>,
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
        }
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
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
        command.stdin(Stdio::null());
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
        let mut spawned = self.spawn()?;
        let pid = spawned.pid();
        let overflow = Arc::new(AtomicBool::new(false));
        let stdout = spawned.child.stdout.take();
        let stderr = spawned.child.stderr.take();
        let out_reader = stdout.map(|s| read_bounded(s, self.output_cap, overflow.clone()));
        let err_reader = stderr.map(|s| read_bounded(s, self.output_cap, overflow.clone()));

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
}
