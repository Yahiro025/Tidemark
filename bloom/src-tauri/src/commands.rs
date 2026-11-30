use std::sync::atomic::Ordering;
use tauri::{AppHandle, Emitter, Manager, Window};
use windows::core::Interface;
use windows::Win32::Foundation::HWND;

use crate::services::{sync_overlays, unregister_appbar_native};
use crate::state::*;
use crate::types::{AudioSessionInfo, BrightnessChangeEvent, IntRect, VolumeChangeEvent};
use crate::utils::*;
use std::collections::HashMap;

#[tauri::command]
pub async fn set_notch_hovered(app: AppHandle, hovered: bool) {
    NOTCH_IS_HOVERED.store(hovered, Ordering::Relaxed);
    // Re-evaluate right away. During a native drag the webview never sees the
    // pointer leave, so waiting for the next mouse move can leave the notch
    // (and its edge-hover state) stuck expanded in peek/smart mode.
    crate::services::refresh_main_interaction(&app);
}

#[tauri::command]
pub async fn set_notch_visible(visible: bool) {
    NOTCH_IS_VISIBLE.store(visible, Ordering::Relaxed);
}

#[tauri::command]
pub fn setup_shelf_drop(app: AppHandle) {
    let first = app.clone();
    let _ = app.run_on_main_thread(move || crate::shelf::setup(&first));
    // WebView2 can create or recreate its render child after first paint;
    // re-register once it has settled so the drop target tracks the live window.
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(tokio::time::Duration::from_millis(1500)).await;
        let late = app.clone();
        let _ = app.run_on_main_thread(move || crate::shelf::setup(&late));
    });
}

/// Preview for a shelf item: a picture, the opening text, or neither (the
/// frontend then shows an icon for the file type). See shelf_preview.rs.
#[tauri::command]
pub async fn shelf_thumbnail(path: String) -> crate::shelf_preview::ShelfPreview {
    tauri::async_runtime::spawn_blocking(move || crate::shelf_preview::preview(&path))
        .await
        .unwrap_or(crate::shelf_preview::ShelfPreview {
            thumb: None,
            text: None,
            folder: false,
        })
}

/// Opens a shelf file in its default app. Uses the opener plugin's Rust API
/// directly: its JS `open_path` command additionally requires a path scope,
/// which an empty capability would deny for every file.
#[tauri::command]
pub async fn shelf_open(path: String) -> Result<(), String> {
    tauri_plugin_opener::open_path(&path, None::<&str>).map_err(|e| e.to_string())
}

/// Drops shelf entries whose files no longer exist (moved, deleted, drive
/// unplugged). Called once at startup so the shelf does not accumulate dead
/// references across sessions.
#[tauri::command]
pub async fn shelf_prune(paths: Vec<String>) -> Vec<String> {
    paths
        .into_iter()
        .filter(|p| std::path::Path::new(p).exists())
        .collect()
}

/// Generic document icon used as the native drag preview for shelf items that
/// have no thumbnail. Returned as a PNG data URI.
#[tauri::command]
pub fn shelf_drag_icon() -> Option<String> {
    use base64::Engine;

    let page = image::Rgba([246, 246, 246, 255]);
    let fold = image::Rgba([198, 198, 198, 255]);
    let line = image::Rgba([152, 152, 152, 255]);
    let mut img = image::RgbaImage::from_pixel(64, 64, image::Rgba([0, 0, 0, 0]));

    for y in 6..58u32 {
        for x in 14..50u32 {
            let in_fold = x >= 38 && y <= 18 && (x - 38) + (y - 6) >= 12;
            img.put_pixel(x, y, if in_fold { fold } else { page });
        }
    }
    for (i, y) in [22u32, 30, 38, 46].into_iter().enumerate() {
        let end = if i == 3 { 36 } else { 42 };
        for x in 20..end {
            img.put_pixel(x, y, line);
        }
    }

    let mut png_bytes: Vec<u8> = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )
    .ok()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    Some(format!("data:image/png;base64,{}", b64))
}

#[tauri::command]
pub async fn update_notch_rect(rect: IntRect) {
    if let Ok(mut r) = NOTCH_RECT.lock() {
        *r = Some(rect);
    }
}

#[tauri::command]
pub fn resize_settings_window(app: AppHandle, width: f64, height: f64) {
    if let Some(win) = app.get_webview_window("settings") {
        let _ = win.set_size(tauri::LogicalSize::new(width, height));
    }
}

#[tauri::command]
pub async fn sync_appbar(app: AppHandle) {
    // Reconcile the notch AppBar against the configured mode so a stale
    // registration cannot survive DPI/power events (issue #109).
    crate::services::reconcile_main_appbar(&app);

    sync_overlays(&app);
}

#[tauri::command]
pub async fn change_notch_mode(app: AppHandle, mode: String) {
    if let Some(main_win) = app.get_webview_window("main") {
        // The notch never reserves a top strip (it overlays top appbars), so
        // the reservation is always released. Locked helper so a concurrent
        // display/power event cannot interleave with the AppBar call.
        crate::services::apply_main_appbar_mode(&app, false);
        // Every notch mode needs the window shown: the frontend's startup
        // poll waits on isVisible() before releasing isReady, and nothing
        // else calls show() at startup — hiding this behind mode != "fixed"
        // left the default mode parked invisible forever.
        let _ = main_win.show();
        if mode != "fixed" {
            let main_clone = main_win.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
                if !MAIN_APPBAR_REGISTERED.load(Ordering::Relaxed) {
                    if let Ok(hwnd) = main_clone.hwnd() {
                        re_assert_topmost(hwnd);
                    }
                }
            });
        }
        // Reposition window to span the full primary monitor so CSS justify-content:center works
        if let Ok(Some(monitor)) = main_win.primary_monitor() {
            let m_pos = monitor.position();
            let m_size = monitor.size();
            let scale = monitor.scale_factor();
            let bloom_scale = crate::utils::get_bloom_scale(&app);
            let target_height = (420.0 * bloom_scale * scale) as u32;
            let _ = main_win.set_position(tauri::PhysicalPosition::new(m_pos.x, m_pos.y));
            let _ = main_win.set_size(tauri::PhysicalSize::new(m_size.width, target_height));
            // Re-pin last so the final SetWindowPos wins: a work-area-clamped
            // set_position (or a work-area-derived monitor position) lands the
            // notch below a top appbar.
            crate::services::apply_main_appbar_mode(&app, false);
        }

        let current = CURRENT_NOTCH_OVERLAP.load(Ordering::Relaxed);
        if current != -1 {
            let _ = app.emit("notch-overlap", current == 1);
        }
    }
}

#[tauri::command]
pub fn refresh_quota(id: Option<String>) -> Result<(), String> {
    crate::quota_helper::write_refresh(id.as_deref())
}

#[tauri::command]
pub fn set_quota_panel_height(app: AppHandle, height: u32) -> Result<(), String> {
    let Some(main_win) = app.get_webview_window("main") else {
        return Ok(());
    };
    if let Ok(Some(monitor)) = main_win.primary_monitor() {
        let m_pos = monitor.position();
        let m_size = monitor.size();
        let scale = monitor.scale_factor();
        let bloom_scale = crate::utils::get_bloom_scale(&app);
        let normal = (crate::quota_helper::NORMAL_HEIGHT as f64 * bloom_scale * scale) as u32;
        // 0 restores the resting notch; any other request is floored at the
        // resting height and capped at the monitor, so an over-tall quota
        // space scrolls instead of overflowing the screen.
        let requested = if height == 0 {
            normal
        } else {
            height.max(normal)
        };
        let target = crate::quota_helper::clamp_height(requested, m_size.height);
        let _ = main_win.set_position(tauri::PhysicalPosition::new(m_pos.x, m_pos.y));
        let _ = main_win.set_size(tauri::PhysicalSize::new(m_size.width, target));
        // Re-pin last so the top-centre pin wins over the resize, same as
        // change_notch_mode.
        crate::services::apply_main_appbar_mode(&app, false);
    }
    Ok(())
}

#[tauri::command]
pub fn media_panel_bounds(app: AppHandle, height: f64) -> Result<f64, String> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
    };
    if !height.is_finite() || !(0.0..=2048.0).contains(&height) {
        return Err("Invalid media panel height.".into());
    }
    let window = app.get_webview_window("main").ok_or("Notch unavailable.")?;
    let monitor = window
        .primary_monitor()
        .map_err(|_| "Monitor unavailable.")?
        .ok_or("Monitor unavailable.")?;
    let origin = monitor.position();
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let native = MonitorFromPoint(
            POINT {
                x: origin.x,
                y: origin.y,
            },
            MONITOR_DEFAULTTOPRIMARY,
        );
        if !GetMonitorInfoW(native, &mut info).as_bool() {
            return Err("Work area unavailable.".into());
        }
    }
    let factor = monitor.scale_factor() * crate::utils::get_bloom_scale(&app);
    let finder = crate::myfinder::get_myfinder_state();
    let header = if finder.available {
        (finder.height as f64).max(24.0 * factor) + 8.0 * factor
    } else {
        0.0
    };
    let available = ((info.rcWork.bottom - info.rcWork.top).max(1) as f64 - header).max(1.0);
    let requested = if height == 0.0 {
        crate::quota_helper::NORMAL_HEIGHT as f64
    } else {
        height.max(crate::quota_helper::NORMAL_HEIGHT as f64)
    };
    let physical = ((requested * factor).min(available) + header).ceil() as u32;
    window
        .set_size(tauri::PhysicalSize::new(monitor.size().width, physical))
        .map_err(|_| "Could not size media panel.")?;
    crate::services::apply_main_appbar_mode(&app, false);
    Ok(available / factor)
}

/// True while the native Start menu owns the foreground window.
/// Depending on the Windows build it is hosted by StartMenuExperienceHost
/// (older) or SearchHost (Windows 11 24H2+), so match both. The dock is
/// WS_EX_NOACTIVATE, so clicking it never steals focus from an open menu.
pub fn is_start_menu_open() -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        if let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut buf = [0u16; 260];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            );
            let _ = CloseHandle(process);
            if ok.is_ok() {
                let path = String::from_utf16_lossy(&buf[..len as usize]);
                let file = path.rsplit('\\').next().unwrap_or("").to_lowercase();
                return file == "startmenuexperiencehost.exe" || file == "searchhost.exe";
            }
        }
        false
    }
}

fn get_cache_key(path: &str, name: Option<&str>) -> String {
    let path_lc = path.to_lowercase();
    let name_lc = name.map(|n| n.to_lowercase()).unwrap_or_default();
    if path_lc.contains("msedge.exe")
        || path_lc.contains("chrome.exe")
        || path_lc.contains("brave.exe")
        || path_lc.contains("applicationframehost.exe")
    {
        format!("{}:{}", path, name_lc)
    } else {
        path.to_string()
    }
}

