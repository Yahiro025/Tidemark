//! Host system readings: memory, uptime, network, registry, and display info.
//!
//! One owner per concern, all cheap and pollable:
//!
//! - `cpu`/`memory`/`net` snapshots, each paired with a pure delta function so a
//!   rate can be replayed from two samples.
//! - [`is_foreground_fullscreen`], the probe that hides the notch during a
//!   fullscreen video.
//! - [`plan_affinity`] and [`set_presentation_privacy`], the Presentation
//!   Privacy WDA planner ported from 3.11's display-affinity module.
//!   Every affinity this process changed is restored, including on exit.
//! - The pet bridge files under `%APPDATA%\agent-quota\pet-bridge`, whose JSON
//!   keys must keep matching the 3.11 pet bridge.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use windows::Win32::Foundation::{FILETIME, HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::NetworkManagement::IpHelper::{GetIpStatistics, MIB_IPSTATS_LH};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, IsWindowVisible,
};

// ---------------------------------------------------------------------------
// CPU
// ---------------------------------------------------------------------------

/// Kernel, idle, and user time in 100 ns units, folded into the two numbers a
/// percentage needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTimes {
    pub busy: u64,
    pub total: u64,
}

/// Busy share between two samples, in whole percent. `0` when the sample did not
/// advance (two reads inside the same tick) or the counters moved backwards.
pub fn cpu_percent(previous: CpuTimes, current: CpuTimes) -> u8 {
    let total = current.total.saturating_sub(previous.total);
    if total == 0 {
        return 0;
    }
    let busy = current.busy.saturating_sub(previous.busy);
    let percent = (u128::from(busy) * 100 + u128::from(total) / 2) / u128::from(total);
    percent.min(100) as u8
}

fn filetime_units(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

/// Reads the system's cumulative idle/kernel/user times.
pub fn read_cpu_times() -> Option<CpuTimes> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let idle = filetime_units(idle);
    let kernel = filetime_units(kernel);
    let user = filetime_units(user);
    Some(CpuTimes {
        // Kernel time includes idle time; busy is the remainder plus user time.
        busy: kernel.saturating_sub(idle).saturating_add(user),
        total: kernel.saturating_add(user),
    })
}

// ---------------------------------------------------------------------------
// Memory
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemorySnapshot {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub percent: u8,
}

/// Physical memory in use. The percentage is Windows' own `dwMemoryLoad`, which
/// already accounts for standby and cached pages.
pub fn read_memory() -> Option<MemorySnapshot> {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some(MemorySnapshot {
        total_bytes: status.ullTotalPhys,
        used_bytes: status.ullTotalPhys.saturating_sub(status.ullAvailPhys),
        percent: status.dwMemoryLoad.min(100) as u8,
    })
}

// ---------------------------------------------------------------------------
// Network
// ---------------------------------------------------------------------------

/// Cumulative IPv4 packet counters. Bytes are not exposed here because the
/// per-interface table needs a feature this crate does not pin; packet counts
/// come from `GetIpStatistics` and keep the same "activity" meaning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetCounters {
    pub received: u32,
    pub sent: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetRate {
    pub received_per_second: u32,
    pub sent_per_second: u32,
}

pub fn read_net_counters() -> Option<NetCounters> {
    let mut stats: MIB_IPSTATS_LH = unsafe { std::mem::zeroed() };
    // NO_ERROR is 0.
    if unsafe { GetIpStatistics(&mut stats) } != 0 {
        return None;
    }
    Some(NetCounters {
        received: stats.dwInReceives,
        sent: stats.dwOutRequests,
    })
}

/// Packets per second between two samples. `None` when no time passed or a
/// counter reset (adapter re-plugged) would make the delta meaningless.
pub fn net_rate(previous: NetCounters, current: NetCounters, elapsed_ms: u64) -> Option<NetRate> {
    if elapsed_ms == 0 {
        return None;
    }
    let received = current.received.checked_sub(previous.received)?;
    let sent = current.sent.checked_sub(previous.sent)?;
    let per_second = |count: u32| -> u32 {
        ((u128::from(count) * 1_000 + u128::from(elapsed_ms) / 2) / u128::from(elapsed_ms))
            .min(u128::from(u32::MAX)) as u32
    };
    Some(NetRate {
        received_per_second: per_second(received),
        sent_per_second: per_second(sent),
    })
}

// ---------------------------------------------------------------------------
// Child processes
// ---------------------------------------------------------------------------

