use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};
use windows::Win32::Foundation::HWND;

const WDA_NONE: u32 = 0x0000_0000;
const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;

#[link(name = "user32")]
unsafe extern "system" {
    fn GetWindowDisplayAffinity(hwnd: HWND, pdwaffinity: *mut u32) -> i32;
    fn SetWindowDisplayAffinity(hwnd: HWND, dwaffinity: u32) -> i32;
}

static PRIOR_AFFINITY: Mutex<Option<HashMap<isize, u32>>> = Mutex::new(None);
/// Read and written under `PRIOR_AFFINITY`'s lock, so a window created during
/// privacy mode cannot slip past the state change.
static PRIVACY_ACTIVE: AtomicBool = AtomicBool::new(false);

/// One Win32 affinity write the planner asks the caller to perform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AffinityRequest {
    Exclude { hwnd: isize },
    Restore { hwnd: isize, affinity: u32 },
}

/// Pure state transition behind presentation privacy.
///
/// Enabling records each target's current affinity exactly once and asks to
/// exclude it. Disabling drains every record and asks to restore the original
/// value, whether privacy was switched off explicitly or by exit. `current`
/// is injected so tests can use synthetic HWND identifiers and record the
/// lookups instead of calling Win32 on a user window.
pub(crate) fn plan_affinity(
    saved: &mut HashMap<isize, u32>,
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

    let mut entries: Vec<(isize, u32)> = saved.drain().collect();
    entries.sort_by_key(|(hwnd, _)| *hwnd);
    entries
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

fn transition(targets: &[isize], apply_wda: bool) -> Result<bool, String> {
    let mut guard = PRIOR_AFFINITY
        .lock()
        .map_err(|_| "display affinity lock poisoned".to_string())?;
    let map = guard.get_or_insert_with(HashMap::new);
    PRIVACY_ACTIVE.store(apply_wda, Ordering::Relaxed);
    let requests = plan_affinity(map, apply_wda, targets, current_affinity);
    Ok(execute_affinity_requests(&requests))
}

/// A window created while privacy mode is on (the settings window is created
/// on demand) must be excluded from capture as well. The restore pass only
/// reverts windows recorded in `PRIOR_AFFINITY`, so record it there too.
pub fn adopt_new_window(hwnd: HWND) {
    let Ok(mut guard) = PRIOR_AFFINITY.lock() else {
        return;
    };
    if hwnd.0.is_null() || !PRIVACY_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let map = guard.get_or_insert_with(HashMap::new);
    map.entry(hwnd.0 as isize).or_insert(WDA_NONE);
    unsafe {
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
    }
}

fn bloom_target_hwnds(app: &AppHandle) -> Vec<HWND> {
    let mut out = Vec::new();
    for label in ["main", "overlay", "settings"] {
        if let Some(win) = app.get_webview_window(label) {
            if let Ok(hwnd) = win.hwnd() {
                if !hwnd.0.is_null() {
                    out.push(hwnd);
                }
            }
        }
    }
    out
}

#[tauri::command]
pub fn set_presentation_privacy_state(
    app: AppHandle,
    presentation_active: bool,
    wda_enabled: bool,
) -> Result<bool, String> {
    let apply_wda = presentation_active && wda_enabled;
    let targets: Vec<isize> = bloom_target_hwnds(&app)
        .into_iter()
        .map(|hwnd| hwnd.0 as isize)
        .collect();
    transition(&targets, apply_wda)
}

/// Applies the same session state to the native notch HWND. The setting is
/// owned by the caller: a false `wda_enabled` keeps every affinity untouched,
/// while turning privacy off always restores what this process recorded.
#[allow(dead_code)] // Called only by the debug-only hosted native surface.
pub(crate) fn set_native_presentation_privacy(
    hwnd: HWND,
    presentation_active: bool,
    wda_enabled: bool,
) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    transition(&[hwnd.0 as isize], presentation_active && wda_enabled).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planner_saves_once_excludes_then_restores_prior_affinity() {
        let mut saved = HashMap::new();
        let mut lookups = Vec::new();
        let requests = plan_affinity(&mut saved, true, &[0x100, 0x200], |hwnd| {
            lookups.push(hwnd);
            Some(if hwnd == 0x100 { WDA_NONE } else { 0x22 })
        });

        assert_eq!(lookups, vec![0x100, 0x200]);
        assert_eq!(
            requests,
            vec![
                AffinityRequest::Exclude { hwnd: 0x100 },
                AffinityRequest::Exclude { hwnd: 0x200 }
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
    }

    #[test]
    fn planner_treats_an_unreadable_affinity_as_none() {
        let mut saved = HashMap::new();
        let requests = plan_affinity(&mut saved, true, &[7], |_| None);
        assert_eq!(requests, vec![AffinityRequest::Exclude { hwnd: 7 }]);
        assert_eq!(saved.get(&7), Some(&WDA_NONE));
    }
}