fn sanitize_filename(key: &str) -> String {
    key.replace(
        |c: char| {
            c == ':'
                || c == '\\'
                || c == '/'
                || c == '*'
                || c == '?'
                || c == '"'
                || c == '<'
                || c == '>'
                || c == '|'
        },
        "_",
    )
}

/// Reads a `--flag=value` style argument from a command line, honoring quotes.
fn extract_arg(args: &str, key: &str) -> Option<String> {
    let idx = args.find(key)?;
    let rest = &args[idx + key.len()..];
    let value = if let Some(stripped) = rest.strip_prefix('"') {
        stripped.split('"').next().unwrap_or("")
    } else {
        rest.split_whitespace().next().unwrap_or("")
    };
    let value = value.trim().trim_matches('"');
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// True for shell application ids (`PackageFamily!App`, `Company.Product`, ...)
/// that are not real file system paths.
pub fn is_aumid_path(path: &str) -> bool {
    let p = path.trim().trim_matches('"');
    if p.is_empty() || p.len() < 3 {
        return false;
    }
    if p.to_lowercase().starts_with("shell:appsfolder\\") {
        return true;
    }
    if p.contains('\\') || p.contains('/') || p.contains(':') {
        return false;
    }
    if p.to_lowercase().ends_with(".exe") {
        return false;
    }
    if std::path::Path::new(p).exists() {
        return false;
    }
    true
}

fn is_browser_host_process(path: &str) -> bool {
    let p = path.to_lowercase();
    p.contains("msedge.exe")
        || p.contains("chrome.exe")
        || p.contains("brave.exe")
        || p.contains("vivaldi.exe")
        || p.contains("firefox.exe")
}

/// Resolves the icon of a shell application id (Store/UWP/packaged PWA) through
/// `shell:AppsFolder`. `SHGetFileInfoW` cannot handle these; `IShellItemImageFactory` can.
fn icon_from_aumid(aumid: &str) -> Option<String> {
    unsafe {
        use windows::Win32::Foundation::SIZE;
        use windows::Win32::UI::Shell::{
            IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_BIGGERSIZEOK,
            SIIGBF_ICONONLY,
        };

        let id = aumid.trim().trim_start_matches("shell:AppsFolder\\");
        if id.is_empty() {
            return None;
        }

        let parsing_name = format!("shell:AppsFolder\\{}", id);
        let wide: Vec<u16> = parsing_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(windows::core::PCWSTR(wide.as_ptr()), None).ok()?;

        let size = SIZE { cx: 256, cy: 256 };
        let hbitmap = factory
            .GetImage(size, SIIGBF(SIIGBF_ICONONLY.0 | SIIGBF_BIGGERSIZEOK.0))
            .or_else(|_| factory.GetImage(size, SIIGBF_BIGGERSIZEOK))
            .ok()?;
        if hbitmap.0.is_null() {
            return None;
        }

        let result = crate::utils::hbitmap_to_base64(hbitmap);
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(hbitmap.into());
        result
    }
}

/// Derives the package family name (`Name_PublisherId`) from a WindowsApps exe path.
/// Package folders look like `Name_Version_Architecture__PublisherId`.
fn package_family_from_windows_apps_path(path: &str) -> Option<String> {
    let lower = path.to_lowercase();
    let idx = lower.find("\\windowsapps\\")?;
    let rest = &path[idx + "\\windowsapps\\".len()..];
    let folder = rest.split(['\\', '/']).next()?;
    let (before_publisher, publisher) = folder.rsplit_once("__")?;
    let name = before_publisher.split('_').next()?;
    if name.is_empty() || publisher.is_empty() {
        return None;
    }
    Some(format!("{}_{}", name, publisher))
}

/// Finds the exact AppUserModelID of an installed app from its package family name
/// by enumerating `shell:AppsFolder` (the `!App` suffix is not guaranteed).
fn find_aumid_by_family(family: &str) -> Option<String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_AppsFolder, IEnumIDList, ILCombine, ILFree, IShellFolder, SHGetDesktopFolder,
        SHGetKnownFolderIDList, SHGetNameFromIDList, SHCONTF_FOLDERS, SHCONTF_NONFOLDERS,
        SIGDN_DESKTOPABSOLUTEPARSING,
    };

    unsafe {
        let pidl_apps = SHGetKnownFolderIDList(&FOLDERID_AppsFolder, 0, None).ok()?;
        let result = (|| -> Option<String> {
            let desktop = SHGetDesktopFolder().ok()?;
            let apps_folder: IShellFolder = desktop.BindToObject(pidl_apps, None).ok()?;
            let mut enum_id: Option<IEnumIDList> = None;
            if apps_folder
                .EnumObjects(
                    HWND(std::ptr::null_mut()),
                    (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0) as u32,
                    &mut enum_id,
                )
                .is_err()
            {
                return None;
            }
            let enum_id = enum_id?;

            let prefix = format!("{}!", family);
            let mut pidl_buf: [*mut windows::Win32::UI::Shell::Common::ITEMIDLIST; 1] =
                [std::ptr::null_mut()];
            let mut fetched = 0;
            while enum_id.Next(&mut pidl_buf, Some(&mut fetched)).is_ok() && fetched > 0 {
                let pidl_item = pidl_buf[0];
                pidl_buf[0] = std::ptr::null_mut();
                if pidl_item.is_null() {
                    continue;
                }

                let absolute_pidl =
                    ILCombine(Some(pidl_apps as *const _), Some(pidl_item as *const _));
                if absolute_pidl.is_null() {
                    CoTaskMemFree(Some(pidl_item as *const _));
                    continue;
                }

                let mut found = None;
                if let Ok(p_ptr) = SHGetNameFromIDList(absolute_pidl, SIGDN_DESKTOPABSOLUTEPARSING)
                {
                    let s = String::from_utf16_lossy(windows::core::PCWSTR(p_ptr.0).as_wide());
                    CoTaskMemFree(Some(p_ptr.0 as *const _));
                    if s.starts_with(&prefix) {
                        found = Some(s);
                    }
                }
                ILFree(Some(absolute_pidl as *const _));
                CoTaskMemFree(Some(pidl_item as *const _));
                if found.is_some() {
                    return found;
                }
            }
            None
        })();
        CoTaskMemFree(Some(pidl_apps as *const _));
        result
    }
}

/// Icon for executables that live inside an MSIX package (`\WindowsApps\...`).
/// Those exes carry no app icon; the package manifest logo is the real icon.
fn packaged_exe_icon(path: &str) -> Option<String> {
    let family = package_family_from_windows_apps_path(path)?;
    let aumid = find_aumid_by_family(&family)?;
    icon_from_aumid(&aumid)
}

/// Command line of a process, via WMI. Used to identify PWAs hosted inside browser processes.
fn process_command_line(pid: u32) -> Option<String> {
    use serde::Deserialize;
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Win32Process {
        command_line: Option<String>,
    }

    let com = wmi::COMLibrary::new().ok()?;
    let connection = wmi::WMIConnection::new(com).ok()?;
    let results: Vec<Win32Process> = connection
        .raw_query(format!(
            "SELECT CommandLine FROM Win32_Process WHERE ProcessId = {}",
            pid
        ))
        .ok()?;
    results.into_iter().next().and_then(|p| p.command_line)
}

fn pwa_icon_from_command_line(process_path: &str, command_line: &str) -> Option<String> {
    // Store PWAs launched by Edge carry their package identity inline.
    if let Some(aumid) = extract_arg(command_line, "--ip-aumid=") {
        if let Some(icon) = icon_from_aumid(&aumid) {
            return Some(icon);
        }
    }
    // Chrome/Edge/Brave "installed app" windows carry the web app id.
    if command_line.contains("--app-id=") {
        if let Some(icon_path) = find_browser_pwa_icon(process_path, command_line) {
            if let Some(icon) = crate::utils::image_file_to_base64(&icon_path) {
                return Some(icon);
            }
        }
    }
    None
}

/// Browser web app ids are 32 characters from the range a-p.
pub(crate) fn browser_web_app_id_from_aumid(id: &str) -> Option<String> {
    let is_web_app_id = |s: &str| s.len() == 32 && s.bytes().all(|b| (b'a'..=b'p').contains(&b));
    if let Some(segment) = id.rsplit('.').next() {
        if is_web_app_id(segment) {
            return Some(segment.to_string());
        }
    }
    if let Some(idx) = id.find("_crx_") {
        if let Some(segment) = id[idx + 5..].split('.').next() {
            if is_web_app_id(segment) {
                return Some(segment.to_string());
            }
        }
    }
    None
}

/// True when a window AppUserModelID belongs to a browser-hosted app (installed
/// PWA or Store PWA) instead of the browser itself. Regular Chromium windows
/// carry only the browser id ("Chrome", "MSEdge", "Brave", ...), while PWA
/// windows carry a web app id or a package AUMID. Browser-generated ids are not
/// always the canonical 32-character form (Brave uses `Brave._crx_<id>` with a
/// shortened id), so the `_crx_` marker is checked directly.
pub(crate) fn is_browser_pwa_aumid(id: &str) -> bool {
    id.contains('!') || id.contains("_crx_") || browser_web_app_id_from_aumid(id).is_some()
}

unsafe fn pwa_icon_for_window(hwnd: HWND, process_path: &str) -> Option<String> {
    // The window's own AppUserModelID is the most reliable identity: it is always
    // present, unlike the process command line (Edge reuses its browser process).
    match crate::utils::get_window_app_user_model_id(hwnd) {
        Some(id) if id.contains('!') => {
            if let Some(icon) = icon_from_aumid(&id) {
                return Some(icon);
            }
        }
        Some(id) if is_browser_pwa_aumid(&id) => {
            // PWA window. The canonical app id is in the AUMID when available,
            // otherwise it must come from the command line. That is safe here
            // because this window is known to be a PWA and the profile lookup
            // requires the `--app-id=` form of the executable's arguments.
            let mut pid = 0u32;
            windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 {
                return None;
            }
            if let Some(app_id) = browser_web_app_id_from_aumid(&id) {
                if let Some(icon_path) =
                    find_browser_pwa_icon(process_path, &format!("--app-id={}", app_id))
                {
                    if let Some(icon) = crate::utils::image_file_to_base64(&icon_path) {
                        return Some(icon);
                    }
                }
            }
            if let Some(command_line) = process_command_line(pid) {
                if let Some(icon) = pwa_icon_from_command_line(process_path, &command_line) {
                    return Some(icon);
                }
            }
            return None;
        }
        // A regular browser window ("Chrome", "MSEdge", "Brave", ...). Chromium can
        // host PWA windows in the same process as the browser, so the process
        // command line may advertise an `--app-id` that does not belong to this
        // window. Do not consult it; let the caller fall back to the window icon.
        Some(_) => return None,
        None => {}
    }
    // Fall back to the process command line for hosts that don't stamp the window.
    let mut pid = 0u32;
    windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 {
        return None;
    }
    let command_line = process_command_line(pid)?;
    pwa_icon_from_command_line(process_path, &command_line)
}