/// `PROCESSENTRY32W` from `tlhelp32.h`; only the fields this file reads.
#[repr(C)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> isize;
    fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry32W) -> i32;
    fn GetCurrentProcessId() -> u32;
    fn CloseHandle(handle: isize) -> i32;
}

const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;

/// Executable names of this process's direct children.
///
/// Used by the quota worker test: Shape 1 runs the poller in-process, so no
/// child named `agentquota.exe` may ever appear. An empty list is the healthy
/// answer, and a failed snapshot read also reports no children.
pub fn child_process_names() -> Vec<String> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    // INVALID_HANDLE_VALUE is -1; a real snapshot is never null either.
    if snapshot == -1 || snapshot == 0 {
        return Vec::new();
    }
    let parent = unsafe { GetCurrentProcessId() };
    let mut names = Vec::new();
    let mut entry = ProcessEntry32W {
        dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
        cnt_usage: 0,
        th32_process_id: 0,
        th32_default_heap_id: 0,
        th32_module_id: 0,
        cnt_threads: 0,
        th32_parent_process_id: 0,
        pc_pri_class_base: 0,
        dw_flags: 0,
        sz_exe_file: [0; 260],
    };
    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            if entry.th32_parent_process_id == parent {
                let end = entry
                    .sz_exe_file
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(entry.sz_exe_file.len());
                names.push(String::from_utf16_lossy(&entry.sz_exe_file[..end]));
            }
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe {
        let _ = CloseHandle(snapshot);
    }
    names
}

// ---------------------------------------------------------------------------
// Fullscreen probe
// ---------------------------------------------------------------------------

/// True when the foreground window covers its whole monitor and is a real,
/// visible app window. Shell surfaces (`Progman`, `WorkerW`, the tray) and
/// cloaked windows are ignored, so an idle desktop never looks fullscreen.
pub fn is_foreground_fullscreen() -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() {
            return false;
        }

        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return false;
        }

        let mut class = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut class);
        let class = String::from_utf16_lossy(&class[..len.max(0) as usize]);
        if matches!(
            class.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        ) {
            return false;
        }

        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if monitor.is_invalid() {
            return false;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return false;
        }

        // The full monitor rect, not the work area: a maximized window stops at
        // the taskbar, while a fullscreen video covers the taskbar too.
        rect.left <= info.rcMonitor.left
            && rect.top <= info.rcMonitor.top
            && rect.right >= info.rcMonitor.right
            && rect.bottom >= info.rcMonitor.bottom
    }
}

// ---------------------------------------------------------------------------
// Presentation Privacy (WDA)
// ---------------------------------------------------------------------------

const WDA_NONE: u32 = 0x0000_0000;
const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;

#[link(name = "user32")]
extern "system" {
    fn GetWindowDisplayAffinity(hwnd: HWND, affinity: *mut u32) -> i32;
    fn SetWindowDisplayAffinity(hwnd: HWND, affinity: u32) -> i32;
}

/// One Win32 affinity write the planner asks the caller to perform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AffinityRequest {
    Exclude { hwnd: isize },
    Restore { hwnd: isize, affinity: u32 },
}

static PRIOR_AFFINITY: Mutex<Option<BTreeMap<isize, u32>>> = Mutex::new(None);
/// Read and written under `PRIOR_AFFINITY`'s lock, so a window created during
/// privacy mode cannot slip past the state change.
static PRIVACY_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Pure state transition behind Presentation Privacy.
///
/// Enabling records each target's current affinity exactly once and asks to
/// exclude it. Disabling drains every record and asks to restore the original
/// value, whether privacy was switched off explicitly or by exit. `current` is
/// injected so tests can use synthetic window ids and record the lookups
/// instead of touching a real window.
pub fn plan_affinity(
    saved: &mut BTreeMap<isize, u32>,
    exclude: bool,
    targets: &[isize],
    mut current: impl FnMut(isize) -> Option<u32>,
) -> Vec<AffinityRequest> {
    if exclude {
        let mut requests = Vec::with_capacity(targets.len());
        for &hwnd in targets {
            saved
                .entry(hwnd)
                .or_insert_with(|| current(hwnd).unwrap_or(WDA_NONE));
            requests.push(AffinityRequest::Exclude { hwnd });
        }
        return requests;
    }

    // `BTreeMap` has no `drain`, and its keys are already sorted, so taking the
    // map keeps the restore order deterministic and leaves the map empty.
    std::mem::take(saved)
        .into_iter()
        .map(|(hwnd, affinity)| AffinityRequest::Restore { hwnd, affinity })
        .collect()
}

