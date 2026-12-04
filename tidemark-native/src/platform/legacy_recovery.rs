//! Recovery for machines where an older app left the shell in a bad state.
//!
//! It is a hard no-op unless `legacy-appbar.json` exists under the app data
//! dir, so a normal launch can never touch a healthy taskbar. The marker
//! records whether the taskbar needs re-showing and which stale AppBar handles
//! to unregister. Old builds wrote it under the legacy app dir, so that dir is
//! the fallback when the new one has no marker.

use std::path::PathBuf;

use serde::Deserialize;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_REMOVE, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SetWindowPos, ShowWindow, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_SHOW,
};

use tidemark_quota::legacy;

const MARKER_FILE: &str = "legacy-appbar.json";

#[derive(Debug, PartialEq, Eq)]
pub enum RecoveryOutcome {
    NothingToDo,
    Restored {
        taskbar_shown: bool,
        appbars_removed: usize,
    },
}

#[derive(Debug, Default, Deserialize)]
pub struct LegacyMarker {
    #[serde(default)]
    pub restore_taskbar: bool,
    #[serde(default)]
    pub appbars: Vec<i64>,
}

/// The new app dir's marker wins; the legacy dir is the fallback for old builds.
fn pick_marker(current: PathBuf, legacy_path: PathBuf) -> PathBuf {
    if current.exists() {
        current
    } else {
        legacy_path
    }
}

pub fn marker_path() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("APPDATA")?);
    Some(pick_marker(
        base.join(legacy::APP_DIR).join(MARKER_FILE),
        base.join(legacy::LEGACY_APP_DIR).join(MARKER_FILE),
    ))
}

/// The marker alone is not enough: a marker with nothing to do must not touch
/// the shell, so recovery stays an explicit, recorded request.
pub fn should_restore(marker: &LegacyMarker) -> bool {
    marker.restore_taskbar || !marker.appbars.is_empty()
}

pub fn run_legacy_recovery() -> anyhow::Result<RecoveryOutcome> {
    let Some(path) = marker_path() else {
        return Ok(RecoveryOutcome::NothingToDo);
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(RecoveryOutcome::NothingToDo);
    };
    let marker: LegacyMarker = serde_json::from_str(&text).unwrap_or_default();
    if !should_restore(&marker) {
        return Ok(RecoveryOutcome::NothingToDo);
    }

    let taskbar_shown = marker.restore_taskbar && restore_taskbar();
    let appbars_removed = unregister_appbars(&marker.appbars);
    Ok(RecoveryOutcome::Restored {
        taskbar_shown,
        appbars_removed,
    })
}

fn restore_taskbar() -> bool {
    unsafe {
        let Ok(taskbar) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) else {
            return false;
        };
        let _ = ShowWindow(taskbar, SW_SHOW);
        SetWindowPos(
            taskbar,
            Some(HWND_TOP),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
        .is_ok()
    }
}

fn unregister_appbars(appbars: &[i64]) -> usize {
    let mut removed = 0;
    for raw in appbars {
        if *raw == 0 {
            continue;
        }
        let mut data = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: HWND(*raw as *mut _),
            uCallbackMessage: 0,
            uEdge: 0,
            rc: RECT::default(),
            lParam: LPARAM(0),
        };
        let result = unsafe { SHAppBarMessage(ABM_REMOVE, &mut data) };
        if result != 0 {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_marker_is_a_no_op() {
        assert!(!should_restore(&LegacyMarker::default()));
    }

    #[test]
    fn a_recorded_request_is_restored() {
        assert!(should_restore(&LegacyMarker {
            restore_taskbar: true,
            appbars: Vec::new(),
        }));
        assert!(should_restore(&LegacyMarker {
            restore_taskbar: false,
            appbars: vec![42],
        }));
    }

    #[test]
    fn marker_lookup_prefers_the_new_app_folder() {
        let temp = std::env::temp_dir().join(format!("tidemark-marker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let current = temp.join(legacy::APP_DIR).join(MARKER_FILE);
        let old = temp.join(legacy::LEGACY_APP_DIR).join(MARKER_FILE);
        assert_eq!(pick_marker(current.clone(), old.clone()), old);
        std::fs::create_dir_all(current.parent().unwrap()).unwrap();
        std::fs::write(&current, "{}").unwrap();
        assert_eq!(pick_marker(current.clone(), old), current);
        let _ = std::fs::remove_dir_all(&temp);
    }
}