/// Finds the icon Chromium stores for an installed web app in the browser profile.
///
/// Current layout: `<profile>/Web Applications/Manifest Resources/<app-id>/Icons/*.png`.
/// Older Chrome builds used `Web Applications/<app-id>` / `_crx_<app-id>` with an `icon_256.png`.
fn find_browser_pwa_icon(executable_path: &str, args: &str) -> Option<String> {
    let app_id = extract_arg(args, "--app-id=")?;
    let local = std::env::var("LOCALAPPDATA").ok()?;

    let chrome_base = format!("{}\\Google\\Chrome\\User Data", local);
    let edge_base = format!("{}\\Microsoft\\Edge\\User Data", local);
    let brave_base = format!("{}\\BraveSoftware\\Brave-Browser\\User Data", local);
    let vivaldi_base = format!("{}\\Vivaldi\\User Data", local);
    let browser_path = executable_path.to_lowercase();
    let bases = if browser_path.contains("msedge") {
        vec![edge_base, chrome_base]
    } else if browser_path.contains("brave") {
        vec![brave_base, chrome_base]
    } else if browser_path.contains("vivaldi") {
        vec![vivaldi_base, chrome_base]
    } else {
        vec![chrome_base, edge_base]
    };

    let profile =
        extract_arg(args, "--profile-directory=").unwrap_or_else(|| "Default".to_string());

    for base in bases {
        if !std::path::Path::new(&base).is_dir() {
            continue;
        }

        let mut profiles = vec![profile.clone()];
        if let Ok(entries) = std::fs::read_dir(&base) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if !profiles.iter().any(|p| p.eq_ignore_ascii_case(&name)) {
                        profiles.push(name);
                    }
                }
            }
        }

        for prof in profiles {
            let web_apps = std::path::Path::new(&base)
                .join(&prof)
                .join("Web Applications");
            if !web_apps.is_dir() {
                continue;
            }

            let candidates = [
                web_apps.join("Manifest Resources").join(&app_id),
                web_apps.join(&app_id),
                web_apps.join(format!("_crx_{}", app_id)),
            ];
            for dir in candidates {
                if let Some(icon) = find_largest_image_in_dir(&dir) {
                    return Some(icon);
                }
            }
        }
    }
    None
}

fn find_largest_image_in_dir(dir: &std::path::Path) -> Option<String> {
    if !dir.is_dir() {
        return None;
    }
    let mut best: Option<(u64, String)> = None;
    collect_images(dir, 0, &mut best);
    best.map(|(_, path)| path)
}

fn collect_images(dir: &std::path::Path, depth: u32, best: &mut Option<(u64, String)>) {
    if depth > 3 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_images(&path, depth + 1, best);
            continue;
        }
        let Some(ext) = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
        else {
            continue;
        };
        if !matches!(
            ext.as_str(),
            "png" | "ico" | "jpg" | "jpeg" | "bmp" | "webp"
        ) {
            continue;
        }
        let score = image_size_score(&path);
        let is_better = match best.as_ref() {
            Some((best_score, _)) => score > *best_score,
            None => true,
        };
        if is_better {
            *best = Some((score, path.to_string_lossy().to_string()));
        }
    }
}

/// Scores an icon file by the pixel dimensions encoded in its name (e.g. `256.png`, `192x192.png`).
fn image_size_score(path: &std::path::Path) -> u64 {
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let mut score: u64 = 0;
    for token in name.split(|c: char| !c.is_ascii_digit() && c != 'x') {
        if token.is_empty() {
            continue;
        }
        if let Some(idx) = token.find('x') {
            let (w, h) = token.split_at(idx);
            let h = &h[1..];
            if let (Ok(w), Ok(h)) = (w.parse::<u64>(), h.parse::<u64>()) {
                score = score.max(w * h);
            }
        } else if let Ok(n) = token.parse::<u64>() {
            score = score.max(n * n);
        }
    }
    score
}

static LAST_ICON_SAVE_REQUEST: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

pub fn schedule_icon_cache_save(app: AppHandle) {
    let now = crate::utils::get_now_ms();
    LAST_ICON_SAVE_REQUEST.store(now, Ordering::Relaxed);

    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(tokio::time::Duration::from_millis(1000)).await;
        let last = LAST_ICON_SAVE_REQUEST.load(Ordering::Relaxed);
        if now == last || crate::utils::get_now_ms() - last >= 950 {
            if let Ok(dir) = app.path().app_config_dir() {
                let cache_path = dir.join("icons_cache.json");
                if let Some(c) = crate::state::ICON_CACHE.get() {
                    let snapshot = if let Ok(lock) = c.lock() {
                        serde_json::to_string(&*lock).unwrap_or_default()
                    } else {
                        String::new()
                    };
                    if !snapshot.is_empty() {
                        let _ = tauri::async_runtime::spawn_blocking(move || {
                            let _ = std::fs::write(&cache_path, snapshot);
                        })
                        .await;
                    }
                }
            }
        }
    });
}

#[tauri::command]
pub async fn get_app_icon(
    app: AppHandle,
    path: String,
    name: Option<String>,
    hwnd: Option<isize>,
) -> Result<Option<String>, String> {
    let cache_dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    let cache_path = cache_dir.join("icons_cache.json");
    let cache_key = get_cache_key(&path, name.as_deref());

    // Strategy 0: Check for custom icon first
    let custom_icons_dir = cache_dir.join("custom_icons");
    let custom_file = custom_icons_dir.join(format!("{}.png", sanitize_filename(&cache_key)));
    if custom_file.exists() {
        if let Ok(data) = std::fs::read(&custom_file) {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&data);
            return Ok(Some(format!("data:image/png;base64,{}", b64)));
        }
    }

    let cache = ICON_CACHE.get_or_init(|| {
        let mut map = std::collections::HashMap::new();
        if let Ok(content) = std::fs::read_to_string(&cache_path) {
            if let Ok(existing) =
                serde_json::from_str::<std::collections::HashMap<String, String>>(&content)
            {
                map = existing;
            }
        }
        std::sync::Mutex::new(map)
    });

    // Strategy 1: Check persistent in-memory cache
    if let Ok(c) = cache.lock() {
        if let Some(icon) = c.get(&cache_key) {
            return Ok(Some(icon.clone()));
        }
    }

    // Bare executable names (default pins such as "notepad.exe") are resolved first,
    // so a Store-package resolution can use the package logo instead of a System32 stub.
    let mut path = path;
    if !path.contains('\\') && !path.contains('/') {
        if let Some(resolved) = resolve_executable_path(&path) {
            path = resolved;
        }
    }

    // Strategy 2: Shell-resolved app icons (Store/UWP/PWA packages) and executables
    // inside an MSIX package. Neither has a usable icon on disk; the shell resolves
    // the package logo through `shell:AppsFolder`.
    let aumid_opt = if is_aumid_path(&path) {
        Some(
            path.trim()
                .trim_start_matches("shell:AppsFolder\\")
                .to_string(),
        )
    } else {
        None
    };
    let packaged_exe = path.to_lowercase().contains("\\windowsapps\\");
    if aumid_opt.is_some() || packaged_exe {
        let path_owned = path.clone();
        let result = tauri::async_runtime::spawn_blocking(move || {
            let _ = unsafe {
                windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                )
            };
            let icon = match aumid_opt {
                Some(aumid) => icon_from_aumid(&aumid),
                None => packaged_exe_icon(&path_owned),
            };
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
            icon
        })
        .await
        .unwrap_or(None);

        if let Some(base64) = result {
            if let Ok(mut c) = cache.lock() {
                c.insert(cache_key.clone(), base64.clone());
            }
            schedule_icon_cache_save(app);
            return Ok(Some(base64));
        }
    }

    // Strategy 3: Extract icon from live window HWND
    if let Some(h) = hwnd {
        let path_owned = path.clone();
        let result = tauri::async_runtime::spawn_blocking(move || unsafe {
            use windows::Win32::System::Com::{
                CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED,
            };
            use windows::Win32::UI::WindowsAndMessaging::{
                GetClassLongPtrW, SendMessageTimeoutW, GCLP_HICON, ICON_BIG, SMTO_ABORTIFHUNG,
                WM_GETICON,
            };

            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

            // Browser-hosted PWAs (Store apps, installed web apps) only expose the
            // browser icon on the window itself; resolve the app identity from the
            // window's AppUserModelID (or the process command line as fallback).
            if is_browser_host_process(&path_owned) {
                if let Some(icon) = pwa_icon_for_window(HWND(h as *mut _), &path_owned) {
                    CoUninitialize();
                    return Some(icon);
                }
            }

            let h_hwnd = HWND(h as *mut _);

            let mut h_icon = windows::Win32::UI::WindowsAndMessaging::HICON(GetClassLongPtrW(
                h_hwnd, GCLP_HICON,
            )
                as *mut _);
            if h_icon.is_invalid() {
                h_icon = windows::Win32::UI::WindowsAndMessaging::HICON(GetClassLongPtrW(
                    h_hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GCL_HICON,
                )
                    as *mut _);
            }

            if h_icon.is_invalid() {
                let mut res = 0usize;
                let _ = SendMessageTimeoutW(
                    h_hwnd,
                    WM_GETICON,
                    windows::Win32::Foundation::WPARAM(ICON_BIG as usize),
                    windows::Win32::Foundation::LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    250,
                    Some(&mut res),
                );
                if res != 0 {
                    h_icon = windows::Win32::UI::WindowsAndMessaging::HICON(res as *mut _);
                }
            }

            let res = if !h_icon.is_invalid() {
                icon_to_base64(h_icon)
            } else {
                None
            };

            CoUninitialize();
            res
        })
        .await
        .unwrap_or(None);

        if let Some(base64) = result {
            if let Ok(mut c) = cache.lock() {
                c.insert(cache_key.clone(), base64.clone());
            }
            schedule_icon_cache_save(app);
            return Ok(Some(base64));
        }
    }

    // Strategy 4: Extract icon from file path
    let path_clone = path.clone();
    let ck_clone = cache_key.clone();
    let file_icon = tauri::async_runtime::spawn_blocking(move || unsafe {
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
        use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
        use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;

        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let result = {
            let ((actual_path, args), is_lnk) = if path_clone.to_lowercase().ends_with(".lnk") {
                (
                    resolve_shortcut(&path_clone).unwrap_or((path_clone.clone(), String::new())),
                    true,
                )
            } else {
                ((path_clone.clone(), String::new()), false)
            };

            // A shortcut can carry its own icon file (Firefox web apps, user edits).
            let mut icon_data = if is_lnk {
                get_shortcut_icon_location(&path_clone).and_then(|p| image_file_to_base64(&p))
            } else {
                None
            };

            // Chrome/Edge/Brave installed web apps keep the site icon in the browser profile.
            if icon_data.is_none() {
                if let Some(pwa_icon_path) = find_browser_pwa_icon(&actual_path, &args) {
                    icon_data = image_file_to_base64(&pwa_icon_path);
                }
            }

            // UWP shortcuts launch `explorer.exe shell:AppsFolder\<AUMID>`.
            if icon_data.is_none() {
                if let Some(aumid) = extract_arg(&args, "shell:AppsFolder\\") {
                    icon_data = icon_from_aumid(&aumid);
                }
            }

            if icon_data.is_none() {
                let mut shfi: SHFILEINFOW = std::mem::zeroed();
                let path_u16: Vec<u16> = actual_path
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let res = SHGetFileInfoW(
                    windows::core::PCWSTR(path_u16.as_ptr()),
                    Default::default(),
                    Some(&mut shfi),
                    std::mem::size_of::<SHFILEINFOW>() as u32,
                    SHGFI_ICON | SHGFI_LARGEICON,
                );

                if res != 0 && !shfi.hIcon.is_invalid() {
                    icon_data = icon_to_base64(shfi.hIcon);
                    let _ = DestroyIcon(shfi.hIcon);
                }
            }

            if let Some(ref base64) = icon_data {
                if let Ok(mut lock) = ICON_CACHE.get().unwrap().lock() {
                    lock.insert(ck_clone, base64.clone());
                }
            }
            icon_data
        };
        CoUninitialize();
        result
    })
    .await
    .map_err(|e| e.to_string())?;

    if file_icon.is_some() {
        schedule_icon_cache_save(app);
    }
    Ok(file_icon)
}