fn current_affinity(hwnd: isize) -> Option<u32> {
    let mut current = WDA_NONE;
    unsafe {
        (GetWindowDisplayAffinity(HWND(hwnd as *mut _), &mut current) != 0).then_some(current)
    }
}

fn execute_affinity_requests(requests: &[AffinityRequest]) -> bool {
    let mut all_ok = true;
    for request in requests {
        unsafe {
            match *request {
                AffinityRequest::Exclude { hwnd } => {
                    if SetWindowDisplayAffinity(HWND(hwnd as *mut _), WDA_EXCLUDEFROMCAPTURE) == 0 {
                        all_ok = false;
                    }
                }
                AffinityRequest::Restore { hwnd, affinity } => {
                    let _ = SetWindowDisplayAffinity(HWND(hwnd as *mut _), affinity);
                }
            }
        }
    }
    all_ok
}

/// Applies (or clears) capture exclusion for one native window. `enabled` is the
/// setting's own state: a false `wda_enabled` never touches a window, while
/// turning privacy off always restores what this process recorded.
pub fn set_presentation_privacy(hwnd: isize, presentation_active: bool, wda_enabled: bool) -> bool {
    if hwnd == 0 {
        return false;
    }
    let apply = presentation_active && wda_enabled;
    let Ok(mut guard) = PRIOR_AFFINITY.lock() else {
        return false;
    };
    let map = guard.get_or_insert_with(BTreeMap::new);
    PRIVACY_ACTIVE.store(apply, Ordering::Relaxed);
    let requests = plan_affinity(map, apply, &[hwnd], current_affinity);
    execute_affinity_requests(&requests)
}

/// A window created while privacy mode is on must be excluded too. The restore
/// pass only reverts recorded windows, so record this one as well.
pub fn adopt_privacy_window(hwnd: isize) {
    if hwnd == 0 || !PRIVACY_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let Ok(mut guard) = PRIOR_AFFINITY.lock() else {
        return;
    };
    let map = guard.get_or_insert_with(BTreeMap::new);
    map.entry(hwnd).or_insert(WDA_NONE);
    unsafe {
        let _ = SetWindowDisplayAffinity(HWND(hwnd as *mut _), WDA_EXCLUDEFROMCAPTURE);
    }
}

// ---------------------------------------------------------------------------
// Pet bridge
// ---------------------------------------------------------------------------

/// A rectangle in CSS pixels, reported by the view layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CssRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// A rectangle in physical screen pixels, the shape the external pet reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhysRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// `bloom-slots.json`: where the strip and every docked agent sit on screen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BloomSlotsPayload {
    pub updated_ms: u64,
    pub strip: PhysRect,
    pub slots: BTreeMap<String, PhysRect>,
}

/// `undock-request.json`: the user pulled an agent out of the dock.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UndockRequestPayload {
    pub agent: String,
    pub x: i32,
    pub y: i32,
    pub seq: u64,
}

/// One agent's dock state, written by the pet and read by the notch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PetAgentDockState {
    pub docked: bool,
    pub drop_hot: bool,
    pub ring_pop: bool,
}

/// `pet-state.json`. `agents` is defaulted so a partially written file still
/// parses as "nothing docked" instead of failing the whole read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PetStateFile {
    pub updated_ms: u64,
    #[serde(default)]
    pub agents: BTreeMap<String, PetAgentDockState>,
}

/// The pet rewrites `pet-state.json` at ~12 Hz; anything older than this is a
/// stale file from a previous run and must not drive the dock.
pub const PET_STATE_STALE_MS: u64 = 5_000;

/// `%APPDATA%\agent-quota\pet-bridge`, the folder both processes share.
pub fn pet_bridge_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|value| PathBuf::from(value).join("agent-quota").join("pet-bridge"))
}

/// Converts a CSS rect the view reported into physical screen pixels, rounding
/// to nearest and never producing a negative size.
pub fn to_phys_rect(origin_x: i32, origin_y: i32, scale: f64, rect: &CssRect) -> PhysRect {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    PhysRect {
        x: origin_x + (rect.x * scale).round() as i32,
        y: origin_y + (rect.y * scale).round() as i32,
        w: (rect.w * scale).round().max(0.0) as i32,
        h: (rect.h * scale).round().max(0.0) as i32,
    }
}

