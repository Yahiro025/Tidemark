//! Recovery for machines where an older Bloom left the shell in a bad state.
//!
//! It is a hard no-op unless `%APPDATA%\com.sehaz.bloom\legacy-appbar.json`
//! exists, so a normal launch can never touch a healthy taskbar. The marker
//! records whether the taskbar needs re-showing and which stale AppBar handles
//! to unregister.

use std::path::PathBuf;

use serde::Deserialize;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_REMOVE, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SetWindowPos, ShowWindow, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_SHOW,
};

const APP_DIR: &str = "com.sehaz.bloom";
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

pub fn marker_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|base| PathBuf::from(base).join(APP_DIR).join(MARKER_FILE))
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
    fn marker_path_stays_under_the_bloom_app_folder() {
        if let Some(path) = marker_path() {
            assert!(path.ends_with(format!("{APP_DIR}\\{MARKER_FILE}")));
        }
    }
}