#[tauri::command]
pub fn hide_native_osd() {
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{
            FindWindowA, IsWindowVisible, ShowWindow, SW_HIDE,
        };
        let class1 = windows::core::PCSTR(c"NativeHWNDHost".as_ptr() as *const u8);
        if let Ok(hwnd) = FindWindowA(class1, windows::core::PCSTR::null()) {
            if IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

/// Set while the app itself is destroying the settings window, so the crash
/// watcher does not read that exit as a renderer failure and restart Bloom.
/// Holds the flag of the current Settings window. Each window gets its own flag,
/// so a late exit from an earlier window cannot read a newer window's state.
static SETTINGS_CLOSING: std::sync::Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> =
    std::sync::Mutex::new(None);

/// Serializes Settings opens. Only the open worker takes it. The main loop never
/// does, because the worker holds it while `build()` waits for the main loop.
static SETTINGS_OPEN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Settings is created on demand (`create: false` in tauri.conf.json), so its
/// renderer exists only while the window is open. Building a webview must not run
/// from a synchronous command or the main loop's event dispatch (see
/// `WebviewWindowBuilder::from_config`), so the open runs on a worker thread.
/// The single-instance waiter calls this from its own thread, and the tray calls
/// it from the main loop. Both get the same worker.
#[tauri::command]
pub fn open_settings_window(app: AppHandle) {
    tauri::async_runtime::spawn_blocking(move || show_settings_window(&app));
}

fn show_settings_window(app: &AppHandle) {
    let _open = SETTINGS_OPEN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // Teardown holds the window table; a queued open must not create a window then.
    if SHUTTING_DOWN.load(Ordering::Relaxed) {
        return;
    }
    if let Some(win) = app.get_webview_window("settings") {
        if !settings_closing() {
            // Decided on the main loop, where close sets the flag. A close queued
            // before this reveal leaves a window that is going away, so open a new one.
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                if settings_closing() {
                    open_settings_window(handle);
                } else {
                    reveal_settings_window(&win);
                }
            });
            return;
        }
        // Closed but not yet gone. The label frees when the event loop reports the
        // destroy, which can lag `destroy()`, so wait for it before building.
        let gone = wait_until_gone(
            || app.get_webview_window("settings").is_some(),
            std::time::Duration::from_secs(2),
        );
        if !gone {
            crate::diagnostics::record("settings_window", "previous window still closing");
            return;
        }
        if SHUTTING_DOWN.load(Ordering::Relaxed) {
            return;
        }
    }
    let Some(config) = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "settings")
    else {
        return;
    };
    // Published before the build, so a close that arrives once the page runs
    // always finds this window's flag.
    let closing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    *SETTINGS_CLOSING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(closing.clone());
    let built = tauri::WebviewWindowBuilder::from_config(app, config).and_then(|builder| {
        builder
            .on_page_load(|win, payload| {
                // Reveal after the first load so an empty window never flashes.
                let first_load = matches!(payload.event(), tauri::webview::PageLoadEvent::Finished)
                    && !win.is_visible().unwrap_or(true);
                if first_load {
                    reveal_settings_window(&win);
                }
            })
            .build()
    });
    let win = match built {
        Ok(win) => win,
        Err(err) => {
            crate::diagnostics::record("settings_window", &format!("create failed: {err}"));
            return;
        }
    };
    // A close that is not our own command (taskbar "Close window", WM_CLOSE)
    // is also intended, so mark it. The close itself is not prevented.
    win.on_window_event({
        let closing = closing.clone();
        move |event| {
            if matches!(event, tauri::WindowEvent::CloseRequested { .. }) {
                closing.store(true, Ordering::Relaxed);
            }
        }
    });
    #[cfg(target_os = "windows")]
    {
        let _ = window_vibrancy::apply_mica(&win, None);
    }
    crate::services::watch_window_processes(app, &win, Some(closing));
}

/// Polls `still_there` until it reports false or `timeout` passes. Returns whether
/// it cleared in time. Runs on the open worker, never on the main loop.
fn wait_until_gone(mut still_there: impl FnMut() -> bool, timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while still_there() {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    true
}

/// Flag of the Settings window built most recently, if any.
fn current_settings_closing() -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
    SETTINGS_CLOSING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

fn settings_closing() -> bool {
    current_settings_closing().is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn reveal_settings_window(win: &tauri::WebviewWindow) {
    // Privacy exclusion goes on before the first show. The window is created on
    // demand, so it can be revealed during a presentation-privacy session.
    if let Ok(hwnd) = win.hwnd() {
        crate::display_affinity::adopt_new_window(hwnd);
    }
    let _ = win.show();
    let _ = win.unminimize();
    let _ = win.set_focus();
    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{
                SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
            };
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// Closes Settings by destroying its window, which also ends its renderer.
/// Queued to the main thread: destroying a window inside its own IPC call is unsafe.
#[tauri::command]
pub fn close_settings_window(app: AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if SHUTTING_DOWN.load(Ordering::Relaxed) {
            return;
        }
        if let Some(win) = handle.get_webview_window("settings") {
            if let Some(closing) = current_settings_closing() {
                closing.store(true, Ordering::Relaxed);
            }
            let _ = win.destroy();
        }
    });
}

#[cfg(test)]
mod settings_window_tests {
    use super::wait_until_gone;
    use std::time::Duration;

    #[test]
    fn wait_returns_once_the_label_is_free() {
        let mut polls = 0;
        assert!(wait_until_gone(
            || {
                polls += 1;
                polls < 3
            },
            Duration::from_secs(5),
        ));
        assert_eq!(polls, 3);
    }

    #[test]
    fn wait_gives_up_at_the_deadline() {
        assert!(!wait_until_gone(|| true, Duration::from_millis(30)));
    }
}

/// Serializes lazy overlay creation: a volume key and the right-edge band can
/// demand the overlay at the same moment, and only one build may run.
static OVERLAY_OPEN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Builds the overlay on first demand (`create: false` in tauri.conf.json), so
/// boot spends no renderer on it. Call from a worker thread:
/// `WebviewWindowBuilder::from_config` must not run on the main loop.
pub fn ensure_overlay_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    if let Some(win) = app.get_webview_window("overlay") {
        return Some(win);
    }
    let _open = OVERLAY_OPEN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // Teardown holds the window table; a queued build must not create a window then.
    if SHUTTING_DOWN.load(Ordering::Relaxed) {
        return None;
    }
    // Another worker may have built it while this one waited for the lock.
    if let Some(win) = app.get_webview_window("overlay") {
        return Some(win);
    }
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "overlay")?;
    let page_handle = app.clone();
    let built = tauri::WebviewWindowBuilder::from_config(app, config).and_then(|builder| {
        builder
            // The event that demanded this overlay fired before its page could
            // listen; replay it once the page has loaded.
            .on_page_load(move |_, payload| {
                if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                    crate::services::replay_pending_osd(&page_handle);
                }
            })
            .build()
    });
    let win = match built {
        Ok(win) => win,
        Err(err) => {
            crate::diagnostics::record("overlay_window", &format!("create failed: {err}"));
            return None;
        }
    };
    // Layered from the start, like the notch (see set_click_through): the overlay
    // has a window region too. Position it before the demand path shows it.
    let _ = win.set_ignore_cursor_events(true);
    let overlay_handle = app.clone();
    win.on_window_event(move |e| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = e {
            api.prevent_close();
            let handle = overlay_handle.clone();
            std::thread::spawn(move || restore_taskbar_and_exit(&handle));
        }
    });
    crate::services::sync_overlays(app);
    Some(win)
}

#[tauri::command]
pub fn set_splash_fullscreen(app: AppHandle, fullscreen: bool) {
    crate::state::OVERLAY_IN_SPLASH.store(fullscreen, Ordering::Relaxed);
    if !fullscreen {
        if let Some(win) = app.get_webview_window("overlay") {
            let _ = win.hide();
        }
        crate::services::sync_overlays(&app);
        return;
    }
    // The splash is a real demand for the overlay: build it off the main loop.
    tauri::async_runtime::spawn_blocking(move || {
        let Some(win) = ensure_overlay_window(&app) else {
            return;
        };
        let _ = win.hide();
        if let Ok(Some(monitor)) = win.primary_monitor() {
            let size = monitor.size();
            let pos = monitor.position();
            let _ = win.set_position(tauri::PhysicalPosition::new(pos.x, pos.y));
            let _ = win.set_size(tauri::PhysicalSize::new(size.width, size.height));
        }
        let _ = win.show();
    });
}