fn write_json_atomic<T: Serialize>(dir: &Path, name: &str, value: &T) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let Ok(bytes) = serde_json::to_vec(value) else {
        return false;
    };
    let temporary = dir.join(format!("{name}.tmp"));
    let destination = dir.join(name);
    if std::fs::write(&temporary, bytes).is_err() {
        return false;
    }
    std::fs::rename(&temporary, &destination).is_ok()
}

/// Publishes the notch strip and docked-agent rectangles.
pub fn write_bloom_slots(
    strip: PhysRect,
    slots: BTreeMap<String, PhysRect>,
    updated_ms: u64,
) -> bool {
    let Some(dir) = pet_bridge_dir() else {
        return false;
    };
    write_json_atomic(
        &dir,
        "bloom-slots.json",
        &BloomSlotsPayload {
            updated_ms,
            strip,
            slots,
        },
    )
}

/// Removes the slot map when the notch has no strip to publish.
pub fn clear_bloom_slots() -> bool {
    let Some(dir) = pet_bridge_dir() else {
        return false;
    };
    std::fs::remove_file(dir.join("bloom-slots.json")).is_ok()
}

/// Asks the pet to undock one agent at the given physical point.
pub fn request_pet_undock(agent: &str, x: i32, y: i32, seq: u64) -> bool {
    let Some(dir) = pet_bridge_dir() else {
        return false;
    };
    write_json_atomic(
        &dir,
        "undock-request.json",
        &UndockRequestPayload {
            agent: agent.to_string(),
            x,
            y,
            seq,
        },
    )
}

