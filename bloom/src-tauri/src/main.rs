#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backup_retention;
mod commands;
mod diagnostics;
mod display_affinity;
mod fullscreen;
mod media_artwork;
mod media_bridge;
mod media_queue;
mod myfinder;
mod pet_bridge;
mod quota_helper;
mod services;
mod shelf;
mod shelf_preview;
mod state;
mod taskbar;
mod types;
mod utils;
mod window_region;

use std::sync::atomic::Ordering;
use tauri::webview::{PermissionKind, PermissionResponse};
use tauri::Manager;
use windows::core::BOOL;
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT};

use crate::commands::*;
use crate::services::*;
use crate::state::*;
use crate::utils::*;

unsafe extern "system" fn ctrl_handler(ctrl_type: u32) -> BOOL {
    if ctrl_type == CTRL_C_EVENT || ctrl_type == CTRL_BREAK_EVENT || ctrl_type == CTRL_CLOSE_EVENT {
        set_taskbar_visibility(true, true);
        NATIVE_TASKBAR_HIDDEN.store(false, Ordering::Relaxed);
        set_native_osd_suppressed(false);
    }
    BOOL(0)
}

/// Waits on the second-instance event and runs `on_signal` for each launch.
pub(crate) fn spawn_single_instance_watcher<F>(mut on_signal: F)
where
    F: FnMut() + Send + 'static,
{
    let Some(&h_event) = SINGLE_INSTANCE_EVENT_HANDLE.get() else {
        return;
    };
    if h_event == 0 {
        return;
    }
    std::thread::spawn(move || {
        use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
        let h_event = HANDLE(h_event as *mut _);
        loop {
            if unsafe { WaitForSingleObject(h_event, INFINITE) } == WAIT_OBJECT_0 {
                on_signal();
            }
        }
    });
}

/// Whether a webview may navigate to `url`. Only the bundled app and the
/// debug dev server are reachable; remote pages and local files are refused.
fn is_allowed_webview_url(url: &tauri::Url) -> bool {
    if url.as_str() == "about:blank" {
        return true;
    }
    if url.scheme() == "tauri" {
        return true;
    }
    if matches!(url.scheme(), "http" | "https") && url.host_str() == Some("tauri.localhost") {
        return true;
    }
    #[cfg(debug_assertions)]
    if url.scheme() == "http"
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1"))
        && url.port() == Some(1420)
    {
        return true;
    }
    false
}