#[tauri::command]
pub fn sync_overlay_position(app: AppHandle) {
    // Anything asking to position the overlay needs it: build on first demand.
    tauri::async_runtime::spawn_blocking(move || {
        ensure_overlay_window(&app);
        crate::services::sync_overlays(&app);
    });
}

#[tauri::command]
pub fn open_sound_settings() {
    unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Shell::ShellExecuteA;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let _ = ShellExecuteA(
            Some(HWND(std::ptr::null_mut())),
            windows::core::PCSTR(c"open".as_ptr() as *const u8),
            windows::core::PCSTR(c"ms-settings:sound".as_ptr() as *const u8),
            windows::core::PCSTR::null(),
            windows::core::PCSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

#[tauri::command]
pub async fn media_action(
    generation: String,
    op: String,
    position_ms: Option<i64>,
) -> Result<String, String> {
    let tab_op = ["mute", "unmute", "show"].contains(&op.as_str());
    // Tab and player generations are disjoint address spaces: each op family
    // only reaches its own kind, and a tab op never falls through to SMTC.
    if crate::media_bridge::tab_for_generation(&generation).is_some() {
        if !tab_op {
            return Err("Unsupported media action.".into());
        }
        return crate::media_bridge::connector_action(&generation, &op, None).await;
    }
    if tab_op {
        return Err("Unsupported media action.".into());
    }
    if !["playPause", "next", "previous", "seek"].contains(&op.as_str()) {
        return Err("Unsupported media action.".into());
    }
    if crate::media_bridge::target_for_generation(&generation).is_some() {
        return crate::media_bridge::connector_action(&generation, &op, position_ms).await;
    }
    if !crate::media_bridge::native_allowed(&generation) {
        return Err("Media changed. Try again.".into());
    }
    if op == "seek" && position_ms.is_none_or(|p| !(0..=31_536_000_000).contains(&p)) {
        return Err("Seeking is unavailable.".into());
    }
    COMMAND_SENDER
        .get()
        .ok_or("Media worker unavailable.")?
        .send(crate::types::SystemCommand::MediaTarget {
            generation,
            op,
            position_ms,
        })
        .map_err(|_| "Media worker unavailable.")?;
    Ok("dispatched".into())
}

#[tauri::command]
pub async fn media_lyrics_seek(
    generation: String,
    track_key: String,
    position_ms: i64,
) -> Result<String, String> {
    crate::media_bridge::lyrics_seek(&generation, &track_key, position_ms).await
}

/// One explicit online lyric lookup. Consent, the card, and its metadata are
/// read in Rust; the frontend sends only the card's address.
#[tauri::command]
pub async fn media_lyrics_fetch(
    app: AppHandle,
    generation: String,
    track_key: String,
) -> Result<crate::media_bridge::LyricsFetchResult, String> {
    Ok(crate::media_bridge::lyrics_fetch(&app, &generation, &track_key).await)
}

#[tauri::command]
pub fn set_volume(volume: f32) {
    if let Some(sender) = COMMAND_SENDER.get() {
        let _ = sender.send(crate::types::SystemCommand::SetVolume(volume));
    }
}

/// Full path of a running process, or `None` when it can't be opened.
pub(crate) unsafe fn process_image_path(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; 1024];
    let mut size = buf.len() as u32;
    let res = QueryFullProcessImageNameW(
        handle,
        PROCESS_NAME_WIN32,
        windows::core::PWSTR(buf.as_mut_ptr()),
        &mut size,
    );
    let _ = CloseHandle(handle);
    res.ok()?;
    Some(String::from_utf16_lossy(&buf[..size as usize]))
}

/// Friendly name for an executable: the shell's `FileDescription` from version
/// info ("Google Chrome"), falling back to the prettified file stem. Results are
/// cached by path because the mixer polls while it is open.
pub(crate) unsafe fn friendly_process_name(path: &str) -> String {
    let cache = PROCESS_NAME_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(name) = guard.get(path) {
            return name.clone();
        }
    }
    let name = friendly_process_name_uncached(path);
    if let Ok(mut guard) = cache.lock() {
        guard.insert(path.to_string(), name.clone());
    }
    name
}

unsafe fn friendly_process_name_uncached(path: &str) -> String {
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let filename = windows::core::PCWSTR(wide.as_ptr());

    'description: {
        let size = GetFileVersionInfoSizeW(filename, None);
        if size == 0 {
            break 'description;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(filename, None, size, data.as_mut_ptr() as *mut _).is_err() {
            break 'description;
        }

        // FileDescription lives under a language/codepage pair taken from the
        // translation table; the first entry is what Explorer shows.
        let mut trans_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut trans_len = 0u32;
        if !VerQueryValueW(
            data.as_ptr() as *const _,
            windows::core::w!("\\VarFileInfo\\Translation"),
            &mut trans_ptr,
            &mut trans_len,
        )
        .as_bool()
            || trans_len < 4
            || trans_ptr.is_null()
        {
            break 'description;
        }
        // Translation entries are (LANGID, codepage) u16 pairs. Require a full
        // four-byte pair, then read it byte-wise so the pointer can't be
        // dereferenced short or with an alignment assumption.
        let translation = std::slice::from_raw_parts(trans_ptr as *const u8, 4);
        let lang = u16::from_le_bytes([translation[0], translation[1]]);
        let codepage = u16::from_le_bytes([translation[2], translation[3]]);

        let query = format!("\\StringFileInfo\\{lang:04x}{codepage:04x}\\FileDescription");
        let query_wide: Vec<u16> = query.encode_utf16().chain(std::iter::once(0)).collect();
        let mut value_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut value_len = 0u32;
        if !VerQueryValueW(
            data.as_ptr() as *const _,
            windows::core::PCWSTR(query_wide.as_ptr()),
            &mut value_ptr,
            &mut value_len,
        )
        .as_bool()
            || value_len == 0
            || value_ptr.is_null()
        {
            break 'description;
        }

        let chars = std::slice::from_raw_parts(value_ptr as *const u16, value_len as usize);
        let description = String::from_utf16_lossy(chars)
            .trim_end_matches('\0')
            .trim()
            .to_string();
        if !description.is_empty() {
            return description;
        }
    }

    std::path::Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|stem| {
            let mut chars = stem.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => stem.to_string(),
            }
        })
        .unwrap_or_else(|| "Unknown app".to_string())
}

/// Calls `f` for every live audio session on every active render endpoint.
/// Initializes COM on the calling thread and balances it before returning.
unsafe fn for_each_audio_session<F: FnMut(&windows::Win32::Media::Audio::IAudioSessionControl2)>(
    mut f: F,
) -> Result<(), String> {
    use windows::Win32::Media::Audio::{
        eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
        DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    let com_initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
    let result = (|| -> Result<(), String> {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(
            &windows::Win32::Media::Audio::MMDeviceEnumerator,
            None,
            CLSCTX_ALL,
        )
        .map_err(|e| e.to_string())?;
        // Windows' volume mixer lists sessions per output device, and per-app
        // output routing (Windows 11) can put an app on a non-default device,
        // so scan every active render endpoint instead of only the default one.
        let devices = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .map_err(|e| e.to_string())?;
        let device_count = devices.GetCount().map_err(|e| e.to_string())?;
        for i in 0..device_count {
            let Ok(device) = devices.Item(i) else {
                continue;
            };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                continue;
            };
            let Ok(count) = sessions.GetCount() else {
                continue;
            };
            for j in 0..count {
                let Ok(control) = sessions.GetSession(j) else {
                    continue;
                };
                let Ok(control) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                f(&control);
            }
        }
        Ok(())
    })();
    if com_initialized {
        CoUninitialize();
    }
    result
}