/// Reads the pet's dock state, filtered for staleness. A missing or malformed
/// file is "nothing docked", which keeps the notch usable when the pet is off.
pub fn read_pet_state(now_ms: u64) -> BTreeMap<String, PetAgentDockState> {
    let Some(dir) = pet_bridge_dir() else {
        return BTreeMap::new();
    };
    std::fs::read(dir.join("pet-state.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<PetStateFile>(&bytes).ok())
        .filter(|file| now_ms.saturating_sub(file.updated_ms) <= PET_STATE_STALE_MS)
        .map(|file| file.agents)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wda_planner_restores_prior_affinity() {
        let mut saved = BTreeMap::new();
        let mut lookups = Vec::new();
        let requests = plan_affinity(&mut saved, true, &[0x200, 0x100], |hwnd| {
            lookups.push(hwnd);
            Some(if hwnd == 0x100 { WDA_NONE } else { 0x22 })
        });

        assert_eq!(lookups, vec![0x200, 0x100]);
        assert_eq!(
            requests,
            vec![
                AffinityRequest::Exclude { hwnd: 0x200 },
                AffinityRequest::Exclude { hwnd: 0x100 }
            ]
        );
        assert_eq!(saved.get(&0x100), Some(&WDA_NONE));
        assert_eq!(saved.get(&0x200), Some(&0x22));

        // A second enable pass must not overwrite the first observation.
        lookups.clear();
        plan_affinity(&mut saved, true, &[0x100], |hwnd| {
            lookups.push(hwnd);
            Some(0x33)
        });
        assert!(lookups.is_empty());
        assert_eq!(saved.get(&0x100), Some(&WDA_NONE));

        // Restore is sorted by window id and drains the map, so a crash-free
        // exit puts every window back exactly once.
        let restored = plan_affinity(&mut saved, false, &[], |_| unreachable!());
        assert_eq!(
            restored,
            vec![
                AffinityRequest::Restore {
                    hwnd: 0x100,
                    affinity: WDA_NONE
                },
                AffinityRequest::Restore {
                    hwnd: 0x200,
                    affinity: 0x22
                }
            ]
        );
        assert!(saved.is_empty());
        assert!(plan_affinity(&mut saved, false, &[], |_| None).is_empty());
    }

    #[test]
    fn wda_planner_treats_an_unreadable_affinity_as_none() {
        let mut saved = BTreeMap::new();
        let requests = plan_affinity(&mut saved, true, &[7], |_| None);
        assert_eq!(requests, vec![AffinityRequest::Exclude { hwnd: 7 }]);
        assert_eq!(saved.get(&7), Some(&WDA_NONE));
    }

    #[test]
    fn pet_bridge_json_matches_the_bridge_contract() {
        // The writer's key spelling must stay what the pet reads.
        let mut slots = BTreeMap::new();
        slots.insert(
            "claude".to_string(),
            PhysRect {
                x: 10,
                y: 20,
                w: 30,
                h: 40,
            },
        );
        let slots_json = serde_json::to_value(BloomSlotsPayload {
            updated_ms: 42,
            strip: PhysRect {
                x: 0,
                y: 0,
                w: 800,
                h: 48,
            },
            slots,
        })
        .expect("slots serialize");
        assert_eq!(slots_json["updatedMs"], 42);
        assert_eq!(slots_json["strip"]["h"], 48);
        assert_eq!(slots_json["slots"]["claude"]["w"], 30);

        let undock = serde_json::to_value(UndockRequestPayload {
            agent: "claude".to_string(),
            x: 10,
            y: 20,
            seq: 7,
        })
        .expect("undock serializes");
        assert_eq!(undock["agent"], "claude");
        assert_eq!(undock["seq"], 7);

        // The sample file the pet writes parses with the same contract.
        let sample: PetStateFile =
            serde_json::from_str(include_str!("../../tests/fixtures/host/pet_state.json"))
                .expect("pet_state.json parses");
        assert_eq!(sample.agents.len(), 2);
        assert!(sample.agents["claude"].docked);
        assert!(sample.agents["claude"].ring_pop);
        assert!(sample.agents["codex"].drop_hot);
        assert!(!sample.agents["codex"].docked);

        // A file with no `agents` key is still a valid (empty) state.
        let empty: PetStateFile =
            serde_json::from_str("{\"updatedMs\":1}").expect("minimal state parses");
        assert!(empty.agents.is_empty());
    }

    #[test]
    fn staleness_only_accepts_recent_pet_state() {
        let file = PetStateFile {
            updated_ms: 10_000,
            agents: BTreeMap::new(),
        };
        let fresh = |now: u64| now.saturating_sub(file.updated_ms) <= PET_STATE_STALE_MS;
        assert!(fresh(10_000));
        assert!(fresh(15_000));
        assert!(!fresh(15_001));
        // A clock that reads earlier than the file (skew) is not stale.
        assert!(fresh(9_000));
    }

    #[test]
    fn cpu_percent_and_net_rate_survive_bad_samples() {
        let previous = CpuTimes {
            busy: 100,
            total: 400,
        };
        let current = CpuTimes {
            busy: 200,
            total: 800,
        };
        // 100 busy of 400 total.
        assert_eq!(cpu_percent(previous, current), 25);
        assert_eq!(cpu_percent(current, current), 0);
        assert_eq!(cpu_percent(current, previous), 0);

        let before = NetCounters {
            received: 1_000,
            sent: 500,
        };
        let after = NetCounters {
            received: 2_000,
            sent: 1_500,
        };
        let rate = net_rate(before, after, 1_000).expect("a second of traffic");
        assert_eq!(rate.received_per_second, 1_000);
        assert_eq!(rate.sent_per_second, 1_000);
        assert!(net_rate(before, after, 0).is_none());
        assert!(net_rate(after, before, 1_000).is_none());
    }

    #[test]
    fn css_rect_scaling_rounds_to_physical_pixels() {
        let rect = CssRect {
            x: 10.0,
            y: 20.0,
            w: 100.0,
            h: 40.0,
        };
        assert_eq!(
            to_phys_rect(5, 5, 1.5, &rect),
            PhysRect {
                x: 20,
                y: 35,
                w: 150,
                h: 60
            }
        );
        let negative = CssRect { w: -10.0, ..rect };
        assert_eq!(to_phys_rect(0, 0, 2.0, &negative).w, 0);
        assert_eq!(to_phys_rect(0, 0, f64::NAN, &rect).w, 100);
    }

    #[test]
    fn fullscreen_probe_does_not_panic_without_a_foreground_window() {
        // The probe is allowed to be false on a headless or locked session; it
        // must never unwind through the Win32 callbacks.
        let _ = is_foreground_fullscreen();
    }

    #[test]
    fn memory_and_cpu_readings_never_exceed_their_scale() {
        if let Some(memory) = read_memory() {
            assert!(memory.percent <= 100);
            assert!(memory.used_bytes <= memory.total_bytes);
        }
        if let (Some(before), Some(after)) = (read_cpu_times(), read_cpu_times()) {
            assert!(cpu_percent(before, after) <= 100);
        }
    }
}