fn main() {
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);
    }

    // Single-instance enforcement
    unsafe {
        use windows::Win32::Foundation::{CloseHandle, GetLastError};
        use windows::Win32::System::Threading::{
            CreateEventW, CreateMutexW, OpenEventW, SetEvent, SYNCHRONIZATION_ACCESS_RIGHTS,
        };

        let mutex_name: Vec<u16> = "BloomSingleInstance"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let event_name: Vec<u16> = "BloomOpenSettings"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let h_mutex = CreateMutexW(None, true, windows::core::PCWSTR(mutex_name.as_ptr())).ok();
        let err = GetLastError();

        if err.0 == 183 {
            // Another instance is already running — signal it to open settings
            if let Ok(h_event) = OpenEventW(
                SYNCHRONIZATION_ACCESS_RIGHTS(0x00100002),
                false,
                windows::core::PCWSTR(event_name.as_ptr()),
            ) {
                let _ = SetEvent(h_event);
                let _ = CloseHandle(h_event);
            }
            if let Some(h) = h_mutex {
                let _ = CloseHandle(h);
            }
            return;
        }

        if let Ok(h_event) = CreateEventW(
            None,
            false,
            false,
            windows::core::PCWSTR(event_name.as_ptr()),
        ) {
            let _ = SINGLE_INSTANCE_EVENT_HANDLE.set(h_event.0 as isize);
        }
        if let Some(h) = h_mutex {
            let _ = SINGLE_INSTANCE_MUTEX_HANDLE.set(h.0 as isize);
        }
    }

    diagnostics::initialize();
    setup_brightness_worker();
    let app = tauri::Builder::default()
        .plugin(
            tauri::plugin::Builder::<tauri::Wry, ()>::new("navigation-guard")
                .on_navigation(|_webview, url| is_allowed_webview_url(url))
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_drag::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![]),
        ))
        // Without an explicit grant, WebView2 denies the Camera Check panel's getUserMedia; the frontend already gates requests behind the Camera Check tool and Presentation Privacy, so camera access is granted here, but only to the bundled app's main window.
        .on_permission_request(|webview, kind| match kind {
            PermissionKind::Camera
                if webview.label() == "main"
                    && webview.url().is_ok_and(|url| is_allowed_webview_url(&url)) =>
            {
                PermissionResponse::Allow
            }
            PermissionKind::Camera => PermissionResponse::Deny,
            _ => PermissionResponse::Default,
        })
        .invoke_handler(tauri::generate_handler![
            hide_native_osd,
            open_settings_window,
            close_settings_window,
            open_sound_settings,
            resize_settings_window,
            set_splash_fullscreen,
            sync_overlay_position,
            media_action,
            media_lyrics_seek,
            media_lyrics_fetch,
            media_bridge::media_queue_get,
            media_bridge::media_list_get,
            media_bridge::media_queue_select,
            change_notch_mode,
            refresh_quota,
            set_quota_panel_height,
            media_panel_bounds,
            sync_appbar,
            update_notch_rect,
            window_region::set_window_region,
            myfinder::get_myfinder_state,
            get_host_surface,
            set_notch_hovered,
            set_notch_visible,
            setup_shelf_drop,
            shelf_thumbnail,
            shelf_drag_icon,
            shelf_prune,
            shelf_open,
            get_app_icon,
            quit_bloom,
            restart_bloom,
            get_volume_state,
            set_volume,
            get_audio_sessions,
            set_app_volume,
            set_app_mute,
            set_volume_mixer_rect,
            clear_volume_mixer_rect,
            save_setting,
            load_settings,
            settings_file_readable,
            set_brightness,
            get_system_accent_color,
            get_cpu_usage,
            get_disk_space,
            get_network_speed,
            export_settings_to_file,
            import_settings_from_file,
            reset_settings,
            display_affinity::set_presentation_privacy_state,
            get_prompter_notes,
            set_prompter_notes,
            clear_prompter_notes,
            load_prompter_file,
            pet_bridge::publish_pet_dock_slots,
            pet_bridge::request_pet_undock,
        ])
        .setup(|app| {
            init_taskbar_marker(app.handle());
            // Populate the settings cache before anything else: a webview can
            // invoke save_setting as soon as it loads, which happens before the
            // rest of this hook runs.
            crate::utils::init_settings_cache(app.handle());
            // Crash-recovery: if a previous session was force-killed while the native
            // taskbar was hidden, restore it now. Runs before the frontend re-hides it
            // so a previous build cannot leave Explorer hidden.
            if taskbar_marker_exists() {
                restore_taskbar_after_crash();
                NATIVE_TASKBAR_HIDDEN.store(false, Ordering::Relaxed);
            }

            // Old builds are copied next to the live exe by hand; keep that
            // directory from growing without bound. Off-thread so startup never
            // waits on the disk, and a missing directory is simply ignored.
            std::thread::spawn(|| {
                let Some(local) = std::env::var_os("LOCALAPPDATA") else {
                    return;
                };
                let dir = std::path::PathBuf::from(local).join("bloom");
                let _ = backup_retention::prune_backup_executables(
                    &dir,
                    backup_retention::DEFAULT_KEEP_NEWEST,
                );
            });

            let window = app.get_webview_window("main").unwrap();
            // tao rebuilds the extended style from its own flags whenever one
            // changes (show, hide, ...). With its ignore-cursor flag on, every
            // rebuild keeps the notch window layered, which its window region
            // needs to stay transparent; set_click_through then drives the
            // click-through bit directly. The worst a rebuild does is make the
            // window click-through until the next cursor update.
            let _ = window.set_ignore_cursor_events(true);

            // Sync window rects initially and on event
            let win_clone = window.clone();
            let update_main_rect = move || {
                if let (Ok(p), Ok(s)) = (win_clone.outer_position(), win_clone.outer_size()) {
                    if let Ok(mut lock) = MAIN_WINDOW_RECT.lock() {
                        *lock = Some((p, s));
                    }
                }
            };

            update_main_rect();

            let u_main = update_main_rect.clone();
            let handle_for_events = app.handle().clone();
            window.on_window_event(move |e| match e {
                tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
                    u_main();
                    sync_overlays(&handle_for_events);
                }
                tauri::WindowEvent::ScaleFactorChanged { .. } => {
                    // Re-evaluate against the configured notch mode instead of
                    // registering unconditionally: on wake / display re-init a
                    // scale change in smart/peek mode must not reserve the top
                    // strip (issue #109).
                    let h = handle_for_events.clone();
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        reconcile_main_appbar(&h);
                        sync_overlays(&h);
                    });
                }
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    // Destroying windows from inside their own event callback
                    // deadlocks the main loop; teardown runs off-thread like quit_bloom.
                    let handle = handle_for_events.clone();
                    std::thread::spawn(move || restore_taskbar_and_exit(&handle));
                }
                _ => {}
            });

            sync_overlays(app.handle());

            // Release any stale top-strip reservation and pin the notch to the
            // monitor's physical top edge, above top appbars like
            // MyDockFinder's bar.
            reconcile_main_appbar(app.handle());

            // The overlay is created on first demand (`create: false` in
            // tauri.conf.json), so boot spends no renderer on it.

            watch_webview_processes(app.handle());
            setup_mouse_hook(app.handle().clone());
            setup_display_change_monitor(app.handle().clone());
            setup_window_change_hook(app.handle().clone());
            let tx = setup_system_worker(app.handle().clone());
            let _ = COMMAND_SENDER.set(tx.clone());
            setup_taskbar_hook();
            setup_audio_visualization(app.handle().clone());
            setup_settings_watcher(app.handle().clone());
            diagnostics::record("services_ready", "hooks and settings watcher initialized");

            // Quota helper supervisor: returns at once on its own thread, so
            // setup never blocks on agentquota.exe being present.
            quota_helper::start(app.handle());
            pet_bridge::start(app.handle());
            if media_bridge::start(app.handle()).is_err() {
                eprintln!("Media connector bridge unavailable; native playback remains available.");
            }

            // Listen for second-instance signal to open settings
            let app_handle = app.handle().clone();
            spawn_single_instance_watcher(move || {
                crate::commands::open_settings_window(app_handle.clone());
            });

            {
                use tauri::menu::{Menu, MenuItem};
                use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
                let quit_item = MenuItem::with_id(app, "quit", "Quit Bloom", true, None::<&str>)?;
                let restart_item =
                    MenuItem::with_id(app, "restart", "Restart Bloom", true, None::<&str>)?;
                let settings_item =
                    MenuItem::with_id(app, "settings", "Open Settings", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&settings_item, &restart_item, &quit_item])?;
                let ah = app.handle().clone();
                TrayIconBuilder::new()
                    .icon(app.default_window_icon().unwrap().clone())
                    .tooltip("Bloom")
                    .menu(&menu)
                    .on_menu_event(move |_, event| match event.id().as_ref() {
                        "quit" => {
                            diagnostics::record("shutdown", "source=tray");
                            SHUTTING_DOWN.store(true, Ordering::Relaxed);
                            crate::commands::release_appbars(&ah);
                            set_taskbar_visibility(true, true);
                            NATIVE_TASKBAR_HIDDEN.store(false, Ordering::Relaxed);
                            set_native_osd_suppressed(false);

                            ah.exit(0);
                        }
                        "restart" => {
                            diagnostics::record("restart", "source=tray");
                            SHUTTING_DOWN.store(true, Ordering::Relaxed);
                            crate::commands::release_appbars(&ah);
                            if let Some(w) = ah.get_webview_window("settings") {
                                let _ = w.destroy();
                            }
                            set_taskbar_visibility(true, true);
                            NATIVE_TASKBAR_HIDDEN.store(false, Ordering::Relaxed);
                            set_native_osd_suppressed(false);
                            close_single_instance_handles();

                            ah.restart();
                        }
                        "settings" => {
                            crate::commands::open_settings_window(ah.clone());
                        }
                        _ => {}
                    })
                    .on_tray_icon_event(|tray, event| {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = event
                        {
                            crate::commands::open_settings_window(tray.app_handle().clone());
                        }
                    })
                    .build(app)?;
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application");
    app.run(|_, event| {
        if let tauri::RunEvent::Exit = event {
            diagnostics::record("exit", "restoring native taskbar");
            set_taskbar_visibility(true, true);
            NATIVE_TASKBAR_HIDDEN.store(false, Ordering::Relaxed);
            set_native_osd_suppressed(false);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::is_allowed_webview_url;

    fn url(raw: &str) -> tauri::Url {
        tauri::Url::parse(raw).expect("valid test URL")
    }

    #[test]
    fn allows_only_bundled_and_dev_urls() {
        assert!(is_allowed_webview_url(&url("tauri://localhost")));
        assert!(is_allowed_webview_url(&url(
            "http://tauri.localhost/index.html"
        )));
        assert!(is_allowed_webview_url(&url("about:blank")));
    }

    #[test]
    fn rejects_remote_and_local_file_urls() {
        assert!(!is_allowed_webview_url(&url("https://evil.example")));
        assert!(!is_allowed_webview_url(&url("file:///C:/Windows/win.ini")));
    }

    /// The dock and updater surfaces were removed with their commands. Check the
    /// handler list itself, so a re-added entry fails here instead of shipping.
    #[test]
    fn removed_commands_are_not_registered() {
        let source = include_str!("main.rs");
        let start = source
            .find("tauri::generate_handler![")
            .expect("handler list");
        let rest = &source[start..];
        let end = rest.find("])").expect("handler list end");
        let handlers = &rest[..end];
        for name in [
            "set_ignore_cursor_events",
            "set_window_height",
            "hide_overlay",
            "media_play_pause",
            "media_next",
            "media_previous",
            "media_seek",
            "open_app",
            "get_active_windows",
            "get_tray_apps",
            "show_tray_context_menu",
            "activate_tray_icon",
            "get_installed_apps",
            "save_pinned_apps",
            "load_pinned_apps",
            "set_custom_icon",
            "remove_custom_icon",
            "focus_window",
            "focus_app_windows",
            "close_window",
            "get_volume",
            "check_for_updates",
            "install_update",
            "get_update_state",
        ] {
            assert!(
                !handlers.contains(&format!("{name},")),
                "{name} is still registered"
            );
        }
    }
}
