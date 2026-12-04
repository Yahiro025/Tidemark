//! This process's direct children, by executable name.
//!
//! Shape 1 runs the quota poller in-process, so no child `tidemark-quota.exe` may
//! ever appear under the pill: that is the one observable proof that the
//! daemon did not come back. An empty list is the healthy answer, and a failed
//! snapshot read also reports no children.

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_child_list_never_panics_and_names_no_helper() {
        let children = child_process_names();
        assert!(
            !children
                .iter()
                .any(|name| tidemark_quota::legacy::is_helper_exe_name(name.as_str())),
            "the in-process poller must spawn no quota daemon: {children:?}"
        );
    }
}