/// Active windows with an audio session on the default output device,
/// de-duplicated by process and sorted with currently-playing apps first.
#[tauri::command]
pub async fn get_audio_sessions() -> Result<Vec<AudioSessionInfo>, String> {
    tauri::async_runtime::spawn_blocking(|| unsafe {
        use std::collections::HashSet;
        use windows::Win32::Media::Audio::{
            AudioSessionStateActive, AudioSessionStateExpired, ISimpleAudioVolume,
        };

        let own_pid = std::process::id();
        let mut seen: HashSet<u32> = HashSet::new();
        let mut found: Vec<(AudioSessionInfo, bool)> = Vec::new();

        for_each_audio_session(|control| {
            // Only S_OK marks the system-sounds session; S_FALSE is an ordinary app.
            if control.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK {
                return;
            }
            let Ok(pid) = control.GetProcessId() else {
                return;
            };
            if pid == 0 || pid == own_pid || !seen.insert(pid) {
                return;
            }
            let state = control.GetState().unwrap_or_default();
            if state == AudioSessionStateExpired {
                seen.remove(&pid);
                return;
            }
            let Ok(volume_ctl) = control.cast::<ISimpleAudioVolume>() else {
                return;
            };
            let process_path = process_image_path(pid);
            let name = match process_path.as_deref() {
                Some(path) => friendly_process_name(path),
                None => format!("Process {pid}"),
            };
            found.push((
                AudioSessionInfo {
                    pid,
                    name,
                    process_path,
                    volume: volume_ctl.GetMasterVolume().unwrap_or(1.0),
                    is_muted: volume_ctl.GetMute().map(|m| m.as_bool()).unwrap_or(false),
                },
                state == AudioSessionStateActive,
            ));
        })?;

        found.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase()))
        });
        Ok(found.into_iter().map(|(info, _)| info).collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn set_app_volume(pid: u32, volume: f32) -> Result<(), String> {
    let volume = volume.clamp(0.0, 1.0);
    tauri::async_runtime::spawn_blocking(move || unsafe {
        use windows::Win32::Media::Audio::ISimpleAudioVolume;

        for_each_audio_session(|control| {
            if control.GetProcessId().ok() != Some(pid) {
                return;
            }
            if let Ok(volume_ctl) = control.cast::<ISimpleAudioVolume>() {
                let _ = volume_ctl.SetMasterVolume(volume, std::ptr::null());
                if volume > 0.0 {
                    let _ = volume_ctl.SetMute(false, std::ptr::null());
                }
            }
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn set_app_mute(pid: u32, muted: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || unsafe {
        use windows::Win32::Media::Audio::ISimpleAudioVolume;

        for_each_audio_session(|control| {
            if control.GetProcessId().ok() != Some(pid) {
                return;
            }
            if let Ok(volume_ctl) = control.cast::<ISimpleAudioVolume>() {
                let _ = volume_ctl.SetMute(muted, std::ptr::null());
            }
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Reports the on-screen bounds of the expanded mixer panel (overlay CSS px)
/// so the mouse hook keeps forwarding cursor events while it is open.
#[tauri::command]
pub fn set_volume_mixer_rect(app: AppHandle, x: f64, y: f64, width: f64, height: f64) {
    if let Ok(mut rect) = VOLUME_MIXER_RECT.lock() {
        *rect = Some((x, y, width, height));
    }
    // The mixer renders inside the overlay: opening it demands the window.
    tauri::async_runtime::spawn_blocking(move || {
        let _ = ensure_overlay_window(&app);
    });
}

#[tauri::command]
pub fn clear_volume_mixer_rect() {
    if let Ok(mut rect) = VOLUME_MIXER_RECT.lock() {
        *rect = None;
    }
}

/// Unregisters the notch AppBar so Windows gives their work area back.
pub fn release_appbars(handle: &AppHandle) {
    if let Some(w) = handle.get_webview_window("main") {
        if let Ok(hwnd) = w.hwnd() {
            unregister_appbar_native(hwnd);
        }
    }

    MAIN_APPBAR_REGISTERED.store(false, Ordering::Relaxed);
}

/// Restore the native taskbar, unregister Bloom's appbars, and exit gracefully.
/// Shared by the tray menu, the in-app Quit button, and the window CloseRequested
/// handlers so that any shutdown path (including Task Manager's WM_CLOSE) behaves
/// identically.
pub fn restore_taskbar_and_exit(handle: &AppHandle) {
    crate::diagnostics::record("shutdown", "restoring taskbar and releasing AppBars");
    SHUTTING_DOWN.store(true, Ordering::Relaxed);
    release_appbars(handle);
    set_taskbar_visibility(true, true);
    NATIVE_TASKBAR_HIDDEN.store(false, Ordering::Relaxed);
    crate::services::set_native_osd_suppressed(false);
    // Destroy all webview windows before exiting so Chromium's UnregisterClass for
    // Chrome_WidgetWin_0 finds no open windows (avoids the harmless Error=1412 log).
    for (_, w) in handle.webview_windows() {
        let _ = w.destroy();
    }
    handle.exit(0);
}

#[tauri::command]
pub async fn quit_bloom(handle: AppHandle) {
    restore_taskbar_and_exit(&handle);
}

#[tauri::command]
pub async fn restart_bloom(handle: AppHandle) {
    crate::diagnostics::record("restart", "restoring taskbar and releasing AppBars");
    SHUTTING_DOWN.store(true, Ordering::Relaxed);
    release_appbars(&handle);
    if let Some(w) = handle.get_webview_window("settings") {
        let _ = w.destroy();
    }
    set_taskbar_visibility(true, true);
    NATIVE_TASKBAR_HIDDEN.store(false, Ordering::Relaxed);
    crate::services::set_native_osd_suppressed(false);
    close_single_instance_handles();
    handle.restart();
}

fn re_register_appbars(app: &AppHandle, _settings: &HashMap<String, serde_json::Value>) {
    // Reconcile the notch from the live mode: a scale change alters the
    // reserved strip height, and peek/smart must never hold a reservation.
    crate::services::reconcile_main_appbar(app);
}

#[tauri::command]
pub fn save_setting(app: AppHandle, key: String, value: serde_json::Value) -> Result<(), String> {
    let path = app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("settings.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let settings = crate::utils::save_setting_file(&path, key.clone(), value)?;

    // Broadcast so all windows sync — emit the key as-is (bloom-prefixed)
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({ "key": &key, "value": &settings[&key] }),
    );

    // The helper owns the reads, so hiding an agent has to reach it too, not
    // just the frontend's painting.
    if key == crate::quota_helper::HIDDEN_AGENTS_KEY {
        let _ = crate::quota_helper::sync_hidden_agents();
    }

    if key == "bloom-scale" {
        re_register_appbars(&app, &settings);
    }
    Ok(())
}

#[tauri::command]
pub fn load_settings(app: AppHandle) -> Result<HashMap<String, serde_json::Value>, String> {
    let path = match app.path().app_config_dir() {
        Ok(p) => p.join("settings.json"),
        Err(_) => return Ok(HashMap::new()),
    };
    crate::utils::read_settings_file(&path)
}

/// Whether settings.json exists and parses, which load_settings can't tell
/// apart from a missing file since both load as an empty map.
#[tauri::command]
pub fn settings_file_readable(app: AppHandle) -> bool {
    app.path().app_config_dir().ok().is_some_and(|dir| {
        let path = dir.join("settings.json");
        path.exists() && crate::utils::read_settings_file(&path).is_ok()
    })
}

/// Live volume and mute state of the default render endpoint. The system worker
/// only emits `volume-change` when the value differs from its last poll, and its
/// first poll happens before the overlay webview can register listeners, so HUDs
/// must seed themselves with this instead of a cached default.
#[tauri::command]
pub async fn get_volume_state() -> Result<VolumeChangeEvent, String> {
    tauri::async_runtime::spawn_blocking(|| unsafe {
        use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
        use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator};
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
        };

        let com_initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let result = (|| -> Result<VolumeChangeEvent, String> {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(
                &windows::Win32::Media::Audio::MMDeviceEnumerator,
                None,
                CLSCTX_ALL,
            )
            .map_err(|e| e.to_string())?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| e.to_string())?;
            let endpoint: IAudioEndpointVolume = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| e.to_string())?;
            let volume = endpoint
                .GetMasterVolumeLevelScalar()
                .map_err(|e| e.to_string())?;
            let is_muted = endpoint.GetMute().map(|m| m.as_bool()).unwrap_or(false);
            CURRENT_VOLUME.store((volume * 100.0) as u32, Ordering::Relaxed);
            Ok(VolumeChangeEvent { volume, is_muted })
        })();
        if com_initialized {
            CoUninitialize();
        }
        result
    })
    .await
    .map_err(|e| e.to_string())?
}

// Settings openers — use ShellExecuteA directly instead of spawning powershell

#[tauri::command]
pub fn set_brightness(app: AppHandle, brightness: u32) {
    let val = brightness.min(100);
    crate::state::CURRENT_BRIGHTNESS.store(val, Ordering::Relaxed);
    crate::state::LAST_BRIGHTNESS_CHANGE.store(crate::utils::get_now_ms(), Ordering::Relaxed);
    let _ = app.emit(
        "brightness-change",
        BrightnessChangeEvent { brightness: val },
    );
    if let Some(tx) = crate::state::BRIGHTNESS_SENDER.get() {
        let _ = tx.send(val);
    }
}

// --- System metrics for status widgets ---

#[tauri::command]
pub fn get_cpu_usage() -> Result<u32, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST_IDLE: AtomicU64 = AtomicU64::new(0);
    static LAST_KERNEL: AtomicU64 = AtomicU64::new(0);
    static LAST_USER: AtomicU64 = AtomicU64::new(0);

    unsafe {
        let mut idle = windows::Win32::Foundation::FILETIME::default();
        let mut kernel = windows::Win32::Foundation::FILETIME::default();
        let mut user = windows::Win32::Foundation::FILETIME::default();
        windows::Win32::System::Threading::GetSystemTimes(
            Some(&mut idle),
            Some(&mut kernel),
            Some(&mut user),
        )
        .map_err(|e| format!("GetSystemTimes failed: {e}"))?;

        let idle_u64 = (idle.dwHighDateTime as u64) << 32 | idle.dwLowDateTime as u64;
        let kernel_u64 = (kernel.dwHighDateTime as u64) << 32 | kernel.dwLowDateTime as u64;
        let user_u64 = (user.dwHighDateTime as u64) << 32 | user.dwLowDateTime as u64;

        let prev_idle = LAST_IDLE.swap(idle_u64, Ordering::Relaxed);
        let prev_kernel = LAST_KERNEL.swap(kernel_u64, Ordering::Relaxed);
        let prev_user = LAST_USER.swap(user_u64, Ordering::Relaxed);

        let idle_delta = idle_u64.saturating_sub(prev_idle);
        let kernel_delta = kernel_u64.saturating_sub(prev_kernel);
        let user_delta = user_u64.saturating_sub(prev_user);
        let total = kernel_delta + user_delta;

        if total == 0 {
            return Ok(0);
        }
        let usage = ((total - idle_delta) * 100) / total;
        Ok(usage as u32)
    }
}

#[tauri::command]
pub fn get_disk_space() -> Result<u64, String> {
    unsafe {
        let mut free_bytes = 0u64;
        let mut total_bytes = 0u64;
        let mut total_free = 0u64;
        windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            windows::core::w!("C:\\"),
            Some(&mut free_bytes),
            Some(&mut total_bytes),
            Some(&mut total_free),
        )
        .map_err(|e| format!("GetDiskFreeSpaceEx failed: {e}"))?;
        Ok(free_bytes / (1024 * 1024 * 1024))
    }
}

#[tauri::command]
pub fn get_network_speed() -> Result<(u64, u64), String> {
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;
    static LAST_SAMPLE: OnceLock<Mutex<Option<(Instant, u64, u64)>>> = OnceLock::new();

    let (mut total_in, mut total_out) = (0u64, 0u64);
    unsafe {
        // GetIfTable2 allocates the table and writes its address here.
        let mut out = std::mem::MaybeUninit::<
            *mut windows::Win32::NetworkManagement::IpHelper::MIB_IF_TABLE2,
        >::uninit();
        let ret = windows::Win32::NetworkManagement::IpHelper::GetIfTable2(out.as_mut_ptr());
        if !ret.is_ok() {
            return Err(format!("GetIfTable2 failed: {ret:?}"));
        }
        let Some(table) = std::ptr::NonNull::new(out.assume_init()) else {
            return Err("GetIfTable2 returned no table".to_string());
        };
        let table_ptr = table.as_ptr();
        // `Table` is declared with one element but holds `NumEntries` rows, so
        // read them through a pointer to the whole allocation, not the array.
        let rows = std::slice::from_raw_parts(
            std::ptr::addr_of!((*table_ptr).Table)
                .cast::<windows::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2>(),
            table.as_ref().NumEntries as usize,
        );
        for row in rows {
            total_in = total_in.saturating_add(row.InOctets);
            total_out = total_out.saturating_add(row.OutOctets);
        }
        windows::Win32::NetworkManagement::IpHelper::FreeMibTable(table_ptr as *const _);
    }

    let now = Instant::now();
    let mut last = LAST_SAMPLE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|e| e.to_string())?;
    let speed = if let Some((previous, sent, recv)) = *last {
        let elapsed_ms = now.duration_since(previous).as_millis().max(1);
        let rate = |current: u64, previous: u64| {
            ((current.saturating_sub(previous) as u128 * 1000) / elapsed_ms).min(u64::MAX as u128)
                as u64
        };
        (rate(total_out, sent), rate(total_in, recv))
    } else {
        (0, 0)
    };
    *last = Some((now, total_out, total_in));
    Ok(speed)
}

pub fn get_windows_accent_color() -> Option<String> {
    unsafe {
        use windows::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ, REG_BINARY,
            REG_DWORD,
        };

        // 1. Try reading AccentPalette from Explorer\Accent for the true system accent color
        let subkey =
            windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent");
        let mut hkey = windows::Win32::System::Registry::HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, Some(0), KEY_READ, &mut hkey).is_ok() {
            let mut value_type = REG_BINARY;
            let mut palette = [0u8; 32];
            let mut value_size = 32u32;
            let val_name = windows::core::w!("AccentPalette");
            if RegQueryValueExW(
                hkey,
                val_name,
                None,
                Some(&mut value_type),
                Some(palette.as_mut_ptr()),
                Some(&mut value_size),
            )
            .is_ok()
            {
                let _ = RegCloseKey(hkey);
                if value_size >= 15 {
                    // bytes 12, 13, 14 are R, G, B of the active accent color
                    let r = palette[12];
                    let g = palette[13];
                    let b = palette[14];
                    return Some(format!("#{:02x}{:02x}{:02x}", r, g, b));
                }
            } else {
                let _ = RegCloseKey(hkey);
            }
        }

        // 2. Fallback to DWM\AccentColor
        let subkey = windows::core::w!("Software\\Microsoft\\Windows\\DWM");
        let mut hkey = windows::Win32::System::Registry::HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, Some(0), KEY_READ, &mut hkey).is_ok() {
            let mut value_type = REG_DWORD;
            let mut color_val = 0u32;
            let mut value_size = std::mem::size_of::<u32>() as u32;
            let val_name = windows::core::w!("AccentColor");
            if RegQueryValueExW(
                hkey,
                val_name,
                None,
                Some(&mut value_type),
                Some(&mut color_val as *mut u32 as *mut u8),
                Some(&mut value_size),
            )
            .is_ok()
            {
                let _ = RegCloseKey(hkey);
                // color_val is AABBGGRR (ABGR format)
                let r = (color_val & 0xff) as u8;
                let g = ((color_val >> 8) & 0xff) as u8;
                let b = ((color_val >> 16) & 0xff) as u8;
                return Some(format!("#{:02x}{:02x}{:02x}", r, g, b));
            }
            let _ = RegCloseKey(hkey);
        }
    }
    None
}

#[tauri::command]
pub fn get_system_accent_color() -> Result<String, String> {
    // Try reading registry first for exact Windows accent color
    if let Some(color) = get_windows_accent_color() {
        return Ok(color);
    }

    // Fallback to DwmGetColorizationColor
    unsafe {
        let mut color = 0u32;
        let mut opaque = windows::core::BOOL(0);
        if windows::Win32::Graphics::Dwm::DwmGetColorizationColor(&mut color, &mut opaque).is_ok() {
            let r = ((color >> 16) & 0xff) as u8;
            let g = ((color >> 8) & 0xff) as u8;
            let b = (color & 0xff) as u8;
            let hex = format!("#{:02x}{:02x}{:02x}", r, g, b);
            Ok(hex)
        } else {
            Err("Failed to query colorization color".into())
        }
    }
}

/// Export and import both pick their file in a native dialog opened from
/// Rust, so the path a webview can influence never reaches the filesystem
/// commands. A script injection in any Bloom window would otherwise turn
/// these into arbitrary file read/write as the user.
#[tauri::command]
pub async fn export_settings_to_file(
    app: AppHandle,
    window: Window,
) -> Result<Option<String>, String> {
    if window.label() != "settings" {
        return Err("Settings export is only available from the Settings window".into());
    }
    let source = app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("settings.json");
    if !source.exists() {
        return Err("No settings file found".into());
    }
    let content = std::fs::read_to_string(&source).map_err(|e| e.to_string())?;
    // Validate it's valid JSON before offering it for export.
    crate::utils::read_settings_file(&source)?;

    let picked = tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_dialog::DialogExt;
        app.dialog()
            .file()
            .set_parent(&window)
            .set_title("Export Bloom Settings")
            .set_file_name("bloom-settings.json")
            .add_filter("JSON", &["json"])
            .blocking_save_file()
    })
    .await
    .map_err(|e| e.to_string())?;

    let Some(file_path) = picked else {
        return Ok(None);
    };
    let path = file_path.into_path().map_err(|e| e.to_string())?;
    std::fs::write(&path, content).map_err(|e| format!("Failed to write file: {}", e))?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

#[tauri::command]
pub async fn import_settings_from_file(
    app: AppHandle,
    window: Window,
) -> Result<Option<String>, String> {
    if window.label() != "settings" {
        return Err("Settings import is only available from the Settings window".into());
    }
    let picked = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || {
            use tauri_plugin_dialog::DialogExt;
            app.dialog()
                .file()
                .set_parent(&window)
                .set_title("Import Bloom Settings")
                .add_filter("JSON", &["json"])
                .blocking_pick_file()
        }
    })
    .await
    .map_err(|e| e.to_string())?;

    let Some(file_path) = picked else {
        return Ok(None);
    };
    let path = file_path.into_path().map_err(|e| e.to_string())?;
    let file = std::fs::File::open(&path).map_err(|e| format!("Failed to open file: {}", e))?;
    let size = file
        .metadata()
        .map_err(|e| format!("Failed to inspect file: {}", e))?
        .len();
    if size > MAX_SETTINGS_IMPORT_BYTES {
        return Err("Settings file exceeds the 1 MiB import limit".into());
    }
    let content = read_settings_import(file)?;
    apply_imported_settings(&app, &content)?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

const MAX_SETTINGS_IMPORT_BYTES: u64 = 1024 * 1024;

fn read_settings_import(reader: impl std::io::Read) -> Result<String, String> {
    use std::io::Read;

    // Bound the read as well as checking metadata, in case the file grows.
    let mut bytes = Vec::new();
    reader
        .take(MAX_SETTINGS_IMPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read file: {}", e))?;
    if bytes.len() as u64 > MAX_SETTINGS_IMPORT_BYTES {
        return Err("Settings file exceeds the 1 MiB import limit".into());
    }
    String::from_utf8(bytes).map_err(|e| format!("Settings file is not valid UTF-8: {}", e))
}

fn apply_imported_settings(app: &AppHandle, settings: &str) -> Result<(), String> {
    let imported: HashMap<String, serde_json::Value> =
        serde_json::from_str(settings.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("Invalid JSON: {}", e))?;

    let path = app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("settings.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let _guard = SETTINGS_FILE_LOCK.lock().map_err(|e| e.to_string())?;
    let previous = crate::utils::read_settings_file(&path)?;
    crate::utils::write_settings_file(&path, &imported)?;
    crate::utils::replace_settings_cache(imported.clone());
    drop(_guard);

    if previous.get(crate::quota_helper::HIDDEN_AGENTS_KEY)
        != imported.get(crate::quota_helper::HIDDEN_AGENTS_KEY)
    {
        let _ = crate::quota_helper::sync_hidden_agents();
    }

    // Broadcast changes for every imported key so all windows re-sync
    for (key, value) in &imported {
        let _ = app.emit(
            "settings-changed",
            serde_json::json!({ "key": key, "value": value }),
        );
    }

    // Keys the imported file doesn't have must leave each window's localStorage
    // mirror too, or they come back from it on the next start. Same sentinels
    // as reset_settings are kept.
    let keep = ["bloom-first-run", "bloom-app-version"];
    for key in previous.keys().filter(|key| {
        key.starts_with("bloom-") && !keep.contains(&key.as_str()) && !imported.contains_key(*key)
    }) {
        let _ = app.emit(
            "settings-external-changed",
            serde_json::json!({ "key": key, "value": null }),
        );
    }

    if imported.contains_key("bloom-scale") {
        re_register_appbars(app, &imported);
    }

    Ok(())
}

#[tauri::command]
pub fn reset_settings(app: AppHandle) -> Result<(), String> {
    let path = app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("settings.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    // Keep non-Bloom keys (the file is user-editable) and the first-run/version
    // sentinels (lifecycle markers, not preferences — keeping them avoids
    // replaying the splash after a reset). Everything else falls back to
    // defaults in both the backend and the frontends.
    let keep = ["bloom-first-run", "bloom-app-version"];
    let _guard = SETTINGS_FILE_LOCK.lock().map_err(|e| e.to_string())?;
    let mut settings = crate::utils::read_settings_file(&path)?;
    let removed: Vec<String> = settings
        .keys()
        .filter(|key| key.starts_with("bloom-") && !keep.contains(&key.as_str()))
        .cloned()
        .collect();
    for key in &removed {
        settings.remove(key);
    }

    crate::utils::write_settings_file(&path, &settings)?;
    crate::utils::replace_settings_cache(settings);
    drop(_guard);

    // Mirror the external-edit watcher so every open window drops the removed
    // keys from localStorage. The caller restarts Bloom right after, but this
    // keeps the reset correct even if a window lingers.
    for key in removed {
        if key == crate::quota_helper::HIDDEN_AGENTS_KEY {
            let _ = crate::quota_helper::sync_hidden_agents();
        }
        let _ = app.emit(
            "settings-external-changed",
            serde_json::json!({ "key": key, "value": null }),
        );
    }
    Ok(())
}

/// The latest host surface (MyFinder / taskbar / standalone) in the fixed
/// frontend shape; the same payload `host-surface-changed` emits.
#[tauri::command]
pub fn get_host_surface() -> crate::taskbar::HostSurface {
    crate::taskbar::current()
}

pub fn setup_settings_watcher(app: AppHandle) {
    use tauri::Manager;

    let config_dir = match app.path().app_config_dir() {
        Ok(p) => p,
        Err(_) => return,
    };
    let settings_path = config_dir.join("settings.json");

    // Initialize SETTINGS_CACHE if not yet set (backup for race with init_settings_cache)
    let _ = crate::state::SETTINGS_CACHE.set(std::sync::Mutex::new(HashMap::new()));

    std::thread::spawn(move || {
        use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY,
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, OPEN_EXISTING,
        };
        use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
        use windows::Win32::System::IO::OVERLAPPED;

        unsafe {
            let dir_path: Vec<u16> = config_dir
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            let dir_handle = match CreateFileW(
                windows::core::PCWSTR(dir_path.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                windows::Win32::Storage::FileSystem::FILE_SHARE_READ
                    | windows::Win32::Storage::FileSystem::FILE_SHARE_WRITE
                    | windows::Win32::Storage::FileSystem::FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            ) {
                Ok(h) if h != INVALID_HANDLE_VALUE => h,
                _ => return,
            };

            let h_event = match CreateEventW(None, false, false, None) {
                Ok(e) => e,
                Err(_) => {
                    let _ = CloseHandle(dir_handle);
                    return;
                }
            };

            let mut notify_buffer = [0u8; 4096];
            let mut bytes_returned = 0u32;
            let mut overlapped = OVERLAPPED {
                hEvent: h_event,
                ..Default::default()
            };

            loop {
                let success = ReadDirectoryChangesW(
                    dir_handle,
                    notify_buffer.as_mut_ptr() as *mut _,
                    notify_buffer.len() as u32,
                    false,
                    FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME,
                    Some(&mut bytes_returned),
                    Some(&mut overlapped),
                    None,
                );

                if success.is_err() {
                    break;
                }

                WaitForSingleObject(h_event, INFINITE);

                std::thread::sleep(std::time::Duration::from_millis(200));

                // Keep the file read and cache comparison in the same
                // transaction as writes from the four webviews. Otherwise a
                // delayed watcher read can roll the cache back after a save.
                let changes = {
                    let Ok(_file_guard) = SETTINGS_FILE_LOCK.lock() else {
                        continue;
                    };
                    crate::utils::read_settings_file(&settings_path)
                        .ok()
                        .map(|new_settings| {
                            let mut cache = crate::state::SETTINGS_CACHE
                                .get_or_init(|| std::sync::Mutex::new(HashMap::new()))
                                .lock()
                                .unwrap();

                            let mut changed = Vec::new();
                            for (key, value) in &new_settings {
                                if cache.get(key) != Some(value) {
                                    changed.push((key.clone(), value.clone()));
                                }
                            }

                            let removed: Vec<String> = cache
                                .keys()
                                .filter(|k| !new_settings.contains_key(*k))
                                .cloned()
                                .collect();

                            *cache = new_settings.clone();
                            (changed, removed)
                        })
                };
                if let Some((changed, removed)) = changes {
                    // Both file and cache locks are released before emitting.
                    for (key, value) in &changed {
                        if key == crate::quota_helper::HIDDEN_AGENTS_KEY {
                            let _ = crate::quota_helper::sync_hidden_agents();
                        }
                        let _ = app.emit(
                            "settings-external-changed",
                            serde_json::json!({ "key": key, "value": value }),
                        );
                    }
                    for key in removed {
                        if key == crate::quota_helper::HIDDEN_AGENTS_KEY {
                            let _ = crate::quota_helper::sync_hidden_agents();
                        }
                        let _ = app.emit(
                            "settings-external-changed",
                            serde_json::json!({ "key": key, "value": null }),
                        );
                    }
                }
            }

            let _ = CloseHandle(h_event);
            let _ = CloseHandle(dir_handle);
        }
    });
}

#[cfg(test)]
mod settings_import_tests {
    use super::{read_settings_import, MAX_SETTINGS_IMPORT_BYTES};
    use std::io::{Cursor, Read};

    #[test]
    fn accepts_utf8_settings_at_the_size_limit() {
        let mut content = String::from("{\"bloom-weather-city\":\"Montréal\"}");
        content.extend(std::iter::repeat_n(
            ' ',
            MAX_SETTINGS_IMPORT_BYTES as usize - content.len(),
        ));
        assert_eq!(read_settings_import(content.as_bytes()).unwrap(), content);
    }

    #[test]
    fn rejects_oversized_input_without_reading_the_rest() {
        let mut reader = Cursor::new(vec![b' '; MAX_SETTINGS_IMPORT_BYTES as usize + 100]);
        let error = read_settings_import(&mut reader).unwrap_err();
        assert!(error.contains("1 MiB"));
        assert_eq!(reader.position(), MAX_SETTINGS_IMPORT_BYTES + 1);
    }

    #[test]
    fn rejects_invalid_utf8_and_read_errors() {
        assert!(read_settings_import(&[0xff][..])
            .unwrap_err()
            .contains("UTF-8"));
        struct FailedReader;
        impl Read for FailedReader {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("read failed"))
            }
        }
        assert!(read_settings_import(FailedReader)
            .unwrap_err()
            .contains("read failed"));
    }
}

#[cfg(test)]
mod pwa_icon_tests {
    use super::*;

    #[test]
    fn aumid_detection() {
        assert!(is_aumid_path("4DF9E0F8.Netflix_mcm4njqhnhss8!Netflix.App"));
        assert!(is_aumid_path("Microsoft.VisualStudioCode"));
        assert!(is_aumid_path(
            "shell:AppsFolder\\4DF9E0F8.Netflix_mcm4njqhnhss8!Netflix.App"
        ));
        assert!(!is_aumid_path("C:\\Windows\\explorer.exe"));
        assert!(!is_aumid_path("msedge.exe"));
        assert!(!is_aumid_path(""));
    }

    #[test]
    fn command_line_arg_parsing() {
        let args = "--profile-directory=\"Profile 1\" --app-id=abcdef --ip-aumid=Package_Pub!App";
        assert_eq!(extract_arg(args, "--app-id="), Some("abcdef".into()));
        assert_eq!(
            extract_arg(args, "--profile-directory="),
            Some("Profile 1".into())
        );
        assert_eq!(
            extract_arg(args, "--ip-aumid="),
            Some("Package_Pub!App".into())
        );
        assert_eq!(extract_arg(args, "--missing="), None);
        assert_eq!(
            extract_arg(
                "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
                "shell:AppsFolder\\"
            ),
            Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into())
        );
    }

    #[test]
    fn package_family_from_paths() {
        assert_eq!(
            package_family_from_windows_apps_path("C:\\Program Files\\WindowsApps\\5319275A.WhatsAppDesktop_2.2634.101.0_x64__cv1g1gvanyjgm\\WhatsApp.Root.exe").as_deref(),
            Some("5319275A.WhatsAppDesktop_cv1g1gvanyjgm")
        );
        assert_eq!(
            package_family_from_windows_apps_path("C:\\Windows\\explorer.exe"),
            None
        );
        assert_eq!(
            package_family_from_windows_apps_path("C:\\Program Files\\App\\app.exe"),
            None
        );
    }

    #[test]
    fn browser_web_app_ids_from_aumids() {
        assert_eq!(
            browser_web_app_id_from_aumid("Chrome.edhbnieanoeijlkpgkminebadpibapgm").as_deref(),
            Some("edhbnieanoeijlkpgkminebadpibapgm")
        );
        assert_eq!(
            browser_web_app_id_from_aumid("Chrome._crx_edhbnieanoeijlkpgkminebadpibapgm")
                .as_deref(),
            Some("edhbnieanoeijlkpgkminebadpibapgm")
        );
        assert_eq!(
            browser_web_app_id_from_aumid("4DF9E0F8.Netflix_mcm4njqhnhss8!Netflix.App"),
            None
        );
        assert_eq!(browser_web_app_id_from_aumid("MSEdge"), None);
    }

    #[test]
    fn browser_pwa_aumid_detection() {
        assert!(is_browser_pwa_aumid(
            "Chrome.edhbnieanoeijlkpgkminebadpibapgm"
        ));
        assert!(is_browser_pwa_aumid(
            "Brave._crx_edhbnieanoeijlkpgkminebadpibapgm"
        ));
        assert!(is_browser_pwa_aumid(
            "Brave._crx_agimnkijcamfeangaknmldooml"
        ));
        assert!(is_browser_pwa_aumid(
            "4DF9E0F8.Netflix_mcm4njqhnhss8!Netflix.App"
        ));
        assert!(!is_browser_pwa_aumid("MSEdge"));
        assert!(!is_browser_pwa_aumid("Chrome"));
        assert!(!is_browser_pwa_aumid("Brave"));
    }

    #[test]
    fn image_size_scoring_prefers_larger_dimensions() {
        use std::path::Path;
        assert!(
            image_size_score(Path::new("C:\\x\\Icons\\256.png"))
                > image_size_score(Path::new("C:\\x\\Icons\\64.png"))
        );
        assert!(
            image_size_score(Path::new("C:\\x\\512x512.png"))
                > image_size_score(Path::new("C:\\x\\192x192.png"))
        );
        assert_eq!(image_size_score(Path::new("C:\\x\\icon.png")), 0);
    }
}

static EPHEMERAL_PROMPTER_NOTES: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
const MAX_PROMPTER_BYTES: usize = 256 * 1024;

#[tauri::command]
pub fn get_prompter_notes() -> String {
    EPHEMERAL_PROMPTER_NOTES
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

#[tauri::command]
pub fn set_prompter_notes(app: AppHandle, text: String) -> Result<(), String> {
    let trimmed = if text.len() > MAX_PROMPTER_BYTES {
        let mut end = MAX_PROMPTER_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text[..end].to_string()
    } else {
        text
    };
    if let Ok(mut guard) = EPHEMERAL_PROMPTER_NOTES.lock() {
        *guard = trimmed.clone();
    }
    let _ = app.emit("prompter-notes-updated", trimmed);
    Ok(())
}

#[tauri::command]
pub fn clear_prompter_notes(app: AppHandle) -> Result<(), String> {
    if let Ok(mut guard) = EPHEMERAL_PROMPTER_NOTES.lock() {
        guard.clear();
    }
    let _ = app.emit("prompter-notes-updated", String::new());
    Ok(())
}

#[tauri::command]
pub async fn load_prompter_file(app: AppHandle, path: String) -> Result<String, String> {
    use std::io::Read;
    let p = std::path::PathBuf::from(&path);
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext != "txt" && ext != "md" {
        return Err("Only .txt or .md script files are supported".into());
    }
    let meta = std::fs::metadata(&p).map_err(|e| format!("Cannot read script file: {e}"))?;
    if meta.len() > MAX_PROMPTER_BYTES as u64 {
        return Err("Script file exceeds 256 KiB limit".into());
    }
    let f = std::fs::File::open(&p).map_err(|e| format!("Cannot open script file: {e}"))?;
    let mut buf = Vec::with_capacity(meta.len() as usize);
    f.take((MAX_PROMPTER_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed reading script file: {e}"))?;
    if buf.len() > MAX_PROMPTER_BYTES {
        return Err("Script file exceeds 256 KiB limit".into());
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    set_prompter_notes(app, text.clone())?;
    Ok(text)
}
