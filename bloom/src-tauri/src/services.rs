use crate::state::*;
use crate::types::*;
use crate::utils::*;
use std::path::Path;
use std::sync::mpsc::{channel, sync_channel, Sender, SyncSender};
use std::sync::{
    atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicUsize, Ordering},
    Mutex, OnceLock,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use windows::core::Interface;
use windows::core::BOOL;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetWindowLongW, GetWindowThreadProcessId, IsWindowVisible, SetWindowsHookExW,
    GWL_EXSTYLE, MSLLHOOKSTRUCT, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_MOUSEMOVE, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};
use wmi::{COMLibrary, WMIConnection};

fn overlay_enabled(app: &AppHandle, key: &str) -> bool {
    crate::utils::get_setting_str(app, key)
        .map(|v| v != "false")
        .unwrap_or(true)
}

/// Windows' own media type, read once per session poll. A missing or failed
/// read yields `None`, which never proves a track is music.
fn playback_type(
    props: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
) -> Option<windows::Media::MediaPlaybackType> {
    props
        .PlaybackType()
        .ok()
        .and_then(|value| value.Value().ok())
}

/// Only positive music evidence permits a lyric lookup. The enum's other
/// members, a missing value and a failed read all refuse.
fn lyrics_lookup_eligible_for(playback: Option<windows::Media::MediaPlaybackType>) -> bool {
    playback == Some(windows::Media::MediaPlaybackType::Music)
}

fn lyrics_lookup_eligible(
    props: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
) -> bool {
    lyrics_lookup_eligible_for(playback_type(props))
}

/// A connector family already names its own track, so its Windows session is
/// never a native lyric target even when Windows calls it music.
fn native_lyrics_lookup_eligible(
    family: Option<crate::media_queue::Source>,
    playback: Option<windows::Media::MediaPlaybackType>,
) -> bool {
    family.is_none() && lyrics_lookup_eligible_for(playback)
}

/// Monotonic per-session revision for a Windows card's `track_key`. A content
/// hash cannot tell A -> B -> A apart, so each observed evidence transition
/// advances the counter instead.
///
/// Blind spot: repeat-one with no sampled intermediate transition keeps the
/// key, and the previous sheet may then be reused for that replay. A content
/// hash would instead reuse an old key across A -> B -> A, which is worse.
#[derive(Default)]
struct NativeTrackKeys {
    #[allow(clippy::type_complexity)]
    sessions: std::collections::HashMap<
        usize,
        (
            String,
            u64,
            String,
            String,
            i64,
            Option<windows::Media::MediaPlaybackType>,
        ),
    >,
}

impl NativeTrackKeys {
    fn key(
        &mut self,
        identity: usize,
        generation: &str,
        title: &str,
        artist: &str,
        duration_ms: i64,
        playback: Option<windows::Media::MediaPlaybackType>,
    ) -> String {
        let entry = self.sessions.entry(identity).or_insert_with(|| {
            (
                generation.into(),
                0,
                title.into(),
                artist.into(),
                duration_ms,
                playback,
            )
        });
        if entry.0 != generation {
            // A new SMTC generation is a new session: revisions restart at 0.
            *entry = (
                generation.into(),
                0,
                title.into(),
                artist.into(),
                duration_ms,
                playback,
            );
        } else if entry.2 != title
            || entry.3 != artist
            || entry.4 != duration_ms
            || entry.5 != playback
        {
            entry.1 = entry.1.saturating_add(1);
            entry.2 = title.into();
            entry.3 = artist.into();
            entry.4 = duration_ms;
            entry.5 = playback;
        }
        format!("{}:r{}", entry.0, entry.1)
    }
    fn retain(&mut self, identities: &[usize]) {
        self.sessions.retain(|id, _| identities.contains(id));
    }
}

/// The `media-update` debounce key. Lyrics, identity and eligibility join it so
/// a late sheet, a key change or a capability change reaches the notch even
/// when the title and artist are identical.
#[derive(Clone, PartialEq)]
struct EmittedInfo {
    title: String,
    artist: String,
    is_playing: bool,
    has_media: bool,
    artwork: Option<String>,
    lyrics: Option<crate::media_queue::Lyrics>,
    track_key: String,
    lyrics_lookup_eligible: bool,
    position_ms: i64,
    duration_ms: i64,
    target_generation: String,
}

impl EmittedInfo {
    fn new(info: &MediaInfo, artwork: Option<String>) -> Self {
        Self {
            title: info.title.clone(),
            artist: info.artist.clone(),
            is_playing: info.is_playing,
            has_media: info.has_media,
            artwork,
            lyrics: info.lyrics.clone(),
            track_key: info.track_key.clone(),
            lyrics_lookup_eligible: info.lyrics_lookup_eligible,
            position_ms: info.position_ms,
            duration_ms: info.duration_ms,
            target_generation: info.target_generation.clone(),
        }
    }
    fn differs(&self, other: &Self) -> bool {
        self.title != other.title
            || self.artist != other.artist
            || self.is_playing != other.is_playing
            || self.has_media != other.has_media
            || self.artwork != other.artwork
            || self.lyrics != other.lyrics
            || self.track_key != other.track_key
            || self.lyrics_lookup_eligible != other.lyrics_lookup_eligible
            || self.duration_ms != other.duration_ms
            || self.target_generation != other.target_generation
            // Positions drift every poll; only a jump over one second matters.
            || (self.position_ms - other.position_ms).abs() > 1000
    }
}

pub fn setup_taskbar_hook() {
    unsafe {
        use windows::Win32::UI::Accessibility::SetWinEventHook;
        use windows::Win32::UI::WindowsAndMessaging::{
            EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, WINEVENT_OUTOFCONTEXT,
        };

        // Hook both "Show" and "Location Change" (happen when maximizing/switching apps)
        let _show_hook = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            None,
            Some(taskbar_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        let _loc_hook = SetWinEventHook(
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_OBJECT_LOCATIONCHANGE,
            None,
            Some(taskbar_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
    }
}

static WINDOW_CHANGE_APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
static LAST_WINDOW_CHANGE_MS: AtomicI64 = AtomicI64::new(0);
static MAIN_PIN_HWND: AtomicUsize = AtomicUsize::new(0);

pub fn setup_window_change_hook(app_handle: AppHandle) {
    unsafe {
        let _ = WINDOW_CHANGE_APP_HANDLE.set(app_handle);

        use windows::Win32::UI::Accessibility::SetWinEventHook;
        use windows::Win32::UI::WindowsAndMessaging::{
            EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
            EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, WINEVENT_OUTOFCONTEXT,
        };

        // Hook create and destroy events for top-level windows
        let _create_hook = SetWinEventHook(
            EVENT_OBJECT_CREATE,
            EVENT_OBJECT_CREATE,
            None,
            Some(window_change_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        let _destroy_hook = SetWinEventHook(
            EVENT_OBJECT_DESTROY,
            EVENT_OBJECT_DESTROY,
            None,
            Some(window_change_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        // Hook show/hide events (fires when windows become visible/invisible)
        let _show_hook = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            None,
            Some(window_change_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        let _hide_hook = SetWinEventHook(
            EVENT_OBJECT_HIDE,
            EVENT_OBJECT_HIDE,
            None,
            Some(window_change_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        let finder_location = SetWinEventHook(
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_OBJECT_LOCATIONCHANGE,
            None,
            Some(myfinder_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        Box::leak(Box::new(finder_location));
        // MyFinder redraws its menu for each foreground app, and the menu's
        // width decides how much of the bar Bloom may use.
        let finder_menu = SetWinEventHook(
            windows::Win32::UI::WindowsAndMessaging::EVENT_SYSTEM_FOREGROUND,
            windows::Win32::UI::WindowsAndMessaging::EVENT_SYSTEM_FOREGROUND,
            None,
            Some(myfinder_menu_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        Box::leak(Box::new(finder_menu));
        // Re-pin the notch whenever anything moves it off the monitor top:
        // the cadence pin only runs while update_main_interaction is active,
        // so a single unobserved move would otherwise leave it displaced.
        let _main_loc_hook = SetWinEventHook(
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_OBJECT_LOCATIONCHANGE,
            None,
            Some(main_window_location_proc),
            std::process::id(),
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        // The frame only becomes visible after the startup pins run, so
        // watch SHOW too — the first show is when the pin can first land.
        let _main_show_hook = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            None,
            Some(main_window_location_proc),
            std::process::id(),
            0,
            WINEVENT_OUTOFCONTEXT,
        );

        // Store hooks to prevent them from being dropped — HWINEVENTHOOK
        // unhooks on drop, so every hook must be leaked, not just the first.
        Box::leak(Box::new(_create_hook));
        Box::leak(Box::new(_main_loc_hook));
        Box::leak(Box::new(_main_show_hook));

        // The visible 'bloom' frame is created/recreated well after startup
        // (each incarnation lands on the work-area top again), so keep a slow
        // poller pinning whatever visible frame exists rather than one shot.
        std::thread::spawn(|| loop {
            crate::myfinder::register_owner();
            let Some(app) = WINDOW_CHANGE_APP_HANDLE.get() else {
                std::thread::park_timeout(Duration::from_secs(2));
                continue;
            };
            if let Some(monitor) = primary_monitor_rc() {
                crate::myfinder::reconcile(app, monitor);
                // The same worker observes the native taskbar, gated to its
                // own cadence inside, so an Explorer restart or an edge move
                // is picked up without extra hooks.
                crate::taskbar::poll(app, monitor);
            }
            std::thread::park_timeout(crate::myfinder::next_wait());
            let Some(main_win) = app.get_webview_window("main") else {
                continue;
            };
            let Some(frame) = main_frame_hwnd() else {
                continue;
            };
            let mut rc = windows::Win32::Foundation::RECT::default();
            let off_target = {
                use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
                if GetWindowRect(frame, &mut rc).is_ok() {
                    match main_anchor_target(&main_win) {
                        Some((tx, ty)) => {
                            let size_ok = match crate::taskbar::anchor_size()
                                .or_else(crate::taskbar::restore_size)
                            {
                                Some((w, h)) => {
                                    rc.right - rc.left == w && rc.bottom - rc.top == h
                                }
                                None => true,
                            };
                            rc.left != tx || rc.top != ty || !size_ok
                        }
                        None => false,
                    }
                } else {
                    false
                }
            };
            if off_target {
                pin_main_to_monitor_top(&main_win, frame);
                re_assert_topmost(frame);
            }
        });
    }
}

unsafe extern "system" fn myfinder_event_proc(
    _hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if object == 0 && child == 0 {
            crate::myfinder::event(hwnd);
        }
    }));
}

unsafe extern "system" fn myfinder_menu_proc(
    _hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::myfinder::menu_may_change();
    }));
}

unsafe extern "system" fn main_window_location_proc(
    _hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _ms_event_time: u32,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, OBJID_WINDOW};
        if hwnd.0.is_null() || id_object != OBJID_WINDOW.0 {
            return;
        }
        let Some(app) = WINDOW_CHANGE_APP_HANDLE.get() else {
            return;
        };
        let Some(main_win) = app.get_webview_window("main") else {
            return;
        };
        // Evaluate the real frame (enum), not the event hwnd — the event may be
        // the frame's own SHOW (which is exactly when it first needs pinning),
        // while the stored/passed hwnd can be a different child-host window.
        let Some(frame) = main_frame_hwnd() else {
            return;
        };
        let stored = MAIN_PIN_HWND.load(Ordering::Relaxed);
        if hwnd != frame && hwnd.0 as usize != stored {
            return;
        }
        let mut rc = windows::Win32::Foundation::RECT::default();
        if GetWindowRect(frame, &mut rc).is_err() {
            return;
        }
        // Only correct a real drift: the pin's own SetWindowPos fires these
        // events too, but it lands exactly on target, so the check breaks the
        // cycle.
        if let Some((tx, ty)) = main_anchor_target(&main_win) {
            if rc.left != tx || rc.top != ty {
                pin_main_to_monitor_top(&main_win, frame);
                re_assert_topmost(frame);
            }
        }
    }));
}

unsafe extern "system" fn window_change_event_proc(
    _hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _ms_event_time: u32,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    if hwnd.0.is_null() {
        return;
    }

    // WinEvent reports child controls under a valid parent HWND too. Their
    // create/show/hide activity is not an app-window change and can otherwise
    // queue hundreds of dock rescans during slider interaction.
    if id_object != 0 || id_child != 0 {
        return;
    }
    crate::myfinder::event(hwnd);

    // A top-level window appeared/disappeared (or focus moved): capture UI
    // state may have changed. Cheap flag; the worker thread does the scan.
    {
        use windows::Win32::UI::WindowsAndMessaging::{
            EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW,
        };
        if event == EVENT_OBJECT_SHOW || event == EVENT_OBJECT_HIDE || event == EVENT_OBJECT_DESTROY
        {
            CAPTURE_RECHECK.store(true, Ordering::Relaxed);
        }
    }

    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameA, GetWindowLongW, GetWindowThreadProcessId, IsWindow, GWL_EXSTYLE,
        WS_EX_TOOLWINDOW,
    };

    if !IsWindow(Some(hwnd)).as_bool() {
        // A destroyed window is no longer queryable, but the dock still needs
        // to remove its app. Other notifications with an invalid HWND are stale.
        if event != windows::Win32::UI::WindowsAndMessaging::EVENT_OBJECT_DESTROY {
            return;
        }
    } else {
        // Windows recreates its native volume/brightness flyout during slider
        // changes. It is not a taskbar app.
        let mut class_name = [0u8; 256];
        let len = GetClassNameA(hwnd, &mut class_name);
        if &class_name[..len as usize] == b"NativeHWNDHost"
            || &class_name[..len as usize] == b"#32768"
        {
            return;
        }

        // Skip tool windows (docks, trays, etc.) and our own process.
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            return;
        }
    }

    // Debounce bursts: closing a window (especially a UWP app) emits several
    // show/hide/destroy events within milliseconds. Every event stores its
    // timestamp and schedules an emit; only the newest one actually fires, so
    // the final state of a burst is always reported. Dropping the trailing
    // events would leave closed apps visible in the dock.
    let now = crate::utils::get_now_ms();
    LAST_WINDOW_CHANGE_MS.store(now, Ordering::Relaxed);

    if let Some(app_handle) = WINDOW_CHANGE_APP_HANDLE.get().cloned() {
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;
            if LAST_WINDOW_CHANGE_MS.load(Ordering::Relaxed) == now {
                let _ = app_handle.emit("windows-changed", ());
            }
        });
    }
    }));
}

unsafe extern "system" fn taskbar_event_proc(
    _h_win_event_hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _dw_event_thread: u32,
    _dwms_event_time: u32,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if NATIVE_TASKBAR_HIDDEN.load(Ordering::Relaxed) {
            let mut class_name = [0u8; 256];
            let len = windows::Win32::UI::WindowsAndMessaging::GetClassNameA(hwnd, &mut class_name);
            let class_str = std::str::from_utf8(&class_name[..len as usize]).unwrap_or("");

            if class_str == "Shell_TrayWnd" || class_str == "Shell_SecondaryTrayWnd" {
                // Taskbar is trying to show or move: slap it back down.
                set_taskbar_visibility(false, false);
            }
        }
    }));
}

pub fn setup_audio_visualization(app_handle: AppHandle) {
    std::thread::spawn(move || {
        use windows::Win32::Media::Audio::{
            eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
            AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
        };
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
        };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

            const NUM_BANDS: usize = 5;
            let mut max_band_energies = [0.01f32; NUM_BANDS];
            let mut prev_values = [0.1f32; NUM_BANDS];

            loop {
                if SHUTTING_DOWN.load(Ordering::Relaxed) {
                    break;
                }
                // No WASAPI loopback client exists while every media source is silent.
                if !ANY_MEDIA_PLAYING.load(Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    continue;
                }
                let outcome: Result<(), String> = (|| {
                    let enumerator: IMMDeviceEnumerator = CoCreateInstance(
                        &windows::Win32::Media::Audio::MMDeviceEnumerator,
                        None,
                        CLSCTX_ALL,
                    )
                    .map_err(|e| format!("CoCreateInstance failed: {:?}", e))?;

                    let device: IMMDevice =
                        enumerator
                            .GetDefaultAudioEndpoint(eRender, eConsole)
                            .map_err(|e| format!("GetDefaultAudioEndpoint failed: {:?}", e))?;

                    let current_id_str = if let Ok(id) = device.GetId() {
                        let id_str = windows::core::PCWSTR::from_raw(id.0)
                            .to_string()
                            .unwrap_or_default();
                        CoTaskMemFree(Some(id.0 as *const _));
                        id_str
                    } else {
                        String::new()
                    };

                    let audio_client: IAudioClient = device
                        .Activate(CLSCTX_ALL, None)
                        .map_err(|e| format!("Activate failed: {:?}", e))?;

                    let format_ptr = audio_client
                        .GetMixFormat()
                        .map_err(|e| format!("GetMixFormat failed: {:?}", e))?;

                    let channels = (*format_ptr).nChannels as usize;
                    let bits_per_sample = (*format_ptr).wBitsPerSample;
                    let bytes_per_sample = (bits_per_sample / 8) as usize;

                    if bytes_per_sample == 0 || channels == 0 || bytes_per_sample > 4 {
                        CoTaskMemFree(Some(format_ptr as *const _));
                        return Err(format!(
                            "Invalid audio format: channels={}, bits={}",
                            channels, bits_per_sample
                        ));
                    }

                    let buffer_duration = 10_000_000i64;
                    audio_client
                        .Initialize(
                            AUDCLNT_SHAREMODE_SHARED,
                            AUDCLNT_STREAMFLAGS_LOOPBACK,
                            buffer_duration,
                            0,
                            format_ptr,
                            Some(std::ptr::null()),
                        )
                        .map_err(|e| format!("Initialize failed: {:?}", e))?;

                    CoTaskMemFree(Some(format_ptr as *const _));

                    let capture_client: IAudioCaptureClient = audio_client
                        .GetService()
                        .map_err(|e| format!("GetService failed: {:?}", e))?;

                    audio_client
                        .Start()
                        .map_err(|e| format!("Start failed: {:?}", e))?;

                    const FFT_SIZE: usize = 512;
                    let mut fft_buffer = vec![0.0f32; FFT_SIZE];
                    let mut fft_input: Vec<rustfft::num_complex::Complex<f32>> =
                        vec![rustfft::num_complex::Complex::new(0.0, 0.0); FFT_SIZE];
                    let mut buffer_pos = 0;

                    let mut planner = rustfft::FftPlanner::<f32>::new();
                    let fft = planner.plan_fft_forward(FFT_SIZE);

                    let mut last_device_check = std::time::Instant::now();
                    let mut idle_since: Option<std::time::Instant> = None;
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(32));

                        if SHUTTING_DOWN.load(Ordering::Relaxed) {
                            let _ = audio_client.Stop();
                            return Ok(());
                        }

                        if last_device_check.elapsed().as_secs() >= 2 {
                            last_device_check = std::time::Instant::now();
                            if let Ok(new_device) =
                                enumerator.GetDefaultAudioEndpoint(eRender, eConsole)
                            {
                                if let Ok(new_id) = new_device.GetId() {
                                    let new_str = windows::core::PCWSTR::from_raw(new_id.0)
                                        .to_string()
                                        .unwrap_or_default();
                                    CoTaskMemFree(Some(new_id.0 as *const _));
                                    if current_id_str != new_str {
                                        return Err("Default device changed".into());
                                    }
                                }
                            }
                        }

                        // Skip all heavy processing if nothing is playing. Two idle
                        // seconds close the capture stream so the outer loop parks on a
                        // 500 ms sleep until media resumes.
                        if !ANY_MEDIA_PLAYING.load(Ordering::Relaxed) {
                            if idle_since
                                .get_or_insert_with(std::time::Instant::now)
                                .elapsed()
                                >= std::time::Duration::from_secs(2)
                            {
                                let _ = audio_client.Stop();
                                return Ok(());
                            }
                            // Still gotta clear the buffer to avoid lag when it starts
                            loop {
                                let len = match capture_client.GetNextPacketSize() {
                                    Ok(l) => l,
                                    Err(_) => {
                                        return Err("Device invalidated".into());
                                    }
                                };
                                if len == 0 {
                                    break;
                                }
                                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                                let mut num_frames = 0u32;
                                let mut flags = 0u32;
                                if capture_client
                                    .GetBuffer(
                                        &mut data_ptr,
                                        &mut num_frames,
                                        &mut flags,
                                        None,
                                        None,
                                    )
                                    .is_err()
                                {
                                    return Err("Device invalidated".into());
                                }
                                let _ = capture_client.ReleaseBuffer(num_frames);
                            }
                            continue;
                        }
                        idle_since = None;

                        let mut device_invalidated = false;
                        loop {
                            let packet_length = match capture_client.GetNextPacketSize() {
                                Ok(len) => len,
                                Err(_) => {
                                    device_invalidated = true;
                                    break;
                                }
                            };
                            if packet_length == 0 {
                                break;
                            }
                            let mut data_ptr: *mut u8 = std::ptr::null_mut();
                            let mut num_frames = 0u32;
                            let mut flags = 0u32;

                            if capture_client
                                .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                                .is_err()
                            {
                                device_invalidated = true;
                                break;
                            }

                            if !data_ptr.is_null()
                                && num_frames > 0
                                && bytes_per_sample > 0
                                && channels > 0
                            {
                                let stride = channels * bytes_per_sample;
                                for frame in 0..num_frames as usize {
                                    let frame_offset = frame * stride;
                                    let mut sample_val: i64 = 0;
                                    for ch in 0..channels {
                                        let sample_offset = frame_offset + ch * bytes_per_sample;
                                        let sample: i64 = match bytes_per_sample {
                                            2 => {
                                                *(data_ptr.add(sample_offset) as *const i16) as i64
                                            }
                                            4 => {
                                                *(data_ptr.add(sample_offset) as *const i32) as i64
                                            }
                                            _ => 0,
                                        };
                                        sample_val = sample_val.wrapping_add(sample);
                                    }
                                    sample_val /= channels as i64;
                                    let normalized = match bytes_per_sample {
                                        2 => (sample_val as f32) / 32768.0,
                                        4 => (sample_val as f32) / 2147483648.0,
                                        _ => 0.0,
                                    };
                                    if buffer_pos < FFT_SIZE {
                                        let window = 0.5
                                            * (1.0
                                                - (2.0 * std::f32::consts::PI * buffer_pos as f32
                                                    / FFT_SIZE as f32)
                                                    .cos());
                                        fft_buffer[buffer_pos] = normalized * window;
                                        buffer_pos += 1;
                                    }
                                    if buffer_pos >= FFT_SIZE {
                                        // Run FFT on the windowed buffer
                                        for (i, &sample) in fft_buffer.iter().enumerate() {
                                            fft_input[i] =
                                                rustfft::num_complex::Complex::new(sample, 0.0);
                                        }
                                        fft.process(&mut fft_input);

                                        let band_ranges =
                                            [(1, 2), (2, 6), (6, 18), (18, 60), (60, 200)];
                                        let mut output = [0.0f32; NUM_BANDS];
                                        for (band_idx, &(bin_start, bin_end)) in
                                            band_ranges.iter().enumerate()
                                        {
                                            let bins =
                                                &fft_input[bin_start..bin_end.min(FFT_SIZE / 2)];
                                            let mut total_mag = 0.0f32;
                                            for bin in bins {
                                                total_mag += bin.norm();
                                            }
                                            let avg_mag = total_mag / bins.len().max(1) as f32;
                                            let mut scaled_mag = avg_mag;
                                            let weighting = [1.2, 1.2, 1.5, 2.8, 5.0];
                                            scaled_mag *= weighting[band_idx];
                                            if scaled_mag > max_band_energies[band_idx] {
                                                max_band_energies[band_idx] = scaled_mag;
                                            } else {
                                                max_band_energies[band_idx] *= 0.99;
                                            }
                                            let target = (scaled_mag
                                                / max_band_energies[band_idx].max(0.12))
                                            .min(1.0)
                                            .powf(0.75);
                                            let is_rising = target > prev_values[band_idx];
                                            let smooth_factor = if is_rising { 0.10 } else { 0.20 };
                                            output[band_idx] = prev_values[band_idx]
                                                * smooth_factor
                                                + target * (1.0 - smooth_factor);
                                            output[band_idx] = output[band_idx].clamp(0.18, 1.0);
                                            prev_values[band_idx] = output[band_idx];
                                        }
                                        let _ = app_handle.emit(
                                            "audio-visualization",
                                            AudioVisualizationData {
                                                frequencies: output.to_vec(),
                                            },
                                        );
                                        buffer_pos = 0;
                                    }
                                }
                                let _ = capture_client.ReleaseBuffer(num_frames);
                            }
                        }

                        if device_invalidated {
                            return Err("Device invalidated".into());
                        }
                    }
                })();

                // Only a failed setup backs off. An idle Ok(()) re-arms immediately, so
                // resuming playback waits at most the 500 ms park at the top.
                if outcome.is_err() {
                    // 2500 ms lets Windows fully update the default endpoint.
                    std::thread::sleep(std::time::Duration::from_millis(2500));
                }
            }
            // if com_initialized { CoUninitialize(); }
        }
    });
}

/// Spawns only the audio/SMTC worker.
fn setup_media_worker(app_handle: AppHandle) -> Sender<SystemCommand> {
    let (tx, rx) = channel::<SystemCommand>();
    let handle_system = app_handle;
    std::thread::spawn(move || {
        use base64::{engine::general_purpose, Engine as _};
        use windows::Media::Control::{
            GlobalSystemMediaTransportControlsSessionManager,
            GlobalSystemMediaTransportControlsSessionPlaybackStatus,
        };
        use windows::Storage::Streams::DataReader;
        use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
        use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator};
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
        };

        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator = CoCreateInstance::<_, IMMDeviceEnumerator>(
                &windows::Win32::Media::Audio::MMDeviceEnumerator,
                None,
                CLSCTX_ALL,
            )
            .ok();
            let mut device = enumerator
                .as_ref()
                .and_then(|e| e.GetDefaultAudioEndpoint(eRender, eConsole).ok());
            let mut audio_endpoint_volume: Option<IAudioEndpointVolume> = device
                .as_ref()
                .and_then(|d| d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok());

            let mut current_device_id = String::new();
            if let Some(ref d) = device {
                if let Ok(id) = d.GetId() {
                    current_device_id = windows::core::PCWSTR::from_raw(id.0)
                        .to_string()
                        .unwrap_or_default();
                    CoTaskMemFree(Some(id.0 as *const _));
                }
            }

            let mut manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .and_then(|op| op.join())
                .ok();
            let mut last_processed_media = std::time::Instant::now();
            let mut last_device_check = std::time::Instant::now();
            let mut displayed_session: Option<
                windows::Media::Control::GlobalSystemMediaTransportControlsSession,
            > = None;
            let mut displayed_identity = 0usize;
            let mut native_generation = uuid::Uuid::new_v4().simple().to_string();
            // One stable generation per SMTC session, and the reverse map the
            // action handler dispatches through; both are rebuilt by each poll.
            let mut session_generations: std::collections::HashMap<usize, String> =
                std::collections::HashMap::new();
            let mut action_sessions: std::collections::HashMap<
                String,
                windows::Media::Control::GlobalSystemMediaTransportControlsSession,
            > = std::collections::HashMap::new();
            let mut native_art_cache = crate::media_artwork::NativeArtworkCache::default();
            let mut art_gate = crate::media_artwork::ArtworkGate::default();
            #[allow(clippy::type_complexity)]
            let mut last_emitted_info: Option<EmittedInfo> = None;
            let mut last_emitted_list: Option<crate::media_bridge::MediaList> = None;
            let mut native_track_keys = NativeTrackKeys::default();
            let mut last_volume: f32 = -1.0;
            let mut last_muted: bool = false;

            let hide_osd = |overlay_key: &str| {
                if !overlay_enabled(&handle_system, overlay_key) {
                    return;
                }
                use windows::Win32::UI::WindowsAndMessaging::{FindWindowA, ShowWindow, SW_HIDE};
                let class1 = windows::core::PCSTR(c"NativeHWNDHost".as_ptr() as *const u8);
                if let Ok(hwnd1) = FindWindowA(class1, windows::core::PCSTR::null()) {
                    let _ = ShowWindow(hwnd1, SW_HIDE);
                }
            };

            loop {
                // Check for device change
                if last_device_check.elapsed().as_secs() >= 2 {
                    last_device_check = std::time::Instant::now();
                    if let Some(ref enum_ref) = enumerator {
                        if let Ok(new_device) = enum_ref.GetDefaultAudioEndpoint(eRender, eConsole)
                        {
                            if let Ok(id) = new_device.GetId() {
                                let new_id = windows::core::PCWSTR::from_raw(id.0)
                                    .to_string()
                                    .unwrap_or_default();
                                CoTaskMemFree(Some(id.0 as *const _));
                                if new_id != current_device_id || audio_endpoint_volume.is_none() {
                                    current_device_id = new_id;
                                    device = Some(new_device);
                                    audio_endpoint_volume = device.as_ref().and_then(|d| {
                                        d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
                                    });
                                    // Reset last_volume to force an update event
                                    last_volume = -1.0;
                                }
                            }
                        }
                    }
                }

                if manager.is_none() {
                    manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                        .and_then(|op| op.join())
                        .ok();
                }
                while let Ok(cmd) = rx.try_recv() {
                    // Only the volume commands need the audio endpoint. Media, brightness and
                    // visibility commands must keep working when there is no output device.
                    match (cmd, audio_endpoint_volume.as_ref()) {
                        (
                            SystemCommand::MediaTarget {
                                generation,
                                op,
                                position_ms,
                            },
                            _,
                        ) => {
                            if crate::media_bridge::native_allowed(&generation) {
                                // A card names its own SMTC session; the primary
                                // keeps falling back to the displayed one.
                                let target =
                                    action_sessions.get(&generation).cloned().or_else(|| {
                                        (generation == native_generation)
                                            .then(|| displayed_session.clone())
                                            .flatten()
                                    });
                                if let Some(session) = target {
                                    match op.as_str() {
                                        "playPause" => {
                                            let _ = session.TryTogglePlayPauseAsync();
                                        }
                                        "next" => {
                                            let _ = session.TrySkipNextAsync();
                                        }
                                        "previous" => {
                                            let _ = session.TrySkipPreviousAsync();
                                        }
                                        "seek" => {
                                            if let Some(ms) = position_ms {
                                                let _ = session.TryChangePlaybackPositionAsync(
                                                    ms.saturating_mul(10_000),
                                                );
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        (SystemCommand::SetVolume(volume), Some(aev)) => {
                            let _ = aev.SetMasterVolumeLevelScalar(
                                volume.clamp(0.0, 1.0),
                                std::ptr::null(),
                            );
                            if volume > 0.0 {
                                let _ = aev.SetMute(false, std::ptr::null());
                            }
                            hide_osd("bloom-volume-overlay-enabled");
                        }
                        (SystemCommand::SetVolume(_), None) => {}
                        (SystemCommand::MediaPlayPause, _) => {
                            if let Some(ref mgr) = manager {
                                if let Ok(session) = mgr.GetCurrentSession() {
                                    let _ = session.TryTogglePlayPauseAsync();
                                }
                            }
                        }
                        (SystemCommand::MediaNext, _) => {
                            if let Some(ref mgr) = manager {
                                if let Ok(session) = mgr.GetCurrentSession() {
                                    let _ = session.TrySkipNextAsync();
                                }
                            }
                        }
                        (SystemCommand::MediaPrevious, _) => {
                            if let Some(ref mgr) = manager {
                                if let Ok(session) = mgr.GetCurrentSession() {
                                    let _ = session.TrySkipPreviousAsync();
                                }
                            }
                        }
                        (SystemCommand::MediaSeek(position_ms), _) => {
                            if let Some(ref mgr) = manager {
                                if let Ok(session) = mgr.GetCurrentSession() {
                                    let ticks = position_ms * 10_000;
                                    let _ = session.TryChangePlaybackPositionAsync(ticks);
                                }
                            }
                        }
                        (SystemCommand::ToggleVisibility(visible), _) => {
                            let _ = handle_system.emit("visibility-change", visible);
                            if let Some(w) = handle_system.get_webview_window("bottom-corners") {
                                if visible {
                                    let _ = w.show();
                                } else {
                                    let _ = w.hide();
                                }
                            }
                        }
                    }
                }
                if let Some(ref aev) = audio_endpoint_volume {
                    if let (Ok(vol), Ok(muted)) = (aev.GetMasterVolumeLevelScalar(), aev.GetMute())
                    {
                        let is_muted: bool = muted.into();
                        if (vol - last_volume).abs() > 0.001 || is_muted != last_muted {
                            last_volume = vol;
                            last_muted = is_muted;
                            crate::state::CURRENT_VOLUME
                                .store((vol * 100.0) as u32, Ordering::Relaxed);
                            let _ = handle_system.emit(
                                "volume-change",
                                VolumeChangeEvent {
                                    volume: vol,
                                    is_muted,
                                },
                            );
                            hide_osd("bloom-volume-overlay-enabled");
                        }
                    }
                }
                if last_processed_media.elapsed().as_millis() >= 2000
                    || crate::media_bridge::take_refresh()
                {
                    last_processed_media = std::time::Instant::now();
                    // Every titled session is kept so each playing player can get
                    // a card; only the displayed one pays for artwork and timeline.
                    #[allow(clippy::type_complexity)]
                    let mut titled: Vec<(windows::Media::Control::GlobalSystemMediaTransportControlsSession, windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties, String, String, bool)> = Vec::new();
                    if let Some(ref mgr) = manager {
                        if let Ok(sessions) = mgr.GetSessions() {
                            for i in 0..sessions.Size().unwrap_or(0) {
                                if let Ok(session) = sessions.GetAt(i) {
                                    let is_playing = session
										.GetPlaybackInfo()
										.ok()
										.and_then(|p| p.PlaybackStatus().ok())
										== Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);
                                    if let Ok(props) =
                                        session.TryGetMediaPropertiesAsync().and_then(|op| op.join())
                                    {
                                        let title = props.Title().unwrap_or_default().to_string();
                                        if !title.is_empty() {
                                            let artist =
                                                props.Artist().unwrap_or_default().to_string();
                                            titled
                                                .push((session, props, title, artist, is_playing));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // One playback-type read per titled session; eligibility and
                    // the revision token both consume it.
                    let playbacks: Vec<Option<windows::Media::MediaPlaybackType>> = titled
                        .iter()
                        .map(|(_, props, ..)| playback_type(props))
                        .collect();
                    // First playing wins, else the first titled session, exactly
                    // as the old break-at-first-playing loop chose it.
                    let chosen = titled.iter().position(|s| s.4).unwrap_or(0);
                    let best = titled.get(chosen);
                    let mut best_info: Option<MediaInfo> = None;
                    let mut best_session = None;
                    let mut best_album = (String::new(), String::new());
                    let timeline=|session:&windows::Media::Control::GlobalSystemMediaTransportControlsSession|{
                        let defaults = (0i64, 0i64, false);
                        match session.GetTimelineProperties() {
                            Ok(timeline) => {
                                let start = timeline
                                    .StartTime()
                                    .map(|t| t.Duration / 10_000)
                                    .unwrap_or(0);
                                let end = timeline
                                    .EndTime()
                                    .map(|t| t.Duration / 10_000)
                                    .unwrap_or(0);
                                let pos = timeline
                                    .Position()
                                    .map(|t| t.Duration / 10_000)
                                    .unwrap_or(0);
                                let dur = (end - start).max(0);
                                // If duration is 0 but position > 0, some players don't report start/end
                                // but still track position — use position as fallback duration indicator
                                let effective_dur =
                                    if dur > 0 { dur } else { 0 };
                                // Check if seeking is supported
                                let seek = session
                                    .GetPlaybackInfo()
                                    .ok()
                                    .and_then(|pi| pi.Controls().ok())
                                    .map(|c| {
                                        c.IsPlaybackPositionEnabled()
                                            .unwrap_or(false)
                                    })
                                    .unwrap_or(false);
                                (pos, effective_dur, seek)
                            }
                            Err(_) => defaults,
                        }
                    };
                    // One thumbnail read, shared by the displayed player and by
                    // any playing player that needs its own card's cover.
                    let thumbnail=|props:&windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties|->Option<Vec<String>>{
                        let stream = props.Thumbnail().ok()?.OpenReadAsync().ok()?.join().ok()?;
                        let content_type = stream.ContentType().ok()?.to_string().split(',').next().unwrap_or("image/jpeg").trim().to_string();
                        let reader = DataReader::CreateDataReader(&stream).ok()?;
                        let mut all_bytes = Vec::new();
                        let chunk_size = 65536u32;
                        loop {
                            let loaded = reader.LoadAsync(chunk_size).ok()?.join().ok()?;
                            if loaded == 0 {
                                break;
                            }
                            let mut chunk = vec![0u8; loaded as usize];
                            reader.ReadBytes(&mut chunk).ok()?;
                            all_bytes.extend_from_slice(&chunk);
                        }
                        if all_bytes.is_empty() {
                            return None;
                        }
                        Some(vec![format!(
                            "data:{};base64,{}",
                            content_type,
                            general_purpose::STANDARD.encode(all_bytes)
                        )])
                    };
                    if let Some((session, props, title, artist, is_playing)) = best {
                        let mut artwork = native_art_cache.get(title, artist);
                        let got_art_from_cache = artwork.is_some();

                        if !got_art_from_cache {
                            artwork = thumbnail(props);
                        }

                        // Extract timeline properties for progress bar
                        let (position_ms, duration_ms, seek_enabled) = timeline(session);

                        let now_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or(0);
                        let info = MediaInfo {
                            target_generation: String::new(),
                            app: String::new(),
                            title: title.clone(),
                            artist: artist.clone(),
                            is_playing: *is_playing,
                            has_media: true,
                            artwork,
                            position_ms,
                            duration_ms,
                            seek_enabled,
                            position_updated_at: now_ms,
                            lyrics: None,
                            track_key: String::new(),
                            lyrics_lookup_eligible: false,
                        };
                        let album = (
                            props
                                .AlbumTitle()
                                .map(|s| s.to_string())
                                .unwrap_or_default(),
                            props
                                .AlbumArtist()
                                .map(|s| s.to_string())
                                .unwrap_or_default(),
                        );
                        best_session = Some(session.clone());
                        best_info = Some(info);
                        best_album = album;
                    }
                    let family_of = |app_id: &str| {
                        let app_id = app_id.to_ascii_lowercase();
                        if app_id == "spotify.exe"
                            || app_id == "spotify"
                            || app_id.starts_with("spotifyab.spotify")
                        {
                            Some(crate::media_queue::Source::Spotify)
                        } else if app_id == "brave.exe"
                            || app_id == "brave"
                            || app_id.starts_with("brave.")
                        {
                            Some(crate::media_queue::Source::Youtube)
                        } else {
                            None
                        }
                    };
                    // One AUMID read per titled session; the cards reuse it for
                    // their family and for their app name.
                    let aumids: Vec<String> = titled
                        .iter()
                        .map(|(session, ..)| {
                            session
                                .SourceAppUserModelId()
                                .ok()
                                .map(|s| s.to_string())
                                .unwrap_or_default()
                        })
                        .collect();
                    let families: Vec<Option<crate::media_queue::Source>> =
                        aumids.iter().map(|id| family_of(id)).collect();
                    let identity=best_session.as_ref().and_then(|s:&windows::Media::Control::GlobalSystemMediaTransportControlsSession|s.cast::<windows::core::IUnknown>().ok()).map(|s|s.as_raw() as usize).unwrap_or(0);
                    if identity != displayed_identity {
                        displayed_identity = identity;
                        native_generation = uuid::Uuid::new_v4().simple().to_string();
                    }
                    let family = families.get(chosen).copied().flatten();
                    displayed_session = best_session;
                    let mut current = best_info.unwrap_or(MediaInfo {
                        target_generation: String::new(),
                        app: String::new(),
                        title: "".into(),
                        artist: "".into(),
                        is_playing: false,
                        has_media: false,
                        artwork: None,
                        position_ms: 0,
                        duration_ms: 0,
                        seek_enabled: false,
                        position_updated_at: 0,
                        lyrics: None,
                        track_key: String::new(),
                        lyrics_lookup_eligible: false,
                    });
                    // The native SMTC app stays the volume target even when a
                    // connector owns the track (YouTube in Brave -> Brave).
                    current.app = crate::media_bridge::app_display_name(
                        aumids.get(chosen).map(String::as_str).unwrap_or(""),
                    );
                    crate::media_bridge::native_update(
                        crate::media_queue::NativeHint {
                            source: family,
                            playing: current.is_playing,
                            has_media: current.has_media,
                        },
                        &native_generation,
                    );
                    current.target_generation = native_generation.clone();
                    // The native identity is decided before a connector may
                    // replace the text, so the key follows the SMTC session and
                    // not the connector's track. The card loop computes the same
                    // key from the same evidence, so one pass never disagrees.
                    let playback = playbacks.get(chosen).copied().flatten();
                    current.lyrics_lookup_eligible =
                        native_lyrics_lookup_eligible(family, playback);
                    current.track_key = native_track_keys.key(
                        identity,
                        &native_generation,
                        &current.title,
                        &current.artist,
                        current.duration_ms,
                        playback,
                    );
                    let connector = crate::media_bridge::active();
                    // Captured before the snapshot below moves the target.
                    let connector_family = connector.as_ref().map(|target| target.source);
                    // Only the connector target can own the list's primary card.
                    let connector_primary = connector.is_some();
                    // A connector names each queue entry, so a switch between duplicates is still
                    // a track change; native-only playback has nothing finer than its text.
                    let track = match &connector {
                        Some(target) => format!(
                            "connector\n{}\n{}",
                            target.generation, target.snapshot.current_id
                        ),
                        None => format!(
                            "native\n{}\n{}\n{}",
                            native_generation, current.title, current.artist
                        ),
                    };
                    if let Some(target) = &connector {
                        // Artwork may be reused for identical content; routing never uses text.
                        if current.title != target.snapshot.title
                            || current.artist != target.snapshot.artist
                        {
                            current.artwork = None;
                        }
                    }
                    let art_context = crate::media_artwork::ArtContext {
                        title: current.title.clone(),
                        artist: current.artist.clone(),
                        album: best_album.0,
                        album_artist: best_album.1,
                    };
                    current.artwork = art_gate.filter(
                        &track,
                        &art_context,
                        current.artwork.take(),
                        crate::media_bridge::now(),
                    );
                    // The displayed player's own cover, as the gate accepted it. A
                    // connector snapshot that disagrees with the native text has
                    // already blanked it, so a stale SMTC cover never lands on a
                    // card.
                    let displayed_art = current.artwork.clone();
                    if !art_gate.is_provisional() {
                        native_art_cache.remember(
                            &current.title,
                            &current.artist,
                            current.artwork.as_deref(),
                        );
                    }
                    if let Some(target) = connector {
                        current.title = target.snapshot.title;
                        current.artist = target.snapshot.artist;
                        current.lyrics = crate::media_bridge::lyrics_for(
                            &target.generation,
                            &target.snapshot.current_id,
                        );
                        // A connector track is never a native lyric target.
                        current.track_key = target.snapshot.current_id;
                        current.lyrics_lookup_eligible = false;
                        current.target_generation = target.generation;
                        current.is_playing = target.snapshot.is_playing;
                        current.has_media = true;
                        current.position_ms = target.snapshot.position_ms;
                        current.duration_ms = target.snapshot.duration_ms;
                        current.seek_enabled = target.snapshot.seek_enabled;
                        current.position_updated_at = crate::media_bridge::now();
                    }
                    // Windows-only players get a card each; publish them before the
                    // list so the emitted media-list carries them. The generation
                    // map is rebuilt here and pruned so a card keeps its identity
                    // between polls and stale sessions cannot be addressed.
                    // Every card carries its own cover. A thumbnail is read only
                    // on a cache miss, so a repeat poll with nothing new costs
                    // nothing, and a paused player is never read at all.
                    let session_art: Vec<Option<Vec<String>>> = titled
                        .iter()
                        .enumerate()
                        .map(|(index, (_, props, title, artist, is_playing))| {
                            if index == chosen {
                                displayed_art.clone()
                            } else if *is_playing {
                                native_art_cache.get(title, artist).or_else(|| {
                                    let art = thumbnail(props);
                                    native_art_cache.remember(title, artist, art.as_deref());
                                    art
                                })
                            } else {
                                None
                            }
                        })
                        .collect();
                    let identities: Vec<usize> = titled
                        .iter()
                        .map(|(session, ..)| {
                            session
                                .cast::<windows::core::IUnknown>()
                                .ok()
                                .map(|s| s.as_raw() as usize)
                                .unwrap_or(0)
                        })
                        .collect();
                    session_generations.retain(|id, _| identities.contains(id));
                    native_track_keys.retain(&identities);
                    action_sessions.clear();
                    let playing =
                        crate::media_bridge::playing_sources_now(crate::media_bridge::now());
                    let mut native_cards = Vec::new();
                    for (index, identity) in identities.iter().enumerate() {
                        let (session, props, title, artist, is_playing) = &titled[index];
                        if !is_playing {
                            continue;
                        }
                        let generation = if index == chosen {
                            native_generation.clone()
                        } else {
                            session_generations
                                .entry(*identity)
                                .or_insert_with(|| uuid::Uuid::new_v4().simple().to_string())
                                .clone()
                        };
                        action_sessions.insert(generation.clone(), session.clone());
                        if crate::media_bridge::connector_represented(families[index], &playing) {
                            continue;
                        }
                        let (position_ms, duration_ms, seek_enabled) = timeline(session);
                        let playback = playbacks[index];
                        // Same evidence as the MediaInfo key above, so one pass
                        // never gives the card and the single player two keys.
                        let track_key = native_track_keys.key(
                            *identity,
                            &generation,
                            title,
                            artist,
                            duration_ms,
                            playback,
                        );
                        native_cards.push(crate::media_bridge::MediaCard {
                            generation,
                            source: "Windows".into(),
                            app: crate::media_bridge::app_display_name(&aumids[index]),
                            title: title.clone(),
                            artist: artist.clone(),
                            is_playing: true,
                            artwork: session_art[index].clone(),
                            position_ms,
                            duration_ms,
                            seek_enabled,
                            position_updated_at: crate::media_bridge::now(),
                            lyrics: None,
                            track_key,
                            lyrics_lookup_eligible: families[index].is_none()
                                && lyrics_lookup_eligible(props),
                            queue: false,
                            primary: index == chosen && !connector_primary,
                            kind: "player".into(),
                            muted: false,
                            family: families[index],
                        });
                    }
                    crate::media_bridge::set_native_cards(native_cards);
                    let mut list = crate::media_bridge::media_list(crate::media_bridge::now());
                    // The Spotify card borrows the cover of the one Spotify
                    // player; YouTube cards keep none. The family chose it.
                    if let Some(index) = crate::media_bridge::spotify_art_session(&families) {
                        if let Some(art) = session_art.get(index).cloned().flatten() {
                            if let Some(card) =
                                list.cards.iter_mut().find(|c| c.source == "Spotify")
                            {
                                if card.artwork.is_none() {
                                    card.artwork = Some(art);
                                }
                            }
                        }
                    }
                    // WHY: the displayed player's cover may fill a connector card
                    // only when that card is the same player's own card, i.e. the
                    // primary target's source is the displayed session's family.
                    // Text is not identity, and every other card already carries
                    // its own cover, so nothing else is filled here.
                    let displayed_player_card = matches!((connector_family,families.get(chosen).copied().flatten()),(Some(connector_family),Some(family)) if connector_family==family);
                    if displayed_player_card {
                        if let Some(card) = list.cards.iter_mut().find(|c| c.primary) {
                            if card.artwork.is_none() {
                                card.artwork = current.artwork.clone();
                            }
                        }
                    }
                    // Same debounce as media-update: positions drift every poll.
                    if last_emitted_list
                        .as_ref()
                        .is_none_or(|last| !crate::media_bridge::same_list(last, &list))
                    {
                        let _ = handle_system.emit("media-list", list.clone());
                        last_emitted_list = Some(list);
                    }
                    let art_str = current.artwork.as_ref().and_then(|a| a.first()).cloned();
                    // A sheet arriving after the track's first emit must still
                    // reach the notch, so its identity joins the debounce, as do
                    // the key and the eligibility the surfaces now display.
                    let emitted = EmittedInfo::new(&current, art_str);
                    if last_emitted_info
                        .as_ref()
                        .is_none_or(|last| last.differs(&emitted))
                    {
                        let _ = handle_system.emit("media-update", current.clone());
                        ANY_MEDIA_PLAYING.store(current.is_playing, Ordering::Relaxed);
                        last_emitted_info = Some(emitted);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(64));
            }
        }
    });

    tx
}

/// Starts Bloom's production system workers: the audio/SMTC worker plus the
/// brightness WMI subscription and the window visibility/capture worker.
pub fn setup_system_worker(app_handle: AppHandle) -> Sender<SystemCommand> {
    let tx = setup_media_worker(app_handle.clone());

    let handle_brightness = app_handle.clone();
    std::thread::spawn(move || {
        let com_lib = match COMLibrary::new() {
            Ok(lib) => lib,
            Err(_) => return,
        };
        let wmi_con = match WMIConnection::with_namespace_path("root\\WMI", com_lib) {
            Ok(con) => con,
            Err(_) => return,
        };
        let mut last_brightness = match wmi_con.query::<WmiMonitorBrightness>() {
            Ok(res) => res
                .first()
                .map(|b| b.current_brightness as u32)
                .unwrap_or(50),
            Err(_) => 50,
        };
        CURRENT_BRIGHTNESS.store(last_brightness, Ordering::Relaxed);
        // Brightness keys are handled by Windows or the firmware, so follow the
        // resulting changes as they happen; the overlay then appears at once.
        // Changes Bloom made itself (its slider) are skipped like the poll did.
        if let Ok(events) = wmi_con.raw_notification::<WmiMonitorBrightnessEvent>(
            "SELECT * FROM WmiMonitorBrightnessEvent",
        ) {
            for event in events {
                let Ok(event) = event else { break };
                let brightness = event.brightness as u32;
                if get_now_ms() - LAST_BRIGHTNESS_CHANGE.load(Ordering::Relaxed) < 2000
                    || brightness == last_brightness
                {
                    continue;
                }
                last_brightness = brightness;
                CURRENT_BRIGHTNESS.store(brightness, Ordering::Relaxed);
                let _ = handle_brightness
                    .emit("brightness-change", BrightnessChangeEvent { brightness });
            }
        }
        // Fall back to polling when the subscription is unavailable or ends.
        loop {
            if get_now_ms() - LAST_BRIGHTNESS_CHANGE.load(Ordering::Relaxed) < 2000 {
                std::thread::sleep(std::time::Duration::from_millis(500));
                continue;
            }
            if let Ok(results) = wmi_con.query::<WmiMonitorBrightness>() {
                if let Some(b) = results.first() {
                    let brightness = b.current_brightness as u32;
                    if brightness != last_brightness {
                        last_brightness = brightness;
                        CURRENT_BRIGHTNESS.store(brightness, Ordering::Relaxed);
                        let _ = handle_brightness
                            .emit("brightness-change", BrightnessChangeEvent { brightness });
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
    });

    let tx_clone = tx.clone();
    let handle_visibility = app_handle.clone();
    std::thread::spawn(move || {
        let mut last_visible = true;
        let mut last_notch_hidden = false;
        let mut last_notch_overlap: Option<bool> = None;
        let last_emit = Instant::now();
        let mut foreground_tracker = ForegroundTracker::default();
        let my_process_id = std::process::id();
        let mut last_monitor_update = Instant::now() - Duration::from_secs(5);
        let mut cached_scale = 1.0f64;
        // Re-check the native flyout every ~1.5s: picks up setting changes and
        // a host window recreated by an Explorer restart.
        let mut osd_sync_ticks = 0u32;

        loop {
            if SHUTTING_DOWN.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(150));
                continue;
            }
            {
                let now = Instant::now();
                if now.duration_since(last_monitor_update) > Duration::from_millis(1000) {
                    if let Some(m) = handle_visibility.primary_monitor().ok().flatten() {
                        cached_scale = m.scale_factor();
                        last_monitor_update = now;
                    }
                }
                let (_hwnd, fg_state) = foreground_tracker.poll(
                    my_process_id,
                    last_emit.elapsed() >= Duration::from_secs(3),
                    |screen_rect| {
                        let notch_rect_lock = NOTCH_RECT.lock().ok()?;
                        let nr = (*notch_rect_lock)?;
                        let scale = cached_scale;
                        let n_left = (nr.x as f64 * scale) as i32;
                        let n_right = n_left + (nr.width as f64 * scale) as i32;
                        let res_h = (36.0 * scale) as i32;
                        let trigger_y = screen_rect.top + res_h;
                        Some((n_left, n_right, trigger_y))
                    },
                );
                let should_notch_overlap = fg_state.overlapped;
                let current_is_fs = fg_state.fullscreen;

                CURRENT_NOTCH_OVERLAP
                    .store(if should_notch_overlap { 1 } else { 0 }, Ordering::Relaxed);
                CURRENT_FOREGROUND_FULLSCREEN.store(current_is_fs, Ordering::Relaxed);

                if Some(should_notch_overlap) != last_notch_overlap
                    || last_emit.elapsed() >= Duration::from_secs(3)
                {
                    let _ = handle_visibility.emit("notch-overlap", should_notch_overlap);
                    last_notch_overlap = Some(should_notch_overlap);
                }

                // Update full-screen visibility (hides TopBar/Corners)
                if current_is_fs && last_visible {
                    let _ = tx_clone.send(SystemCommand::ToggleVisibility(false));
                    last_visible = false;
                } else if !current_is_fs && !last_visible {
                    let _ = tx_clone.send(SystemCommand::ToggleVisibility(true));
                    last_visible = true;
                }

                // Hide the main notch window outright only over exclusive D3D
                // fullscreen; other fullscreen apps just retract it via
                // visibility-change.
                let notch_hidden = fg_state.exclusive_hidden;
                if notch_hidden != last_notch_hidden {
                    if let Some(main_win) = handle_visibility.get_webview_window("main") {
                        if notch_hidden {
                            let _ = main_win.hide();
                        } else {
                            let _ = main_win.show();
                        }
                        last_notch_hidden = notch_hidden;
                    }
                }

                osd_sync_ticks += 1;
                if osd_sync_ticks >= 10 {
                    osd_sync_ticks = 0;
                    sync_native_osd(&handle_visibility);
                }

                // Enforce native taskbar hiding (periodic check)
                if NATIVE_TASKBAR_HIDDEN.load(Ordering::Relaxed)
                    && (refresh_taskbar_owner() || any_native_taskbar_visible())
                {
                    set_taskbar_visibility(false, false);
                }
            }

            // Capture UI state is event-driven: WinEvent callbacks set the
            // recheck flag on top-level window show/hide/destroy and foreground
            // changes, so the scan below only runs when something changed
            // (throttled to coalesce bursts of window events).
            let scan_now = now_ms();
            if CAPTURE_RECHECK.load(Ordering::Relaxed)
                && scan_now - CAPTURE_LAST_SCAN_MS.load(Ordering::Relaxed) >= 400
            {
                CAPTURE_RECHECK.store(false, Ordering::Relaxed);
                CAPTURE_LAST_SCAN_MS.store(scan_now, Ordering::Relaxed);
                let active = is_capture_ui_present();
                if active != CAPTURE_UI_ACTIVE.load(Ordering::Relaxed) {
                    CAPTURE_UI_ACTIVE.store(active, Ordering::Relaxed);
                    apply_capture_ui_state(&handle_visibility, active);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    });

    tx
}

fn set_physical_monitors_brightness(brightness: u32) {
    unsafe {
        use windows::core::BOOL;
        use windows::Win32::Foundation::{LPARAM, RECT};
        use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};

        unsafe extern "system" fn monitor_enum_proc(
            hmonitor: HMONITOR,
            _: HDC,
            _: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            let brightness = lparam.0 as u32;
            #[repr(C)]
            #[derive(Clone, Copy)]
            struct PHYSICAL_MONITOR {
                h_physical_monitor: usize,
                sz_physical_monitor_description: [u16; 128],
            }
            #[link(name = "dxva2")]
            extern "system" {
                fn GetNumberOfPhysicalMonitorsFromHMONITOR(
                    hMonitor: HMONITOR,
                    pdwNumberOfPhysicalMonitors: *mut u32,
                ) -> BOOL;
                fn GetPhysicalMonitorsFromHMONITOR(
                    hMonitor: HMONITOR,
                    dwPhysicalMonitorArraySize: u32,
                    pPhysicalMonitorArray: *mut PHYSICAL_MONITOR,
                ) -> BOOL;
                fn DestroyPhysicalMonitors(
                    dwPhysicalMonitorArraySize: u32,
                    pPhysicalMonitorArray: *mut PHYSICAL_MONITOR,
                ) -> BOOL;
                fn SetMonitorBrightness(hMonitor: usize, dwNewBrightness: u32) -> BOOL;
            }

            let mut count = 0u32;
            if GetNumberOfPhysicalMonitorsFromHMONITOR(hmonitor, &mut count).as_bool() && count > 0
            {
                let mut monitors = vec![std::mem::zeroed::<PHYSICAL_MONITOR>(); count as usize];
                if GetPhysicalMonitorsFromHMONITOR(hmonitor, count, monitors.as_mut_ptr()).as_bool()
                {
                    for mon in &monitors {
                        if mon.h_physical_monitor != 0 {
                            let _ = SetMonitorBrightness(mon.h_physical_monitor, brightness);
                        }
                    }
                    let _ = DestroyPhysicalMonitors(count, monitors.as_mut_ptr());
                }
            }
            true.into()
            }))
            .unwrap_or(BOOL(0))
        }

        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(monitor_enum_proc),
            LPARAM(brightness as isize),
        );
    }
}

/// Explorer-owned windows that host the Windows 11 volume/brightness flyout.
/// The flyout lives in a small, non-activating `XamlExplorerHostIslandWindow`;
/// the same class also hosts full-screen surfaces (Alt+Tab, Task View), which
/// the size check excludes.
fn native_osd_windows() -> Vec<HWND> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowA, FindWindowExW, GetSystemMetrics, GetWindowRect, SM_CXSCREEN, SM_CYSCREEN,
        WS_EX_NOACTIVATE,
    };
    let mut found = Vec::new();
    unsafe {
        let tray_class = windows::core::PCSTR(c"Shell_TrayWnd".as_ptr() as *const u8);
        let Ok(tray) = FindWindowA(tray_class, windows::core::PCSTR::null()) else {
            return found;
        };
        let mut explorer_pid = 0u32;
        GetWindowThreadProcessId(tray, Some(&mut explorer_pid));
        let (screen_w, screen_h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));

        let mut after: Option<HWND> = None;
        while let Ok(hwnd) = FindWindowExW(
            None,
            after,
            windows::core::w!("XamlExplorerHostIslandWindow"),
            windows::core::PCWSTR::null(),
        ) {
            after = Some(hwnd);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            let mut rect = RECT::default();
            let small = GetWindowRect(hwnd, &mut rect).is_ok()
                && (rect.right - rect.left) < screen_w / 2
                && (rect.bottom - rect.top) < screen_h / 2;
            if pid == explorer_pid && (ex_style & WS_EX_NOACTIVATE.0) != 0 && small {
                found.push(hwnd);
            }
        }
    }
    found
}

/// Laptop brightness keys bypass input hooks (the firmware changes brightness
/// and notifies the display driver directly), so unlike the volume keys they
/// cannot be swallowed to keep Windows from drawing its own flyout. While
/// Bloom's overlay replaces it, the flyout host is kept fully transparent and
/// click-through instead; Explorer may still show it, but nothing is visible.
pub fn set_native_osd_suppressed(suppress: bool) {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetLayeredWindowAttributes, SetLayeredWindowAttributes, SetWindowLongW, LWA_ALPHA,
        WS_EX_LAYERED,
    };
    for hwnd in native_osd_windows() {
        unsafe {
            let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            let mut alpha = 255u8;
            // Explorer never makes this window layered itself, so a layered
            // window at alpha 0 is Bloom's doing, including from a crashed run.
            let suppressed = (ex_style & WS_EX_LAYERED.0) != 0
                && GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), None).is_ok()
                && alpha == 0;
            if suppress && !suppressed {
                SetWindowLongW(
                    hwnd,
                    GWL_EXSTYLE,
                    (ex_style | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as i32,
                );
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
            } else if !suppress && suppressed {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
                SetWindowLongW(
                    hwnd,
                    GWL_EXSTYLE,
                    (ex_style & !(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0)) as i32,
                );
            }
        }
    }
}

/// The volume and brightness flyouts share one host window, so it is only
/// suppressed while Bloom replaces both. With either overlay turned off, the
/// user asked for the native flyout and it must stay visible.
fn sync_native_osd(app_handle: &AppHandle) {
    let enabled = |key: &str| {
        get_setting_str(app_handle, key)
            .map(|v| v != "false")
            .unwrap_or(true)
    };
    set_native_osd_suppressed(
        enabled("bloom-brightness-overlay-enabled") && enabled("bloom-volume-overlay-enabled"),
    );
}

pub fn setup_brightness_worker() {
    let (tx, rx) = channel::<u32>();
    let _ = BRIGHTNESS_SENDER.set(tx);
    std::thread::spawn(move || unsafe {
        // Direct WMI COM + DXVA2 implementation (zero child processes spawned).
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize, CLSCTX_ALL,
            COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
        };
        use windows::Win32::System::Variant::{VariantClear, VARENUM, VARIANT};
        use windows::Win32::System::Wmi::{
            IWbemClassObject, IWbemLocator, WbemLocator, WBEM_GENERIC_FLAG_TYPE,
        };

        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

        let locator: IWbemLocator = match CoCreateInstance(&WbemLocator, None, CLSCTX_ALL) {
            Ok(l) => l,
            Err(_) => {
                CoUninitialize();
                return;
            }
        };
        let ns = windows::core::BSTR::from("root\\WMI");
        let empty_bstr = windows::core::BSTR::new();
        let services = match locator.ConnectServer(
            &ns,
            &empty_bstr,
            &empty_bstr,
            &empty_bstr,
            0,
            &empty_bstr,
            None,
        ) {
            Ok(s) => s,
            Err(_) => {
                CoUninitialize();
                return;
            }
        };

        // Without impersonation on the proxy, WMI rejects the query with
        // WBEM_E_ACCESS_DENIED whenever process-wide COM security was not
        // initialized for it, so every write was silently dropped.
        // 10 = RPC_C_AUTHN_WINNT, 0 = RPC_C_AUTHZ_NONE (Win32_System_Rpc is not enabled).
        let _ = CoSetProxyBlanket(
            &services,
            10,
            0,
            windows::core::PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        );

        // GetMethod only works on the class definition; on an instance it
        // fails with WBEM_E_ILLEGAL_OPERATION. Resolve the input signature once.
        let set_brightness_params = {
            let mut class_def: Option<IWbemClassObject> = None;
            let mut in_cls: Option<IWbemClassObject> = None;
            if services
                .GetObject(
                    &windows::core::BSTR::from("WmiMonitorBrightnessMethods"),
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    Some(&mut class_def),
                    None,
                )
                .is_ok()
            {
                if let Some(ref class_def) = class_def {
                    let _ = class_def.GetMethod(
                        windows::core::w!("WmiSetBrightness"),
                        0i32,
                        &mut in_cls,
                        std::ptr::null_mut(),
                    );
                }
            }
            in_cls
        };

        while let Ok(mut brightness) = rx.recv() {
            // A slider drag queues a value per input event, and each write is
            // slow (WMI plus DDC/CI per monitor). Only the latest value matters.
            while let Ok(newer) = rx.try_recv() {
                brightness = newer;
            }
            let brightness = brightness.min(100);
            // 1. Laptop internal panel via WMI WmiMonitorBrightnessMethods
            let wql = windows::core::BSTR::from("WQL");
            let q = windows::core::BSTR::from("SELECT * FROM WmiMonitorBrightnessMethods");
            if let Ok(enum_obj) = services.ExecQuery(&wql, &q, WBEM_GENERIC_FLAG_TYPE(0), None) {
                let mut row = [None::<IWbemClassObject>; 1];
                let mut returned = 0u32;
                while enum_obj.Next(-1i32, &mut row, &mut returned).is_ok() && returned > 0 {
                    if let Some(obj) = row[0].take() {
                        let mut var = VARIANT::default();
                        if obj
                            .Get(windows::core::w!("__RELPATH"), 0i32, &mut var, None, None)
                            .is_ok()
                        {
                            let relpath_str = var.Anonymous.Anonymous.Anonymous.bstrVal.to_string();
                            let _ = VariantClear(&mut var);
                            if !relpath_str.is_empty() {
                                let obj_path = windows::core::BSTR::from(relpath_str.as_str());
                                let method_name = windows::core::BSTR::from("WmiSetBrightness");

                                if let Some(ref in_cls) = set_brightness_params {
                                    if let Ok(in_params) = in_cls.SpawnInstance(0i32) {
                                        let mut b_var = VARIANT::default();
                                        let b_anon = &mut b_var.Anonymous.Anonymous;
                                        b_anon.vt = VARENUM(17); // VT_UI1
                                        b_anon.Anonymous.bVal = brightness as u8;
                                        let _ = in_params.Put(
                                            windows::core::w!("Brightness"),
                                            0i32,
                                            &b_var,
                                            0,
                                        );

                                        let mut t_var = VARIANT::default();
                                        let t_anon = &mut t_var.Anonymous.Anonymous;
                                        t_anon.vt = VARENUM(3); // VT_I4
                                        t_anon.Anonymous.lVal = 0i32;
                                        let _ = in_params.Put(
                                            windows::core::w!("Timeout"),
                                            0i32,
                                            &t_var,
                                            0,
                                        );

                                        let _ = services.ExecMethod(
                                            &obj_path,
                                            &method_name,
                                            WBEM_GENERIC_FLAG_TYPE(0),
                                            None,
                                            Some(&in_params),
                                            None,
                                            None,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // 2. Desktop external monitor via Physical Monitor API (DXVA2 DDC/CI)
            set_physical_monitors_brightness(brightness);
        }
        CoUninitialize();
    });
}

static MOUSE_HOOK_UPDATES: OnceLock<SyncSender<()>> = OnceLock::new();
static MOUSE_HOOK_CURSOR: AtomicI64 = AtomicI64::new(0);
static MOUSE_HOOK_LAST_EVENT_MS: AtomicI64 = AtomicI64::new(0);
static MH_LAST_MAIN_IGNORE: AtomicI32 = AtomicI32::new(-1);
static MH_LAST_OV_IGNORE: AtomicI32 = AtomicI32::new(-1);
static MH_LAST_TOP_EDGE_HOVER: AtomicI32 = AtomicI32::new(-1);
static MH_LAST_CONTROLS_EDGE_HOVER: AtomicI32 = AtomicI32::new(-1);
static MH_TOPBAR_EXPIRY_MS: AtomicI64 = AtomicI64::new(0);
static MH_CONTROLS_EXPIRY_MS: AtomicI64 = AtomicI64::new(0);
static MH_LAST_MONITOR_UPDATE_MS: AtomicI64 = AtomicI64::new(0);
static MH_CACHED_MON_POS: Mutex<Option<(i32, i32)>> = Mutex::new(None);
static MH_CACHED_MON_SIZE: Mutex<Option<(u32, u32)>> = Mutex::new(None);
static CAPTURE_UI_ACTIVE: AtomicBool = AtomicBool::new(false);
static CAPTURE_RECHECK: AtomicBool = AtomicBool::new(true);
static CAPTURE_LAST_SCAN_MS: AtomicI64 = AtomicI64::new(0);

/// Recognizes the native Start/Search surface by its host process. Its window
/// title is localized, so title-only checks make Smart dock overlap detection
/// hide the dock on non-English Windows.
fn is_start_menu_process(process_id: u32) -> bool {
    if process_id == 0 {
        return false;
    }
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) else {
            return false;
        };
        let mut buffer = [0u16; 512];
        let mut length = buffer.len() as u32;
        let found = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
        .is_ok()
            && is_start_menu_process_path(&String::from_utf16_lossy(&buffer[..length as usize]));
        let _ = CloseHandle(process);
        found
    }
}

fn is_start_menu_process_path(path: &str) -> bool {
    let name = Path::new(path).file_name().and_then(|name| name.to_str());
    name.is_some_and(|name| {
        name.eq_ignore_ascii_case("StartMenuExperienceHost.exe")
            || name.eq_ignore_ascii_case("SearchHost.exe")
    })
}

fn is_primary_monitor(flags: u32) -> bool {
    const PRIMARY_MONITOR_FLAG: u32 = 1;
    flags & PRIMARY_MONITOR_FLAG != 0
}

/// Hover-intent ("pressure") gate for the top edge. Contact with the top band
/// only starts a dwell clock; the edge is armed — and only then peeks the notch
/// or claims cursor input — after the cursor has rested in the band for the
/// configured delay. A pass-through to a maximized window's tab/title-bar
/// controls never arms it. The delay is user-tunable via
/// `bloom-notch-edge-delay` (ms); `0` restores the old instant behavior.
const TOP_EDGE_BAND_PX: f64 = 8.0;
const TOP_EDGE_DWELL_MS: i64 = 200;
/// The mouse hook only fires on WM_MOUSEMOVE, so a pending dwell is completed
/// by a watchdog that re-checks at this cadence.
const TOP_EDGE_POLL_MS: u64 = 40;
static MH_TOP_EDGE_ENTER_MS: AtomicI64 = AtomicI64::new(0);
static MH_TOP_EDGE_ARMED: AtomicBool = AtomicBool::new(false);
static MH_LAST_TOPMOST_ASSERT_MS: AtomicI64 = AtomicI64::new(0);

/// Physical bounds `(x, y, width, height)` of the expanded per-app volume
/// mixer (notch + panel), if it is open. The frontend reports the card in
/// overlay CSS pixels; scale and monitor offset convert it to virtual-desktop
/// coordinates.
fn volume_mixer_physical_rect_for(app: &AppHandle) -> Option<(i32, i32, i32, i32)> {
    let (x, y, width, height) = (*crate::state::VOLUME_MIXER_RECT.lock().ok()?)?;
    let ov_win = app.get_webview_window("overlay")?;
    let monitor = ov_win.primary_monitor().ok().flatten()?;
    let scale = monitor.scale_factor();
    let pos = monitor.position();
    Some((
        pos.x + (x * scale) as i32,
        pos.y + (y * scale) as i32,
        (width * scale) as i32,
        (height * scale) as i32,
    ))
}

/// Number of 42px columns the right-edge controls card shows: one per
/// enabled overlay (volume, brightness).
fn controls_card_columns(app: &AppHandle) -> i32 {
    let mut cols = 0;
    if overlay_enabled(app, "bloom-volume-overlay-enabled") {
        cols += 1;
    }
    if overlay_enabled(app, "bloom-brightness-overlay-enabled") {
        cols += 1;
    }
    cols
}

/// The right-edge trigger band: the last 8px of the monitor.
fn right_edge_band(
    cursor: windows::Win32::Foundation::POINT,
    mon_pos: (i32, i32),
    mon_size: (u32, u32),
) -> bool {
    cursor.x >= mon_pos.0 + mon_size.0 as i32 - 8
        && cursor.y >= mon_pos.1
        && cursor.y <= mon_pos.1 + mon_size.1 as i32
}

/// Physical rect `(x, y, w, h)` of the right-edge controls card: `cols` × 42
/// CSS px wide, 196 tall, flush with the monitor's right edge and vertically
/// centered. `scale` already includes `bloom-scale`.
fn controls_card_physical_rect(
    mon_pos: (i32, i32),
    mon_size: (u32, u32),
    scale: f64,
    cols: i32,
) -> (i32, i32, i32, i32) {
    let nw = (42.0 * cols.max(0) as f64 * scale) as i32;
    let nh = (196.0 * scale) as i32;
    let nx = mon_pos.0 + mon_size.0 as i32 - nw;
    let ny = mon_pos.1 + (mon_size.1 as i32 / 2) - (nh / 2);
    (nx, ny, nw, nh)
}

/// The mouse hook only runs on mouse movement, so a cursor that stops just
/// outside the mixer would leave it open indefinitely. This watchdog re-checks
/// the position and closes the card as soon as the cursor is off it.
fn setup_volume_mixer_watchdog(app_handle: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(200));
        if SHUTTING_DOWN.load(Ordering::Relaxed) {
            continue;
        }
        let Some((rx, ry, rw, rh)) = volume_mixer_physical_rect_for(&app_handle) else {
            continue;
        };
        let mut pt = windows::Win32::Foundation::POINT::default();
        if unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) }.is_err() {
            continue;
        }
        let inside = pt.x >= rx && pt.x <= rx + rw && pt.y >= ry && pt.y <= ry + rh;
        if inside {
            continue;
        }
        let at_right_edge = app_handle
            .primary_monitor()
            .ok()
            .flatten()
            .is_some_and(|m| {
                let pos = m.position();
                let size = m.size();
                pt.x >= pos.x + size.width as i32 - 8
                    && pt.y >= pos.y
                    && pt.y <= pos.y + size.height as i32
            });
        if !at_right_edge && MH_LAST_CONTROLS_EDGE_HOVER.swap(0, Ordering::Relaxed) != 0 {
            MH_CONTROLS_EXPIRY_MS.store(0, Ordering::Relaxed);
            let _ = app_handle.emit("controls-edge-hover", false);
        }
    });
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Re-runs notch hit-testing immediately. Called when the frontend's hover
/// flag changes so edge-hover state cannot go stale while the cursor is
/// stationary — a native drag-out ends with the pointer outside the notch but
/// the webview never saw it leave.
pub fn refresh_main_interaction(app_handle: &AppHandle) {
    let mut pt = windows::Win32::Foundation::POINT::default();
    if unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) }.is_err() {
        return;
    }
    let fg_fs = CURRENT_FOREGROUND_FULLSCREEN.load(Ordering::Relaxed);
    update_main_interaction(app_handle, pt, now_ms(), fg_fs);
}

/// Pure classifier for Windows screen-capture UI (Snipping Tool / Screen
/// Clipping) windows shared by `capture_ui_enum_proc` and unit tests.
pub(crate) fn is_capture_ui_window_identity(
    visible: bool,
    iconic: bool,
    same_process: bool,
    process_image_path: Option<&str>,
    class_name: &str,
) -> bool {
    if !visible || iconic || same_process {
        return false;
    }
    if let Some(path) = process_image_path {
        let lower = path.to_lowercase();
        let name = lower.rsplit('\\').next().unwrap_or("");
        if name == "snippingtool.exe"
            || name == "screenclippinghost.exe"
            || name == "screensketch.exe"
        {
            return true;
        }
    }
    class_name.to_lowercase().contains("snipping")
}

/// True while a screen-capture UI (Windows Snipping Tool) has a visible window.
/// Bloom's notch sits exactly where that toolbar lives, so it must get out of
/// the way even if the capture window isn't recognised as fullscreen.
unsafe extern "system" fn capture_ui_enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
    use windows::Win32::UI::WindowsAndMessaging::IsIconic;
    let found = &mut *(lparam.0 as *mut bool);
    if *found {
        return BOOL(0);
    }
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }

    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != 0 && pid == std::process::id() {
        return BOOL(1);
    }

    let mut process_image_path = None;
    if pid != 0 {
        if let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            if QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok()
            {
                process_image_path = Some(String::from_utf16_lossy(&buf[..len as usize]));
            }
            let _ = CloseHandle(handle);
        }
    }

    if is_capture_ui_window_identity(true, false, false, process_image_path.as_deref(), "") {
        *found = true;
        return BOOL(1);
    }

    use windows::Win32::UI::WindowsAndMessaging::GetClassNameA;
    let mut class_buf = [0u8; 256];
    let len = GetClassNameA(hwnd, &mut class_buf);
    let class = std::str::from_utf8(&class_buf[..len as usize]).unwrap_or("");
    if is_capture_ui_window_identity(true, false, false, None, class) {
        *found = true;
    }

    BOOL(1)
    }))
    .unwrap_or(BOOL(0))
}

pub(crate) fn is_capture_ui_present() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    let mut found = false;
    unsafe {
        let _ = EnumWindows(
            Some(capture_ui_enum_proc),
            LPARAM(&mut found as *mut bool as isize),
        );
    }
    found
}

fn apply_capture_ui_state(app: &AppHandle, active: bool) {
    if SHUTTING_DOWN.load(Ordering::Relaxed) {
        return;
    }
    if let Some(main_win) = app.get_webview_window("main") {
        if active {
            if let Ok(hwnd) = main_win.hwnd() {
                set_click_through(frame_hwnd(hwnd), true);
            }
            let _ = main_win.hide();
        } else {
            let _ = main_win.show();
            reconcile_main_appbar(app);
        }
    }
    if active {
        if let Some(hwnd) = app
            .get_webview_window("overlay")
            .and_then(|w| w.hwnd().ok())
        {
            set_click_through(hwnd, true);
        }
    }
    // Force the mouse hook to re-evaluate hit-testing on the next move.
    MH_LAST_MAIN_IGNORE.store(-1, Ordering::Relaxed);
    MH_LAST_OV_IGNORE.store(-1, Ordering::Relaxed);
    // Cancel any pending top/bottom-edge dwell so they cannot arm while Bloom
    // is click-through for the capture tool.
    MH_TOP_EDGE_ENTER_MS.store(0, Ordering::Relaxed);
    MH_TOP_EDGE_ARMED.store(false, Ordering::Relaxed);
}

pub fn setup_mouse_hook(app_handle: AppHandle) {
    let (updates, receiver) = sync_channel::<()>(1);
    if MOUSE_HOOK_UPDATES.set(updates).is_err() {
        return;
    }
    setup_volume_mixer_watchdog(app_handle.clone());
    setup_top_edge_watchdog(app_handle.clone());
    std::thread::Builder::new()
        .name("bloom-cursor-worker".into())
        .spawn(move || {
            let frame = Duration::from_millis(32);
            let mut last_processed = Instant::now() - frame;
            while !SHUTTING_DOWN.load(Ordering::Relaxed) {
                match receiver.recv_timeout(Duration::from_millis(500)) {
                    Ok(()) => {
                        if let Some(remaining) = frame.checked_sub(last_processed.elapsed()) {
                            std::thread::sleep(remaining);
                        }
                        let cursor = unpack_cursor(MOUSE_HOOK_CURSOR.load(Ordering::Relaxed));
                        process_mouse_position(&app_handle, cursor);
                        last_processed = Instant::now();
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .expect("Failed to start cursor worker");
    std::thread::Builder::new()
        .name("bloom-mouse-hook".into())
        .spawn(|| {
            while !SHUTTING_DOWN.load(Ordering::Relaxed) {
                run_mouse_hook_thread();
                if !SHUTTING_DOWN.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        })
        .expect("Failed to start mouse hook thread");
}

fn pack_cursor(point: windows::Win32::Foundation::POINT) -> i64 {
    ((point.x as u32 as u64) << 32 | point.y as u32 as u64) as i64
}

fn unpack_cursor(packed: i64) -> windows::Win32::Foundation::POINT {
    windows::Win32::Foundation::POINT {
        x: (packed as u64 >> 32) as u32 as i32,
        y: packed as u32 as i32,
    }
}

fn queue_cursor(point: windows::Win32::Foundation::POINT) {
    MOUSE_HOOK_CURSOR.store(pack_cursor(point), Ordering::Relaxed);
    if let Some(updates) = MOUSE_HOOK_UPDATES.get() {
        let _ = updates.try_send(());
    }
}

fn hook_tick_ms() -> i64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() as i64 }
}

fn run_mouse_hook_thread() {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetCursorPos, GetMessageW, KillTimer, PeekMessageW, SetTimer,
        TranslateMessage, UnhookWindowsHookEx, MSG, PM_NOREMOVE, WM_TIMER,
    };
    unsafe {
        let mut message = MSG::default();
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
        // A timer wakes GetMessageW even when the mouse is idle, so the thread
        // can shut down and detect a hook Windows silently removed on timeout.
        let timer = SetTimer(None, 1, 500, None);
        if timer == 0 {
            eprintln!("Bloom mouse hook: timer creation failed; retrying");
            return;
        }
        let mut hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), None, 0).ok();
        crate::diagnostics::record(
            "mouse_hook",
            if hook.is_some() {
                "installed"
            } else {
                "install failed; retrying"
            },
        );
        let mut point = windows::Win32::Foundation::POINT::default();
        if GetCursorPos(&mut point).is_ok() {
            queue_cursor(point);
            MOUSE_HOOK_LAST_EVENT_MS.store(hook_tick_ms(), Ordering::Relaxed);
        }
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            if message.message == WM_TIMER && message.wParam.0 == timer {
                if SHUTTING_DOWN.load(Ordering::Relaxed) {
                    break;
                }
                let mut current = windows::Win32::Foundation::POINT::default();
                let cursor_moved_without_hook = GetCursorPos(&mut current).is_ok()
                    && pack_cursor(current) != MOUSE_HOOK_CURSOR.load(Ordering::Relaxed)
                    && hook_tick_ms() - MOUSE_HOOK_LAST_EVENT_MS.load(Ordering::Relaxed) > 750;
                if hook.is_none() || cursor_moved_without_hook {
                    if let Some(old) = hook.take() {
                        let _ = UnhookWindowsHookEx(old);
                    }
                    hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), None, 0).ok();
                    crate::diagnostics::record(
                        "mouse_hook",
                        if hook.is_some() {
                            "reinstalled"
                        } else {
                            "reinstall failed"
                        },
                    );
                    if hook.is_some() {
                        queue_cursor(current);
                        MOUSE_HOOK_LAST_EVENT_MS.store(hook_tick_ms(), Ordering::Relaxed);
                    }
                }
            } else {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if timer != 0 {
            let _ = KillTimer(None, timer);
        }
        if let Some(hook) = hook {
            let _ = UnhookWindowsHookEx(hook);
        }
    }
}

/// Top-edge hover-intent delay in milliseconds. `0` disables the gate so the
/// notch reveals the moment the band is touched.
pub(crate) fn parse_notch_edge_delay_ms(raw: Option<&str>) -> i64 {
    raw.and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(TOP_EDGE_DWELL_MS)
        .clamp(0, 2000)
}

/// Top-edge hover-intent delay in milliseconds. `0` disables the gate so the
/// notch reveals the moment the band is touched (the pre-fix behavior).
fn top_edge_dwell_ms(app_handle: &AppHandle) -> i64 {
    parse_notch_edge_delay_ms(
        crate::utils::get_setting_str(app_handle, "bloom-notch-edge-delay").as_deref(),
    )
}

/// True when `(cursor_x, cursor_y)` lies inside the primary monitor's top-edge
/// hot band. Shared by the WebView dwell gate, hit-testing continuity, and the
/// hosted native notch.
pub(crate) fn in_top_edge_band_for_bounds(
    cursor_x: i32,
    cursor_y: i32,
    mon_x: i32,
    mon_y: i32,
    mon_w: i32,
    scale: f64,
) -> bool {
    cursor_y <= (mon_y + (TOP_EDGE_BAND_PX * scale) as i32)
        && cursor_x >= mon_x
        && cursor_x <= (mon_x + mon_w)
}

/// Pure dwell-state step shared by the WebView watchdog and hosted native
/// notch top-edge monitor.
pub(crate) fn step_top_edge_dwell(
    enter_ms: &mut i64,
    armed: &mut bool,
    in_band: bool,
    dwell_ms: i64,
    now_ms: i64,
) -> bool {
    if !in_band {
        *enter_ms = 0;
        *armed = false;
        return false;
    }
    if *armed {
        return true;
    }
    if dwell_ms <= 0 {
        *armed = true;
        return true;
    }
    if *enter_ms == 0 {
        *enter_ms = now_ms;
        return false;
    }
    if now_ms - *enter_ms >= dwell_ms {
        *armed = true;
        return true;
    }
    false
}

/// True when the cursor sits inside the top-edge hot band on the primary
/// monitor. Shared by the dwell gate and top-edge hit-testing continuity.
fn in_top_edge_band(cursor: windows::Win32::Foundation::POINT, scale: f64) -> bool {
    let (mon_x, mon_y) = MH_CACHED_MON_POS
        .lock()
        .ok()
        .and_then(|g| *g)
        .unwrap_or((0, 0));
    let mon_w = MH_CACHED_MON_SIZE
        .lock()
        .ok()
        .and_then(|g| *g)
        .map(|s| s.0 as i32)
        .unwrap_or(1920);

    in_top_edge_band_for_bounds(cursor.x, cursor.y, mon_x, mon_y, mon_w, scale)
}

/// True once the cursor has stayed inside the top band long enough to count as
/// a deliberate reveal. Mere contact does not arm: a pass through the top strip
/// on the way to a maximized window's tab/title-bar controls must not peek the
/// notch. Leaving the band disarms and restarts the clock.
///
/// The mouse hook only fires on movement, so `setup_top_edge_watchdog` also
/// calls this while a dwell is pending so it can complete on a stationary
/// cursor.
fn top_edge_armed_for(
    app_handle: &AppHandle,
    cursor: windows::Win32::Foundation::POINT,
    now: i64,
    scale: f64,
) -> bool {
    let in_band = in_top_edge_band(cursor, scale);
    let dwell_ms = top_edge_dwell_ms(app_handle);
    let mut enter = MH_TOP_EDGE_ENTER_MS.load(Ordering::Relaxed);
    let mut armed = MH_TOP_EDGE_ARMED.load(Ordering::Relaxed);
    let next = step_top_edge_dwell(&mut enter, &mut armed, in_band, dwell_ms, now);
    MH_TOP_EDGE_ENTER_MS.store(enter, Ordering::Relaxed);
    MH_TOP_EDGE_ARMED.store(armed, Ordering::Relaxed);
    next
}

/// Hover + click-through state for the notch window. Shared by the mouse hook
/// (on movement) and the top-edge watchdog (to finish a stationary dwell).
fn update_main_interaction(
    app_handle: &AppHandle,
    cursor: windows::Win32::Foundation::POINT,
    now: i64,
    fg_fs: bool,
) {
    let Some(main_win) = app_handle.get_webview_window("main") else {
        return;
    };
    if !main_win.is_visible().unwrap_or(false) {
        return;
    }

    let in_notch_hover = NOTCH_IS_HOVERED.load(Ordering::Relaxed);
    let scale = main_win.scale_factor().unwrap_or(1.0);
    // The top-edge reveal exists only to bring a hidden notch on screen: it is
    // dwell-gated, and fixed mode (always visible) skips it entirely. This is
    // about showing the notch — the hit-testing continuity below is separate
    // and must stay immediate. Fullscreen retracts even a fixed notch, so the
    // dwell is the only way back to it there.
    let finder_hidden = crate::myfinder::hidden();
    let edge_armed = if finder_hidden
        || (!fg_fs
            && notch_mode_is_fixed(get_setting_str(app_handle, "bloom-notch-mode").as_deref()))
    {
        MH_TOP_EDGE_ENTER_MS.store(0, Ordering::Relaxed);
        MH_TOP_EDGE_ARMED.store(false, Ordering::Relaxed);
        false
    } else {
        top_edge_armed_for(app_handle, cursor, now, scale)
    };

    let mut is_notch_hovered = false;
    if edge_armed || in_notch_hover {
        is_notch_hovered = true;
        MH_TOPBAR_EXPIRY_MS.store(now + 500, Ordering::Relaxed);
    }

    // An OS file drag can only reach the webview's drop target when the
    // window is not click-through: WS_EX_TRANSPARENT hides the entire window
    // (and its webview children) from OLE hit-testing, which shows the
    // no-drop cursor and never emits drag events. Detect a held left button
    // so a drag over the notch can force interactivity.
    let drag_held = unsafe {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
        (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0
    };

    let mut is_click_interactive = false;
    let main_rect_val = MAIN_WINDOW_RECT.lock().ok().and_then(|g| *g);

    // One decision in both modes: the exact boxes the webview reported with
    // SetWindowRgn, which the frontend refreshes during motion and
    // hover-card animation. The previous fallback read NOTCH_RECT, a single
    // bounding box that goes stale mid-animation and ignores hover cards, so
    // click-through turned on while a painted surface was still under the
    // cursor. With MyDockFinder active this is unchanged: the same split
    // silhouette native clipping already uses.
    if let Some((position, _)) = main_rect_val {
        let finder = crate::myfinder::get_myfinder_state();
        let inside =
            crate::window_region::main_contains(cursor.x - position.x, cursor.y - position.y);
        let notch_visible = NOTCH_IS_VISIBLE.load(Ordering::Relaxed);
        // A held left button means a possible OS drag: OLE cannot hit-test a
        // click-through window, so the drag stays interactive while it is
        // over a painted box. A hidden MyDockFinder bar does not count.
        is_click_interactive = inside
            && (notch_visible || (drag_held && (!finder.available || !finder_hidden)));
        if inside && notch_visible {
            is_notch_hovered = true;
            MH_TOPBAR_EXPIRY_MS.store(now + 500, Ordering::Relaxed);
        }
    }

    let final_notch_hover = is_notch_hovered || now < MH_TOPBAR_EXPIRY_MS.load(Ordering::Relaxed);
    let prev = MH_LAST_TOP_EDGE_HOVER.load(Ordering::Relaxed);
    let new_val = if final_notch_hover { 1 } else { 0 };
    if prev != new_val {
        let _ = app_handle.emit("notch-edge-hover", final_notch_hover);
        MH_LAST_TOP_EDGE_HOVER.store(new_val, Ordering::Relaxed);
    }

    // An open dock menu no longer makes the notch take clicks: a press outside
    // the menu is caught by the mouse hook instead (see mouse_hook_proc).
    let final_ignore = !is_click_interactive;
    let prev_ignore = MH_LAST_MAIN_IGNORE.load(Ordering::Relaxed);
    let new_ignore = if final_ignore { 1 } else { 0 };
    if prev_ignore != new_ignore {
        // Z-order re-assertion is a synchronous window operation; skip it
        // while a drag may be active, where it can visibly hitch the drag.
        if !drag_held {
            if let Ok(hwnd) = main_win.hwnd() {
                re_assert_topmost(frame_hwnd(hwnd));
            }
        }
        MH_LAST_MAIN_IGNORE.store(new_ignore, Ordering::Relaxed);
        // Once the window is click-through the webview can never receive the
        // mouseleave that would clear its hover state (it may already have
        // missed it if the pointer left in the same frame). Tell it explicitly
        // or the notch stays expanded in peek/smart mode.
        if new_ignore == 1 && NOTCH_IS_HOVERED.swap(false, Ordering::Relaxed) {
            let _ = app_handle.emit("notch-pointer-left", ());
        }
    }
    // Keep the notch ahead of other topmost windows: a later HWND_TOPMOST
    // window (MyDockFinder's bar) can front it without any event reaching our
    // hooks. Cadence-gated and skipped while a drag may be active, where a
    // z-order change can visibly hitch the drag. Position is pinned to the
    // monitor's physical top edge on the same cadence: other paths (mode
    // switches, tao's own placement) can clamp it into the work area below a
    // top appbar.
    if !drag_held && now - MH_LAST_TOPMOST_ASSERT_MS.load(Ordering::Relaxed) >= 2000 {
        MH_LAST_TOPMOST_ASSERT_MS.store(now, Ordering::Relaxed);
        if let Ok(hwnd) = main_win.hwnd() {
            pin_main_to_monitor_top(&main_win, hwnd);
            re_assert_topmost(frame_hwnd(hwnd));
        }
    }
    // Applied on every update, not only on a change: it writes only when the
    // window's actual style differs, so it also repairs a style that tao
    // rewrote behind the cache's back.
    if let Ok(hwnd) = main_win.hwnd() {
        set_click_through(frame_hwnd(hwnd), final_ignore);
    }
}

/// Keeps notch hit-testing fresh while the cursor is stationary: completes a
/// pending top-edge dwell, forces interactivity during a held-button drag, and
/// catches boundary crossings the movement-only hook misses (so the click-
/// through flip — and its hover-clear — always happens).
fn setup_top_edge_watchdog(app_handle: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(TOP_EDGE_POLL_MS));
        if CAPTURE_UI_ACTIVE.load(Ordering::Relaxed) || SHUTTING_DOWN.load(Ordering::Relaxed) {
            continue;
        }
        let mut pt = windows::Win32::Foundation::POINT::default();
        if unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) }.is_err() {
            continue;
        }
        let fg_fs = CURRENT_FOREGROUND_FULLSCREEN.load(Ordering::Relaxed);
        update_main_interaction(&app_handle, pt, now_ms(), fg_fs);
    });
}

unsafe extern "system" fn mouse_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
    if code >= 0 && wparam.0 == WM_MOUSEMOVE as usize && !SHUTTING_DOWN.load(Ordering::Relaxed) {
        let cursor = (*(lparam.0 as *const MSLLHOOKSTRUCT)).pt;
        queue_cursor(cursor);
        MOUSE_HOOK_LAST_EVENT_MS.store(hook_tick_ms(), Ordering::Relaxed);
    }
    // Start closes itself on the press of a click outside it, the dock's
    // Start button included, before that click reaches Bloom. The hook sees
    // the press first, so it records whether Start was open for the click to
    // use. A cheap foreground check, and only on presses.
    if code >= 0 && wparam.0 == WM_LBUTTONDOWN as usize {
        START_OPEN_AT_PRESS.store(crate::commands::is_start_menu_open(), Ordering::Relaxed);
    }
    }));
    CallNextHookEx(None, code, wparam, lparam)
}

fn process_mouse_position(app_handle: &AppHandle, cursor: windows::Win32::Foundation::POINT) {
    if SHUTTING_DOWN.load(Ordering::Relaxed) {
        return;
    }
    let now = now_ms();
    {
        // While a capture UI (Snipping Tool) is up, Bloom is fully
        // click-through and skipped entirely so the tool owns the screen.
        if CAPTURE_UI_ACTIVE.load(Ordering::Relaxed) {
            if let Some(hwnd) = app_handle
                .get_webview_window("main")
                .and_then(|w| w.hwnd().ok())
            {
                set_click_through(hwnd, true);
            }
            MH_LAST_MAIN_IGNORE.store(1, Ordering::Relaxed);

            if MH_LAST_OV_IGNORE.load(Ordering::Relaxed) != 1 {
                if let Some(hwnd) = app_handle
                    .get_webview_window("overlay")
                    .and_then(|w| w.hwnd().ok())
                {
                    set_click_through(hwnd, true);
                }
                MH_LAST_OV_IGNORE.store(1, Ordering::Relaxed);
            }

            if MH_LAST_TOP_EDGE_HOVER.swap(0, Ordering::Relaxed) != 0 {
                let _ = app_handle.emit("notch-edge-hover", false);
            }
            return;
        }

        // Refresh cached monitor info every 1s
        if now - MH_LAST_MONITOR_UPDATE_MS.load(Ordering::Relaxed) > 1000 {
            if let Ok(Some(monitor)) = app_handle.primary_monitor() {
                let pos = *monitor.position();
                let size = *monitor.size();
                *MH_CACHED_MON_POS.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((pos.x, pos.y));
                *MH_CACHED_MON_SIZE.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((size.width, size.height));
                MH_LAST_MONITOR_UPDATE_MS.store(now, Ordering::Relaxed);
            }
        }

        let cached_pos = MH_CACHED_MON_POS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or((0, 0));
        let cached_size = MH_CACHED_MON_SIZE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or((1920, 1080));
        let mon_x = cached_pos.0;
        let mon_y = cached_pos.1;
        let mon_w = cached_size.0 as i32;
        let mon_h = cached_size.1 as i32;

        let fg_fs = CURRENT_FOREGROUND_FULLSCREEN.load(Ordering::Relaxed);

        // --- Main (TopBar) Interaction ---
        update_main_interaction(app_handle, cursor, now, fg_fs);

        // Expanded per-app volume mixer (if open) — the reported rect covers
        // the notch plus panel, so it keeps the card alive and clickable.
        let mixer_rect = volume_mixer_physical_rect_for(app_handle);
        let in_mixer = mixer_rect.is_some_and(|(rx, ry, rw, rh)| {
            cursor.x >= rx && cursor.x <= rx + rw && cursor.y >= ry && cursor.y <= ry + rh
        });

        // --- Right Edge (Volume + Brightness controls) ---
        // Both controls live on one card hanging off the right edge; the left
        // edge reveals nothing.
        if !fg_fs {
            let at_right_edge =
                right_edge_band(cursor, (mon_x, mon_y), (mon_w as u32, mon_h as u32));

            // The collapsed card extends past the 8px edge band, so once the
            // edge hover is established, keep it alive while the cursor is
            // over the card too (otherwise pausing on the mixer button lets
            // the hover expire and the HUD hides mid-click).
            let over_card = !at_right_edge
                && !in_mixer
                && MH_LAST_CONTROLS_EDGE_HOVER.load(Ordering::Relaxed) != 0
                && app_handle
                    .primary_monitor()
                    .ok()
                    .flatten()
                    .is_some_and(|m| {
                        let bloom_scale = crate::utils::get_bloom_scale(app_handle);
                        let (nx, ny, nw, nh) = controls_card_physical_rect(
                            (m.position().x, m.position().y),
                            (m.size().width, m.size().height),
                            m.scale_factor() * bloom_scale,
                            controls_card_columns(app_handle),
                        );
                        cursor.x >= nx
                            && cursor.x <= nx + nw
                            && cursor.y >= ny
                            && cursor.y <= ny + nh
                    });

            if at_right_edge || in_mixer || over_card {
                MH_CONTROLS_EXPIRY_MS.store(now + 500, Ordering::Relaxed);
            }

            let final_hover = now < MH_CONTROLS_EXPIRY_MS.load(Ordering::Relaxed);
            let prev = MH_LAST_CONTROLS_EDGE_HOVER.load(Ordering::Relaxed);
            let new_val = if final_hover { 1 } else { 0 };
            if prev != new_val {
                let _ = app_handle.emit("controls-edge-hover", final_hover);
                MH_LAST_CONTROLS_EDGE_HOVER.store(new_val, Ordering::Relaxed);
            }
        } else {
            let prev = MH_LAST_CONTROLS_EDGE_HOVER.load(Ordering::Relaxed);
            if prev != 0 {
                let _ = app_handle.emit("controls-edge-hover", false);
                MH_LAST_CONTROLS_EDGE_HOVER.store(0, Ordering::Relaxed);
            }
        }

        // --- Overlay cursor passthrough ---
        if let Some(ov_win) = app_handle.get_webview_window("overlay") {
            if fg_fs {
                let prev = MH_LAST_OV_IGNORE.load(Ordering::Relaxed);
                if let Ok(hwnd) = ov_win.hwnd() {
                    if prev != 1 {
                        re_assert_topmost(hwnd);
                    }
                    set_click_through(hwnd, true);
                }
                MH_LAST_OV_IGNORE.store(1, Ordering::Relaxed);
            } else {
                // The overlay applies `bloom-scale` as CSS zoom, so the cards
                // are larger than 42x196 CSS px for non-default scales.
                let bloom_scale = crate::utils::get_bloom_scale(app_handle);
                let over_controls = in_mixer
                    || if let Ok(Some(m)) = ov_win.primary_monitor() {
                        let (nx, ny, nw, nh) = controls_card_physical_rect(
                            (m.position().x, m.position().y),
                            (m.size().width, m.size().height),
                            m.scale_factor() * bloom_scale,
                            controls_card_columns(app_handle),
                        );
                        cursor.x >= nx
                            && cursor.x <= nx + nw
                            && cursor.y >= ny
                            && cursor.y <= ny + nh
                    } else {
                        false
                    };

                let should_ignore = !over_controls;
                let prev = MH_LAST_OV_IGNORE.load(Ordering::Relaxed);
                let new_val = if should_ignore { 1 } else { 0 };
                if prev != new_val {
                    if let Ok(hwnd) = ov_win.hwnd() {
                        re_assert_topmost(hwnd);
                    }
                    MH_LAST_OV_IGNORE.store(new_val, Ordering::Relaxed);
                }
                // Every update, as for the notch and dock.
                if let Ok(hwnd) = ov_win.hwnd() {
                    set_click_through(hwnd, should_ignore);
                }
            }
        }
    }
}

pub fn trigger_app_scan() {
    if IS_SCANNING.load(Ordering::Relaxed) {
        return;
    }
    IS_SCANNING.store(true, Ordering::Relaxed);

    std::thread::spawn(|| {
        use windows::Win32::System::Com::{
            CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
        };
        use windows::Win32::UI::Shell::{
            FOLDERID_AppsFolder, IEnumIDList, ILCombine, ILFree, IShellFolder, SHGetDesktopFolder,
            SHGetKnownFolderIDList, SHGetNameFromIDList, SIGDN_DESKTOPABSOLUTEPARSING,
            SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY, SIGDN_URL,
        };
        let mut apps = Vec::new();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            // Use a scope to ensure COM objects are dropped before CoUninitialize
            {
                if let Ok(pidl_apps) = SHGetKnownFolderIDList(&FOLDERID_AppsFolder, 0, None) {
                    if let Ok(desktop) = SHGetDesktopFolder() {
                        if let Ok(apps_folder) =
                            desktop.BindToObject::<_, IShellFolder>(pidl_apps, None)
                        {
                            let mut enum_id: Option<IEnumIDList> = None;
                            let res = apps_folder.EnumObjects(
                                HWND(std::ptr::null_mut()),
                                (windows::Win32::UI::Shell::SHCONTF_FOLDERS.0
                                    | windows::Win32::UI::Shell::SHCONTF_NONFOLDERS.0)
                                    as u32,
                                &mut enum_id,
                            );

                            if res.is_ok() {
                                if let Some(enum_id) = enum_id {
                                    // Must be a real array the enumerator can write into;
                                    // `&mut [pidl_item]` would write into a temporary copy.
                                    let mut pidl_buf: [*mut windows::Win32::UI::Shell::Common::ITEMIDLIST; 1] =
										[std::ptr::null_mut()];
                                    let mut fetched = 0;
                                    while enum_id.Next(&mut pidl_buf, Some(&mut fetched)).is_ok()
                                        && fetched > 0
                                    {
                                        let pidl_item = pidl_buf[0];
                                        pidl_buf[0] = std::ptr::null_mut();
                                        if pidl_item.is_null() {
                                            continue;
                                        }

                                        // Child PIDLs from EnumObjects are relative; SHGetNameFromIDList
                                        // needs an absolute PIDL, otherwise every call fails with E_INVALIDARG.
                                        let absolute_pidl = ILCombine(
                                            Some(pidl_apps as *const _),
                                            Some(pidl_item as *const _),
                                        );
                                        if absolute_pidl.is_null() {
                                            CoTaskMemFree(Some(pidl_item as *const _));
                                            continue;
                                        }

                                        let name = if let Ok(n_ptr) =
                                            SHGetNameFromIDList(absolute_pidl, SIGDN_NORMALDISPLAY)
                                        {
                                            let s = String::from_utf16_lossy(
                                                windows::core::PCWSTR(n_ptr.0).as_wide(),
                                            );
                                            CoTaskMemFree(Some(n_ptr.0 as *const _));
                                            s
                                        } else {
                                            "Unknown".to_string()
                                        };

                                        // Parsing name: a full exe path for Win32 apps, an
                                        // AppUserModelID for packaged apps (Store/UWP/PWAs).
                                        let path = if let Ok(p_ptr) = SHGetNameFromIDList(
                                            absolute_pidl,
                                            SIGDN_DESKTOPABSOLUTEPARSING,
                                        ) {
                                            let s = String::from_utf16_lossy(
                                                windows::core::PCWSTR(p_ptr.0).as_wide(),
                                            );
                                            CoTaskMemFree(Some(p_ptr.0 as *const _));
                                            s
                                        } else if let Ok(p_ptr) =
                                            SHGetNameFromIDList(absolute_pidl, SIGDN_FILESYSPATH)
                                        {
                                            let s = String::from_utf16_lossy(
                                                windows::core::PCWSTR(p_ptr.0).as_wide(),
                                            );
                                            CoTaskMemFree(Some(p_ptr.0 as *const _));
                                            s
                                        } else if let Ok(p_ptr) =
                                            SHGetNameFromIDList(absolute_pidl, SIGDN_URL)
                                        {
                                            let s = String::from_utf16_lossy(
                                                windows::core::PCWSTR(p_ptr.0).as_wide(),
                                            );
                                            CoTaskMemFree(Some(p_ptr.0 as *const _));
                                            s
                                        } else {
                                            name.clone()
                                        };

                                        if is_launchable_entry(&name, &path) {
                                            // AUMIDs have no executable of their own; storing the
                                            // whole id here would make exe-name matching think any
                                            // browser window belongs to this app.
                                            let executable =
                                                if path.contains('\\') || path.contains('/') {
                                                    std::path::Path::new(&path)
                                                        .file_name()
                                                        .and_then(|n| n.to_str())
                                                        .map(|s| s.to_string())
                                                } else {
                                                    None
                                                };
                                            apps.push(AppInfo {
                                                name,
                                                path,
                                                icon: None,
                                                is_running: false,
                                                hwnd: None,
                                                executable,
                                                all_hwnds: None,
                                            });
                                        }
                                        ILFree(Some(absolute_pidl as *const _));
                                        CoTaskMemFree(Some(pidl_item as *const _));
                                    }
                                }
                            }
                        }
                    }
                    CoTaskMemFree(Some(pidl_apps as *const _));
                }
            } // Close COM scope
            CoUninitialize();
        }

        // Scan Start Menu .lnk shortcuts (depth-limited, no .exe scanning)
        // This catches Win32 apps that FOLDERID_AppsFolder may miss
        let mut start_menu_dirs: Vec<String> = Vec::new();
        if let Ok(programdata) = std::env::var("PROGRAMDATA") {
            start_menu_dirs.push(format!(
                r"{}\Microsoft\Windows\Start Menu\Programs",
                programdata
            ));
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            start_menu_dirs.push(format!(
                r"{}\Microsoft\Windows\Start Menu\Programs",
                appdata
            ));
        }

        // Shortcut resolution uses IShellLinkW, which needs COM on this thread.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        for dir in &start_menu_dirs {
            let root = std::path::Path::new(dir);
            if root.exists() {
                collect_shortcuts(root, &mut apps, 0);
            }
        }
        unsafe {
            CoUninitialize();
        }

        if let Some(c) = INSTALLED_APPS_CACHE.get() {
            if let Ok(mut lock) = c.lock() {
                *lock = apps;
            }
        }
        IS_SCANNING.store(false, Ordering::Relaxed);
        // Pinned dock items saved under their executable's name pick up their
        // Start menu name once this list exists (see refresh_pinned_names).
        if let Some(app) = crate::state::DISPLAY_MONITOR_HANDLE.get() {
            let _ = app.emit("installed-apps-updated", ());
        }
    });
}

/// Filters out shell entries that are not real launchable apps (web links,
/// documents, protocol handlers, helpers) so the add-app list stays clean.
fn is_launchable_entry(name: &str, path: &str) -> bool {
    if name.is_empty() || name == "Unknown" || is_helper_name(name) {
        return false;
    }
    let lower = path.to_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file:")
        || lower.starts_with("steam:")
        || lower.starts_with("::{")
        || (lower.starts_with("shell:") && !lower.starts_with("shell:appsfolder"))
    {
        return false;
    }
    true
}

/// Companion/helper entries nobody pins: uninstallers, installers, help and
/// documentation, troubleshooters. Matched on whole words only — substring
/// matching would nuke legit names like "Helper" or "Remover".
fn is_helper_name(name: &str) -> bool {
    const HELPER_WORDS: &[&str] = &[
        "uninstall",
        "uninstaller",
        "installer",
        "setup",
        "help",
        "readme",
        "manual",
        "documentation",
        "troubleshoot",
        "troubleshooting",
        "repair",
    ];
    let lower = name.to_lowercase();
    if lower.contains("release notes") {
        return true;
    }
    lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|token| HELPER_WORDS.contains(&token))
}

fn collect_shortcuts(dir: &std::path::Path, apps: &mut Vec<AppInfo>, depth: i32) {
    if depth > 3 {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_shortcuts(&path, apps, depth + 1);
            } else if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
            {
                let name = path.file_stem().unwrap().to_string_lossy().to_string();
                if is_helper_name(&name) || name.starts_with("Install") {
                    continue;
                }

                // Keep the .lnk itself: its args identify PWAs and arguments must be
                // passed through when launching. The resolved target is stored as the
                // executable name so pinned entries still match running windows.
                let path_str = path.to_string_lossy().to_string();
                let executable =
                    crate::utils::resolve_shortcut(&path_str).and_then(|(target, _args)| {
                        let file = std::path::Path::new(&target)
                            .file_name()
                            .and_then(|n| n.to_str())?
                            .to_string();
                        // UWP shortcuts launch explorer.exe with a shell:AppsFolder argument;
                        // storing that would wrongly match File Explorer windows.
                        if file.eq_ignore_ascii_case("explorer.exe") {
                            None
                        } else {
                            Some(file)
                        }
                    });

                if !apps.iter().any(|a| a.name == name || a.path == path_str) {
                    apps.push(AppInfo {
                        name,
                        path: path_str,
                        icon: None,
                        is_running: false,
                        hwnd: None,
                        executable,
                        all_hwnds: None,
                    });
                }
            }
        }
    }
}

pub fn sync_overlays(app: &AppHandle) {
    // Don't reposition while splash is playing
    if crate::state::OVERLAY_IN_SPLASH.load(Ordering::Relaxed) {
        return;
    }
    // Full-screen overlay — notches render at left/right edges via CSS
    // The window covers the entire primary monitor so it never needs repositioning
    if let Some(ov_win) = app.get_webview_window("overlay") {
        if let Ok(Some(monitor)) = ov_win.primary_monitor() {
            let size = monitor.size();
            let pos = monitor.position();
            let _ = ov_win.set_position(tauri::PhysicalPosition::new(pos.x, pos.y));
            let _ = ov_win.set_size(tauri::PhysicalSize::new(size.width, size.height));
        }
        if let Ok(hwnd) = ov_win.hwnd() {
            re_assert_topmost(hwnd);
        }
    }
}

/// Serializes main AppBar register/unregister decisions. Mode switches and
/// display/power events can otherwise interleave between reading the notch mode
/// and applying it, leaving the reservation in the wrong state until the next
/// reconcile.
static MAIN_APPBAR_LOCK: Mutex<()> = Mutex::new(());

fn lock_main_appbar() -> std::sync::MutexGuard<'static, ()> {
    MAIN_APPBAR_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Apply a reservation decision to the main window. Callers must hold
/// `MAIN_APPBAR_LOCK`.
fn set_main_appbar_reservation(main_win: tauri::WebviewWindow, _reserve: bool) {
    // `notch_mode_reserves_work_area` decides `_reserve` and is always false:
    // the notch must overlay top appbars, so the reservation is always released
    // and the window pinned to the monitor's physical top edge.
    if let Ok(hwnd) = main_win.hwnd() {
        // Ask the shell to remove the reservation unconditionally: the flag
        // may look clean while the shell still holds the strip.
        unregister_appbar_native(hwnd);
        MAIN_APPBAR_REGISTERED.store(false, Ordering::Relaxed);
        pin_main_to_monitor_top(&main_win, hwnd);
        re_assert_topmost(frame_hwnd(hwnd));
    }
}

/// The primary monitor's physical rect — MONITORINFO.rcMonitor, never the
/// work area: a Monitor::position()/size() that reflects the work area would
/// land the notch below a top appbar (the very bug this fixes).
pub(crate) fn primary_monitor_rc() -> Option<windows::Win32::Foundation::RECT> {
    unsafe {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
        };
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return None;
        }
        Some(mi.rcMonitor)
    }
}

/// Where the main window's top-left corner belongs. A taskbar host surface
/// owns the position (the observed slot); every other surface — MyFinder or
/// standalone — keeps the centred notch target on the primary monitor's
/// physical top edge.
fn main_anchor_target(main_win: &tauri::WebviewWindow) -> Option<(i32, i32)> {
    if let Some((x, y)) = crate::taskbar::anchor_target() {
        return Some((x, y));
    }
    // A monitor-sized taskbar frame must be centred on the notch canvas it is
    // about to restore to, not on its current width, so leaving the taskbar
    // lands in one frame instead of jumping on the next worker pass.
    let width = crate::taskbar::restore_size()
        .map(|(w, _)| w)
        .or_else(|| main_win.outer_size().ok().map(|size| size.width as i32))?;
    let rc = primary_monitor_rc()?;
    Some(notch_top_left(
        rc.left,
        rc.top,
        rc.right - rc.left,
        width,
    ))
}

/// The visible top-level frame: `WebviewWindow::hwnd()` can resolve to a
/// child host (the webview controller) rather than the 'Tauri Window' the
/// user sees, so find our own process's visible frame by enumeration.
fn main_frame_hwnd() -> Option<windows::Win32::Foundation::HWND> {
    unsafe {
        use windows::core::BOOL;
        use windows::Win32::Foundation::{HWND, LPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
        };
        struct Ctx {
            pid: u32,
            found: HWND,
        }
        unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            let ctx = &mut *(lp.0 as *mut Ctx);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == ctx.pid && IsWindowVisible(hwnd).as_bool() {
                let mut cls = [0u16; 64];
                let cn = GetClassNameW(hwnd, &mut cls) as usize;
                if String::from_utf16_lossy(&cls[..cn]) == "Tauri Window" {
                    let mut t = [0u16; 128];
                    let tn = GetWindowTextW(hwnd, &mut t) as usize;
                    if String::from_utf16_lossy(&t[..tn]) == "bloom" {
                        ctx.found = hwnd;
                        return BOOL(0);
                    }
                }
            }
            BOOL(1)
            }))
            .unwrap_or(BOOL(0))
        }
        let mut ctx = Ctx {
            pid: std::process::id(),
            found: HWND::default(),
        };
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut _ as isize));
        if ctx.found.0.is_null() {
            None
        } else {
            Some(ctx.found)
        }
    }
}

fn pin_main_to_monitor_top(
    main_win: &tauri::WebviewWindow,
    hwnd: windows::Win32::Foundation::HWND,
) {
    // hwnd() may resolve to a child host rather than the visible frame —
    // pin the frame we can enumerate, falling back to the root ancestor.
    let enum_hwnd = main_frame_hwnd();
    let root_hwnd = unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GA_ROOT};
        GetAncestor(hwnd, GA_ROOT)
    };
    crate::diagnostics::record(
        "main_appbar",
        &format!(
            "hwnd-resolve: raw={:p} root={:p} enum={:?}",
            hwnd.0,
            root_hwnd.0,
            enum_hwnd.map(|h| format!("{:p}", h.0)),
        ),
    );
    let hwnd = enum_hwnd.unwrap_or_else(|| {
        if root_hwnd.0.is_null() {
            hwnd
        } else {
            root_hwnd
        }
    });
    MAIN_PIN_HWND.store(hwnd.0 as usize, Ordering::Relaxed);
    let Some((x, y)) = main_anchor_target(main_win) else {
        return;
    };
    // Taskbar mode uses the whole monitor as its canvas, so the dropdown can
    // show every row without scrolling; leaving the taskbar restores the
    // notch's own frame size captured at startup.
    let desired = crate::taskbar::anchor_size().or_else(crate::taskbar::restore_size);
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
        };
        let mut before = windows::Win32::Foundation::RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut before);
        let resize = desired.is_some_and(|(w, h)| {
            before.right - before.left != w || before.bottom - before.top != h
        });
        let (w, h) = desired.unwrap_or((0, 0));
        let flags = if resize {
            SWP_NOZORDER | SWP_NOACTIVATE
        } else {
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE
        };
        let ok = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            if resize { w } else { 0 },
            if resize { h } else { 0 },
            flags,
        );
        let mut after = windows::Win32::Foundation::RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut after);
        crate::diagnostics::record(
            "main_appbar",
            &format!(
                "pin: hwnd={:p} target={x},{y} ok={ok:?} before={},{}-{},{} after={},{}-{},{}",
                hwnd.0,
                before.left,
                before.top,
                before.right,
                before.bottom,
                after.left,
                after.top,
                after.right,
                after.bottom,
            ),
        );
    }
}

/// Whether the notch's top strip should currently be reserved as an AppBar.
/// Never: an ABE_TOP AppBar is clamped below any earlier top appbar —
/// MyDockFinder's 24 px bar pushed the notch down to y = 24 — so the notch
/// must sit on the monitor's physical top edge without asking the shell for
/// space.
fn notch_mode_reserves_work_area(_mode: Option<&str>) -> bool {
    false
}

/// Shipped `bloom-notch-mode` configuration values (`auto-hide` is a legacy
/// alias for `smart`; missing or unknown values default to `fixed`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum NotchMode {
    #[default]
    Fixed,
    Smart,
    Peek,
}

/// Parses `bloom-notch-mode` matching `App.tsx` and `SETTINGS.md`.
pub(crate) fn parse_notch_mode(raw: Option<&str>) -> NotchMode {
    match raw {
        Some("smart") | Some("auto-hide") => NotchMode::Smart,
        Some("peek") => NotchMode::Peek,
        _ => NotchMode::Fixed,
    }
}

/// Classified foreground state relevant to notch visibility and overlap rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ForegroundState {
    /// Exclusive D3D fullscreen covers the primary monitor (`SHQueryUserNotificationState == 3`).
    pub exclusive_hidden: bool,
    /// Borderless/fullscreen window covers the primary monitor.
    pub fullscreen: bool,
    /// Primary monitor maximized/fullscreen app or window intersecting the collapsed notch band.
    pub overlapped: bool,
}

/// Pure foreground-window geometry and style classifier shared between the
/// WebView system worker and hosted native notch controller.
#[allow(clippy::too_many_arguments)]
pub(crate) fn classify_window_overlap(
    is_known_shell: bool,
    is_transient: bool,
    is_primary: bool,
    is_maximized: bool,
    has_caption: bool,
    window_rect: windows::Win32::Foundation::RECT,
    client_screen_rect: Option<windows::Win32::Foundation::RECT>,
    screen_rect: windows::Win32::Foundation::RECT,
    notch_band: Option<(i32, i32, i32)>,
) -> (bool, bool) {
    if is_known_shell || is_transient || !is_primary {
        return (false, false);
    }

    let is_maximized_standard = is_maximized && has_caption;
    let is_client_fullscreen = client_screen_rect.is_some_and(|client| {
        client.left <= screen_rect.left
            && client.top <= screen_rect.top
            && client.right >= screen_rect.right
            && client.bottom >= screen_rect.bottom
    });
    let is_matches_screen = window_rect.left <= screen_rect.left
        && window_rect.top <= screen_rect.top
        && window_rect.right >= screen_rect.right
        && window_rect.bottom >= screen_rect.bottom;

    // Truly fullscreen means client covers screen, OR window matches screen but
    // is not just a standard maximized window.
    let current_is_fs = (is_client_fullscreen || is_matches_screen) && !is_maximized_standard;

    let should_notch_overlap = if current_is_fs || is_maximized {
        true
    } else if let Some((n_left, n_right, trigger_y)) = notch_band {
        window_rect.left < n_right - 4
            && window_rect.right > n_left + 4
            && window_rect.top < trigger_y - 4
    } else {
        false
    };

    (current_is_fs, should_notch_overlap)
}

/// Stateful Z-order foreground sampler that preserves the last external window
/// while Bloom's own surfaces or native `#32768` popup menus momentarily hold focus.
pub(crate) struct ForegroundTracker {
    last_hwnd: HWND,
    last_fg_maximized: bool,
    is_known_shell: bool,
    last_meta_refresh: Instant,
}

impl Default for ForegroundTracker {
    fn default() -> Self {
        Self {
            last_hwnd: HWND(std::ptr::null_mut()),
            last_fg_maximized: false,
            is_known_shell: false,
            last_meta_refresh: Instant::now() - Duration::from_secs(5),
        }
    }
}

impl ForegroundTracker {
    pub(crate) fn poll(
        &mut self,
        my_process_id: u32,
        force_meta_refresh: bool,
        notch_band_for_screen: impl FnOnce(windows::Win32::Foundation::RECT) -> Option<(i32, i32, i32)>,
    ) -> (HWND, ForegroundState) {
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::Graphics::Gdi::{
            ClientToScreen, GetMonitorInfoA, MonitorFromWindow, MONITORINFO,
            MONITOR_DEFAULTTONEAREST,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            GetClientRect, GetForegroundWindow, GetWindowRect, IsIconic, IsWindow, IsZoomed,
            GWL_STYLE, WS_CAPTION, WS_MAXIMIZE,
        };

        unsafe {
            let mut hwnd = GetForegroundWindow();

            // Bloom's HUD and menus can briefly become the foreground
            // window while the user drags a control or right-clicks the
            // dock. Walking the Z-order from that window may select a
            // different app on every tick, making the smart dock flash.
            // Keep evaluating the last real foreground window until an
            // external app actually takes focus. Native popup menus use
            // the #32768 class and need the same treatment.
            let mut foreground_pid = 0u32;
            if !hwnd.is_invalid() {
                GetWindowThreadProcessId(hwnd, Some(&mut foreground_pid));
            }
            let mut foreground_class = [0u8; 256];
            let foreground_class_len = if hwnd.is_invalid() {
                0
            } else {
                windows::Win32::UI::WindowsAndMessaging::GetClassNameA(hwnd, &mut foreground_class)
            };
            let is_popup_menu = &foreground_class[..foreground_class_len as usize] == b"#32768";
            if (foreground_pid == my_process_id || is_popup_menu)
                && !self.last_hwnd.is_invalid()
                && IsWindow(Some(self.last_hwnd)).as_bool()
                && IsWindowVisible(self.last_hwnd).as_bool()
                && !IsIconic(self.last_hwnd).as_bool()
            {
                hwnd = self.last_hwnd;
            }

            // Find the first meaningful window for overlap detection.
            // We skip Bloom windows, invisible windows, minimized windows, and 'cloaked' system ghosts.
            // On systems with many top-level shell/helper windows, the app can be
            // far down the Z-order. Keep a generous bound, but never treat the
            // unchecked window at the bound as a valid foreground window.
            let mut check_count = 0;
            let mut found_window = false;
            while !hwnd.is_invalid() && check_count < 512 {
                let mut process_id = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut process_id));

                let mut class_name = [0u8; 256];
                let len =
                    windows::Win32::UI::WindowsAndMessaging::GetClassNameA(hwnd, &mut class_name);
                let class_str = std::str::from_utf8(&class_name[..len as usize]).unwrap_or("");

                let is_bloom = process_id == my_process_id || class_str.contains("Bloom");
                let is_popup_menu = class_str == "#32768";
                let is_visible = IsWindowVisible(hwnd).as_bool();
                let is_iconic = IsIconic(hwnd).as_bool();

                let mut cloaked = 0u32;
                let is_cloaked = DwmGetWindowAttribute(
                    hwnd,
                    windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
                    &mut cloaked as *mut _ as *mut _,
                    4,
                )
                .is_ok()
                    && cloaked != 0;

                let mut rect = RECT::default();
                let has_valid_rect = GetWindowRect(hwnd, &mut rect).is_ok()
                    && (rect.right - rect.left) > 0
                    && (rect.bottom - rect.top) > 0;

                if is_bloom
                    || is_popup_menu
                    || !is_visible
                    || is_iconic
                    || is_cloaked
                    || !has_valid_rect
                {
                    hwnd = windows::Win32::UI::WindowsAndMessaging::GetWindow(
                        hwnd,
                        windows::Win32::UI::WindowsAndMessaging::GW_HWNDNEXT,
                    )
                    .unwrap_or_default();
                    check_count += 1;
                } else {
                    found_window = true;
                    break;
                }
            }
            if !found_window {
                hwnd = HWND(std::ptr::null_mut());
            }

            let mut should_notch_overlap = false;
            let mut current_is_fs = false;

            // Cheap check every tick: the foreground hwnd doesn't change when
            // the user clicks maximize, so without this the adaptive dock
            // would wait for the 3s fallback recompute to react.
            let fg_is_maximized = !hwnd.is_invalid() && IsZoomed(hwnd).as_bool();
            let periodic_refresh =
                force_meta_refresh || self.last_meta_refresh.elapsed() >= Duration::from_secs(3);

            if !hwnd.is_invalid()
                && (hwnd != self.last_hwnd
                    || fg_is_maximized != self.last_fg_maximized
                    || periodic_refresh)
            {
                self.last_hwnd = hwnd;
                self.last_fg_maximized = fg_is_maximized;
                self.last_meta_refresh = Instant::now();
                let mut class_name = [0u8; 256];
                let len =
                    windows::Win32::UI::WindowsAndMessaging::GetClassNameA(hwnd, &mut class_name);
                let class_str = std::str::from_utf8(&class_name[..len as usize]).unwrap_or("");
                let mut text = [0u16; 512];
                let text_len =
                    windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut text);
                let title = String::from_utf16_lossy(&text[..text_len as usize]);

                let is_desktop = class_str == "Progman" || class_str == "WorkerW";
                let is_start_class =
                    class_str == "Windows.UI.Core.CoreWindow" || class_str == "SimpleWindow";
                let mut process_id = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut process_id));
                let is_start = is_start_class
                    && ((title == "Start" || title == "Search")
                        || is_start_menu_process(process_id));
                let is_shell = class_str == "Shell_TrayWnd"
                    || class_str == "Shell_SecondaryTrayWnd"
                    || is_start;

                self.is_known_shell = is_desktop || is_shell;
            }

            if !hwnd.is_invalid() {
                if self.is_known_shell {
                    current_is_fs = false;
                } else {
                    let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
                    let is_transient = (ex_style & WS_EX_TOOLWINDOW.0) != 0;

                    if !is_transient {
                        let mut rect = RECT::default();
                        let dwm_res = DwmGetWindowAttribute(
                            hwnd,
                            DWMWA_EXTENDED_FRAME_BOUNDS,
                            &mut rect as *mut _ as *mut _,
                            std::mem::size_of::<RECT>() as u32,
                        );
                        let has_rect = dwm_res.is_ok() || GetWindowRect(hwnd, &mut rect).is_ok();

                        if has_rect {
                            let h_monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                            let mut mi = MONITORINFO {
                                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                                ..Default::default()
                            };

                            if GetMonitorInfoA(h_monitor, &mut mi).as_bool() {
                                let screen_rect = mi.rcMonitor;
                                let is_primary = is_primary_monitor(mi.dwFlags);
                                let is_maximized =
                                    IsZoomed(hwnd).as_bool() || (style & WS_MAXIMIZE.0) != 0;
                                let has_caption = (style & WS_CAPTION.0) != 0;

                                let mut client_rect = RECT::default();
                                let client_screen_rect =
                                    if GetClientRect(hwnd, &mut client_rect).is_ok() {
                                        let mut top_left = POINT {
                                            x: client_rect.left,
                                            y: client_rect.top,
                                        };
                                        let mut bottom_right = POINT {
                                            x: client_rect.right,
                                            y: client_rect.bottom,
                                        };
                                        let _ = ClientToScreen(hwnd, &mut top_left);
                                        let _ = ClientToScreen(hwnd, &mut bottom_right);
                                        Some(RECT {
                                            left: top_left.x,
                                            top: top_left.y,
                                            right: bottom_right.x,
                                            bottom: bottom_right.y,
                                        })
                                    } else {
                                        None
                                    };

                                let notch_band = if is_primary {
                                    notch_band_for_screen(screen_rect)
                                } else {
                                    None
                                };
                                (current_is_fs, should_notch_overlap) = classify_window_overlap(
                                    false,
                                    false,
                                    is_primary,
                                    is_maximized,
                                    has_caption,
                                    rect,
                                    client_screen_rect,
                                    screen_rect,
                                    notch_band,
                                );
                            }
                        }
                    } else {
                        current_is_fs = false;
                    }
                }
            } else {
                self.last_hwnd = hwnd;
                current_is_fs = false;
                self.is_known_shell = false;
            }

            let exclusive_hidden = if hwnd.is_invalid() {
                false
            } else {
                crate::fullscreen::ForegroundProbe::from_hwnd(hwnd)
                    .map(|p| crate::fullscreen::notch_hidden_for(&p))
                    .unwrap_or(false)
            };

            (
                hwnd,
                ForegroundState {
                    exclusive_hidden,
                    fullscreen: current_is_fs,
                    overlapped: should_notch_overlap,
                },
            )
        }
    }
}

/// Fixed mode keeps the notch always visible, so the top-edge reveal has
/// nothing to reveal. An unset mode defaults to fixed, matching SETTINGS.md.
fn notch_mode_is_fixed(mode: Option<&str>) -> bool {
    parse_notch_mode(mode) == NotchMode::Fixed
}

/// Top-left corner for the notch on the primary monitor's physical rect
/// (`rcMonitor`), horizontally centred — never the work area, which a top
/// appbar can shrink.
fn notch_top_left(
    monitor_x: i32,
    monitor_y: i32,
    monitor_width: i32,
    window_width: i32,
) -> (i32, i32) {
    (
        monitor_x + (monitor_width - window_width).max(0) / 2,
        monitor_y,
    )
}

/// Bring the main AppBar registration in line with the configured notch mode.
///
/// `MAIN_APPBAR_REGISTERED` can drift from the setting: a DPI/scale change used
/// to register the window unconditionally, and subsequent power/display events
/// kept re-registering it from the stale flag, leaving the work-area gap in
/// smart/peek mode until restart (issue #109). Deciding from the mode makes
/// every re-registration path self-healing.
pub fn reconcile_main_appbar(app: &AppHandle) {
    let _guard = lock_main_appbar();
    let mode = get_setting_str(app, "bloom-notch-mode");
    if let Some(main_win) = app.get_webview_window("main") {
        set_main_appbar_reservation(main_win, notch_mode_reserves_work_area(mode.as_deref()));
    }
}

/// Apply an explicit mode to the main AppBar. `change_notch_mode` knows the
/// target mode even when the settings cache has not caught up yet, so it cannot
/// rely on a reconcile read.
pub fn apply_main_appbar_mode(app: &AppHandle, reserve: bool) {
    let _guard = lock_main_appbar();
    if let Some(main_win) = app.get_webview_window("main") {
        set_main_appbar_reservation(main_win, reserve);
    }
}

/// True when a top-level dialog is a Windows property sheet, detected by its
/// tab-control child. This is locale-independent, unlike matching the
/// "Properties" window title.
unsafe fn dialog_has_tab_control(hwnd: HWND) -> bool {
    unsafe extern "system" fn child_proc(child: HWND, lparam: LPARAM) -> BOOL {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let found = &mut *(lparam.0 as *mut bool);
        let mut class_name = [0u8; 64];
        let len = windows::Win32::UI::WindowsAndMessaging::GetClassNameA(child, &mut class_name);
        if std::str::from_utf8(&class_name[..len as usize]).unwrap_or("") == "SysTabControl32" {
            *found = true;
            return BOOL(0);
        }
        BOOL(1)
        }))
        .unwrap_or(BOOL(0))
    }

    let mut found = false;
    let _ = windows::Win32::UI::WindowsAndMessaging::EnumChildWindows(
        Some(hwnd),
        Some(child_proc),
        LPARAM(&mut found as *mut bool as isize),
    );
    found
}

/// True if another window that is on screen owns `hwnd`.
unsafe fn has_visible_owner(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GW_OWNER};
    GetWindow(hwnd, GW_OWNER)
        .is_ok_and(|owner| !owner.is_invalid() && IsWindowVisible(owner).as_bool())
}

pub unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
    let apps = &mut *(lparam.0 as *mut Vec<AppInfo>);

    if IsWindowVisible(hwnd).as_bool() {
        // DWM-cloaked windows are not actually on screen: closed/suspended UWP
        // apps keep a cloaked frame alive, and windows on other virtual desktops
        // are shell-cloaked. Neither belongs in the dock. IsWindowVisible stays
        // true for them, so this needs the DWM check.
        {
            let mut cloaked = 0u32;
            let size = std::mem::size_of::<u32>() as u32;
            if windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
                hwnd,
                windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
                &mut cloaked as *mut _ as *mut _,
                size,
            )
            .is_ok()
                && cloaked != 0
            {
                return true.into();
            }
        }

        let mut text = [0u16; 512];
        let len = windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut text);
        if len > 0 {
            let title = String::from_utf16_lossy(&text[..len as usize]);

            let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;

            // Basic filter for top-level app windows
            // We include windows without captions if they don't have the ToolWindow style,
            // as many games and modern apps (like Spotify/Valorant) lack WS_CAPTION.
            if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
                return true.into();
            }

            // Dialogs such as Find or Save As belong to the window that owns
            // them, as on the taskbar, so they don't show as windows of their
            // own. Some frameworks give the real main window a hidden owner;
            // those, and windows that ask for a taskbar button, still show.
            if (ex_style & WS_EX_APPWINDOW.0) == 0 && has_visible_owner(hwnd) {
                return true.into();
            }

            // Filter out system containers and background stuff
            if title == "Program Manager" || title == "Bloom" || title == "Bloom Dock" {
                return true.into();
            }

            let mut process_id = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut process_id));

            if let Ok(process_handle) =
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id)
            {
                let mut path_buf = [0u16; 1024];
                let mut path_len = path_buf.len() as u32;
                if QueryFullProcessImageNameW(
                    process_handle,
                    PROCESS_NAME_WIN32,
                    windows::core::PWSTR(path_buf.as_mut_ptr()),
                    &mut path_len,
                )
                .is_ok()
                {
                    let path = String::from_utf16_lossy(&path_buf[..path_len as usize]);
                    let lowercase_path = path.to_lowercase();

                    let mut class_name = [0u8; 256];
                    let class_len = windows::Win32::UI::WindowsAndMessaging::GetClassNameA(
                        hwnd,
                        &mut class_name,
                    );
                    let window_class =
                        std::str::from_utf8(&class_name[..class_len as usize]).unwrap_or("");

                    // Explorer hosts folder windows (CabinetWClass/ExploreWClass) and
                    // shell property sheets (`#32770` dialogs that contain a tab
                    // control). Both are tracked so the Properties window shows up
                    // under the File Explorer dock item.
                    let is_explorer_window = window_class == "CabinetWClass"
                        || window_class == "ExploreWClass"
                        || (window_class == "#32770" && dialog_has_tab_control(hwnd));

                    // Filter out Bloom itself (except the Settings window) and some common background processes
                    if (lowercase_path.contains("bloom.exe") && title != "Settings")
                        || lowercase_path.contains("conhost.exe")
                        || (lowercase_path.contains("explorer.exe") && !is_explorer_window)
                        || lowercase_path.contains("shellexperiencehost.exe")
                        || lowercase_path.contains("searchhost.exe")
                        || lowercase_path.contains("textinputhost.exe")
                        || (lowercase_path.contains("applicationframehost.exe")
                            && window_class != "ApplicationFrameWindow")
                    {
                        let _ = CloseHandle(process_handle);
                        return true.into();
                    }

                    let name = Path::new(&path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&title)
                        .replace(".exe", "");

                    let exe_name = Path::new(&path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|s| s.to_string());

                    // The visible top-level window of a UWP app is the
                    // ApplicationFrameWindow owned by ApplicationFrameHost.exe; the
                    // app's own Windows.UI.Core.CoreWindow is a separate top-level
                    // window and not the one users interact with. The frame carries
                    // the title and package identity, so track it and skip the inner
                    // core window to avoid duplicate dock items.
                    let is_uwp_core_window = window_class == "Windows.UI.Core.CoreWindow";
                    let is_uwp_frame = window_class == "ApplicationFrameWindow";

                    let is_browser_host = lowercase_path.contains("msedge.exe")
                        || lowercase_path.contains("chrome.exe")
                        || lowercase_path.contains("brave.exe");

                    // A browser window and an installed PWA running under the same
                    // browser can share a title, so the title alone cannot tell them
                    // apart. The window's AppUserModelID can: PWA windows carry a web
                    // app id (or a package id for Store-installed PWAs), while regular
                    // browser windows only carry the browser itself ("MSEdge", "Chrome",
                    // "Brave", ...). A missing id falls back to the title so unusual
                    // hosts keep the previous behaviour.
                    let window_aumid = if is_uwp_frame
                        || lowercase_path.contains("\\windowsapps\\")
                        || is_browser_host
                    {
                        crate::utils::get_window_app_user_model_id(hwnd)
                    } else {
                        None
                    };
                    let is_browser_pwa = is_browser_host
                        && window_aumid
                            .as_deref()
                            .is_some_and(crate::commands::is_browser_pwa_aumid);

                    let final_name = if ((is_browser_host
                        && (is_browser_pwa || window_aumid.is_none()))
                        || name == "ApplicationFrameHost"
                        || name == "SystemSettings")
                        && !title.is_empty()
                    {
                        // Extract a cleaner name from the window title for host processes (PWAs, UWP apps)
                        title
                            .split(" - ")
                            .next()
                            .map(|s| s.trim())
                            .unwrap_or(&title)
                            .to_string()
                    } else if name == "explorer" && title.is_empty() {
                        "File Explorer".to_string()
                    } else {
                        // The Start menu name ("WhatsApp", "LocalSend") rather than
                        // the executable's ("WhatsApp.Root", "localsend_app").
                        crate::commands::app_display_name(&path, window_aumid.as_deref())
                    };

                    // Only avoid adding the exact same window handle (HWND) multiple times
                    let already_exists = apps.iter().any(|a| a.hwnd == Some(hwnd.0 as isize));

                    if !already_exists && !is_uwp_core_window {
                        // Packaged apps (Store/UWP/PWAs) expose their package identity on the
                        // window. Using it as the path makes pinned shell-app entries match
                        // their running windows and gives the icon code an exact AUMID.
                        let path = if is_uwp_frame
                            || lowercase_path.contains("\\windowsapps\\")
                            || is_browser_host
                        {
                            match window_aumid {
                                Some(aumid) if aumid.contains('!') => aumid,
                                _ => path,
                            }
                        } else {
                            path
                        };
                        apps.push(AppInfo {
                            name: final_name,
                            path,
                            icon: None,
                            is_running: true,
                            hwnd: Some(hwnd.0 as isize),
                            executable: exe_name,
                            all_hwnds: None,
                        });
                    }
                }
                let _ = CloseHandle(process_handle);
            }
        }
    }
    true.into()
    }))
    .unwrap_or(BOOL(0))
}

pub fn unregister_appbar_native(hwnd: HWND) {
    unsafe {
        use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_REMOVE, APPBARDATA};
        let mut abd = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            ..Default::default()
        };
        SHAppBarMessage(ABM_REMOVE, &mut abd);
    }
}

fn reposition_all_windows(app_handle: &AppHandle) {
    if SHUTTING_DOWN.load(Ordering::Relaxed) {
        return;
    }
    reconcile_main_appbar(app_handle);
    if NATIVE_TASKBAR_HIDDEN.load(Ordering::Relaxed) {
        set_taskbar_visibility(false, false);
    }
    sync_overlays(app_handle);
    // Re-assert topmost on all windows after repositioning to recover from any z-order loss
    if let Some(main_win) = app_handle.get_webview_window("main") {
        if let Ok(hwnd) = main_win.hwnd() {
            re_assert_topmost(frame_hwnd(hwnd));
        }
    }
}

static TASKBAR_CREATED_MESSAGE: AtomicU32 = AtomicU32::new(0);

pub fn setup_display_change_monitor(app_handle: AppHandle) {
    let _ = crate::state::DISPLAY_MONITOR_HANDLE.set(app_handle);

    std::thread::spawn(|| unsafe {
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::*;

        let taskbar_created =
            RegisterWindowMessageA(windows::core::PCSTR(c"TaskbarCreated".as_ptr() as *const u8));
        TASKBAR_CREATED_MESSAGE.store(taskbar_created, Ordering::Relaxed);

        let class_name = windows::core::PCSTR(c"BloomDisplayMonitor".as_ptr() as *const u8);
        let h_inst = GetModuleHandleW(None).unwrap_or_default().into();

        let wnd_class = WNDCLASSEXA {
            cbSize: std::mem::size_of::<WNDCLASSEXA>() as u32,
            lpfnWndProc: Some(display_monitor_proc),
            hInstance: h_inst,
            lpszClassName: class_name,
            ..Default::default()
        };

        if RegisterClassExA(&wnd_class) == 0 {
            return;
        }

        let hwnd = CreateWindowExA(
            WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0),
            class_name,
            windows::core::PCSTR::null(),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(h_inst),
            None,
        );

        let hwnd = match hwnd {
            Ok(h) => h,
            Err(_) => return,
        };

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, Some(hwnd), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

unsafe extern "system" fn display_monitor_proc(
    hwnd: HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::WindowsAndMessaging::*;

    const WM_DISPLAYCHANGE: u32 = 0x007E;
    const WM_POWERBROADCAST: u32 = 0x0218;
    const PBT_APMPOWERSTATUSCHANGE: u32 = 0x000A;
    const PBT_APMRESUMESUSPEND: u32 = 0x0007;
    const WM_DWMCOLORIZATIONCOLORCHANGED: u32 = 0x0320;
    const WM_SETTINGCHANGE: u32 = 0x001A;

    if msg != 0 && msg == TASKBAR_CREATED_MESSAGE.load(Ordering::Relaxed) {
        // Explorer has rebuilt its AppBar list. A primary-monitor DPI change
        // can send the same broadcast, so re-register in either case.
        MAIN_APPBAR_REGISTERED.store(false, Ordering::Relaxed);
        if let Some(app_handle) = DISPLAY_MONITOR_HANDLE.get() {
            let ah = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                for delay in [300, 1200] {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    if SHUTTING_DOWN.load(Ordering::Relaxed) {
                        break;
                    }
                    refresh_taskbar_owner();
                    reposition_all_windows(&ah);
                }
            });
        }
        return LRESULT(0);
    }

    match msg {
        WM_DISPLAYCHANGE => {
            let now = get_now_ms();
            let last = LAST_DISPLAY_CHANGE_MS.load(Ordering::Relaxed);
            if now - last > 500 {
                LAST_DISPLAY_CHANGE_MS.store(now, Ordering::Relaxed);
                if let Some(app_handle) = DISPLAY_MONITOR_HANDLE.get() {
                    let ah = app_handle.clone();
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                        reposition_all_windows(&ah);
                    });
                }
            }
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            let pw = wparam.0 as u32;
            if pw == PBT_APMPOWERSTATUSCHANGE || pw == PBT_APMRESUMESUSPEND {
                let now = get_now_ms();
                let last = LAST_DISPLAY_CHANGE_MS.load(Ordering::Relaxed);
                if now - last > 1000 {
                    LAST_DISPLAY_CHANGE_MS.store(now, Ordering::Relaxed);
                    if let Some(app_handle) = DISPLAY_MONITOR_HANDLE.get() {
                        let ah = app_handle.clone();
                        tauri::async_runtime::spawn(async move {
                            // Longer delay for wake from sleep to allow display to fully initialize
                            let delay = if pw == PBT_APMRESUMESUSPEND { 500 } else { 300 };
                            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                            reposition_all_windows(&ah);
                        });
                    }
                }
            }
            LRESULT(0)
        }
        WM_DWMCOLORIZATIONCOLORCHANGED | WM_SETTINGCHANGE => {
            if let Some(app_handle) = DISPLAY_MONITOR_HANDLE.get() {
                let color_hex = if let Some(c) = crate::commands::get_windows_accent_color() {
                    c
                } else {
                    let mut color = 0u32;
                    let mut opaque = windows::core::BOOL(0);
                    if windows::Win32::Graphics::Dwm::DwmGetColorizationColor(
                        &mut color,
                        &mut opaque,
                    )
                    .is_ok()
                    {
                        let r = ((color >> 16) & 0xff) as u8;
                        let g = ((color >> 8) & 0xff) as u8;
                        let b = (color & 0xff) as u8;
                        format!("#{:02x}{:02x}{:02x}", r, g, b)
                    } else {
                        "#0078d4".to_string()
                    }
                };
                let _ = app_handle.emit("system-accent-changed", color_hex);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    }))
    .unwrap_or(windows::Win32::Foundation::LRESULT(0))
}

static WEBVIEWS_WATCHED_AT: OnceLock<Instant> = OnceLock::new();
static RECOVERING_FROM_WEBVIEW_FAILURE: AtomicBool = AtomicBool::new(false);

/// If a webview's browser or renderer process exits (crash, or killed), the
/// notch and dock windows stay on screen with dead content. They also stop
/// switching click-through, so they keep swallowing clicks meant for the
/// windows under them. Bloom restarts itself when that happens.
pub fn watch_webview_processes(app: &AppHandle) {
    let _ = WEBVIEWS_WATCHED_AT.set(Instant::now());
    for (_, window) in app.webview_windows() {
        watch_window_processes(app, &window, None);
    }
}

/// Attaches the crash watcher to one webview. Settings is created on demand,
/// so it gets this watcher when it is created as well. `closing` is that
/// window's own flag: it is set just before the app destroys the window on
/// purpose, and that exit is not a failure.
pub fn watch_window_processes(
    app: &AppHandle,
    window: &tauri::WebviewWindow,
    closing: Option<std::sync::Arc<AtomicBool>>,
) {
    let handle = app.clone();
    let _ = window.with_webview(move |webview| unsafe {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_PROCESS_FAILED_KIND,
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
        };
        use webview2_com::ProcessFailedEventHandler;

        let Ok(core) = webview.controller().CoreWebView2() else {
            return;
        };
        let mut token = 0i64;
        let _ = core.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                if closing
                    .as_ref()
                    .is_some_and(|flag| flag.load(Ordering::Relaxed))
                {
                    return Ok(());
                }
                let Some(args) = args else {
                    return Ok(());
                };
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                args.ProcessFailedKind(&mut kind)?;
                if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                    || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                {
                    crate::diagnostics::record(
                        "webview_failure",
                        &format!("process_kind={kind:?}"),
                    );
                    recover_from_webview_failure(&handle);
                }
                Ok(())
            })),
            &mut token,
        );
    });
}

fn recover_from_webview_failure(handle: &AppHandle) {
    // Quitting destroys the webviews, which ends their processes too. And
    // every window reports the same browser exit, so act once.
    if SHUTTING_DOWN.load(Ordering::Relaxed)
        || RECOVERING_FROM_WEBVIEW_FAILURE.swap(true, Ordering::SeqCst)
    {
        return;
    }
    let started = WEBVIEWS_WATCHED_AT.get().map(Instant::elapsed);
    let handle = handle.clone();
    // Leave the WebView2 callback before touching windows.
    tauri::async_runtime::spawn(async move {
        // A webview that dies right after launch would die again after a
        // restart, so give the taskbar back and exit instead of looping.
        if started.is_some_and(|elapsed| elapsed < Duration::from_secs(30)) {
            crate::diagnostics::record("webview_recovery", "startup failure; exiting safely");
            crate::commands::restore_taskbar_and_exit(&handle);
        } else {
            crate::diagnostics::record("webview_recovery", "restarting Bloom");
            crate::commands::restart_bloom(handle).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{
        classify_window_overlap, controls_card_physical_rect, in_top_edge_band_for_bounds,
        is_capture_ui_window_identity, is_helper_name, is_launchable_entry, is_primary_monitor,
        is_start_menu_process_path, lyrics_lookup_eligible_for, native_lyrics_lookup_eligible,
        notch_mode_is_fixed, notch_mode_reserves_work_area, notch_top_left, pack_cursor,
        parse_notch_edge_delay_ms, parse_notch_mode, right_edge_band, step_top_edge_dwell,
        unpack_cursor, EmittedInfo, MediaInfo, NativeTrackKeys, NotchMode, TOP_EDGE_DWELL_MS,
    };

    #[test]
    fn recognizes_start_menu_hosts_without_relying_on_localized_titles() {
        assert!(is_start_menu_process_path(
            r"C:\Windows\SystemApps\MicrosoftWindows.Client.CBS_cw5n1h2txyewy\SearchHost.exe"
        ));
        assert!(is_start_menu_process_path(
            r"C:\Windows\SystemApps\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\StartMenuExperienceHost.exe"
        ));
        assert!(!is_start_menu_process_path(r"C:\Windows\explorer.exe"));
    }

    #[test]
    fn overlap_detection_is_limited_to_the_primary_monitor() {
        assert!(is_primary_monitor(1));
        assert!(!is_primary_monitor(0));
    }

    #[test]
    fn controls_card_hangs_on_the_right_edge() {
        let pos = (0, 0);
        let size = (1920, 1080);
        // Two controls → an 84px card flush with the right edge, centered.
        assert_eq!(
            controls_card_physical_rect(pos, size, 1.0, 2),
            (1920 - 84, (1080 - 196) / 2, 84, 196)
        );
        // A single control halves the width but stays on the right edge.
        assert_eq!(
            controls_card_physical_rect(pos, size, 1.0, 1),
            (1920 - 42, (1080 - 196) / 2, 42, 196)
        );
        // Scaled, offset monitor: still flush with that monitor's right edge.
        assert_eq!(
            controls_card_physical_rect((100, 50), (2560, 1440), 1.5, 2),
            (100 + 2560 - 126, 50 + (1440 - 294) / 2, 126, 294)
        );
    }

    #[test]
    fn right_edge_band_only_triggers_on_the_right() {
        let pt = |x: i32, y: i32| windows::Win32::Foundation::POINT { x, y };
        let pos = (0, 0);
        let size = (1920, 1080);
        assert!(right_edge_band(pt(1919, 500), pos, size));
        assert!(right_edge_band(pt(1912, 0), pos, size));
        assert!(right_edge_band(pt(1912, 1080), pos, size));
        // The left edge reveals nothing.
        assert!(!right_edge_band(pt(0, 500), pos, size));
        assert!(!right_edge_band(pt(7, 500), pos, size));
        assert!(!right_edge_band(pt(1911, 500), pos, size));
        assert!(!right_edge_band(pt(1919, 1081), pos, size));
    }

    #[test]
    fn cursor_snapshot_preserves_negative_virtual_desktop_coordinates() {
        for (x, y) in [(0, 0), (-1920, 540), (3840, -1080), (i32::MIN, i32::MAX)] {
            let point = windows::Win32::Foundation::POINT { x, y };
            assert_eq!(unpack_cursor(pack_cursor(point)), point);
        }
    }

    #[test]
    fn capture_ui_identity_matches_snipping_tool_windows_only() {
        assert!(is_capture_ui_window_identity(
            true,
            false,
            false,
            Some(r"C:\Windows\SystemApps\SnippingTool.exe"),
            "ApplicationFrameWindow"
        ));
        assert!(is_capture_ui_window_identity(
            true,
            false,
            false,
            Some(r"C:\Windows\System32\ScreenClippingHost.exe"),
            "Windows.UI.Core.CoreWindow"
        ));
        assert!(is_capture_ui_window_identity(
            true,
            false,
            false,
            Some(r"C:\Program Files\WindowsApps\ScreenSketch.exe"),
            ""
        ));
        assert!(is_capture_ui_window_identity(
            true,
            false,
            false,
            None,
            "Microsoft-Windows-SnippingTool"
        ));
        assert!(!is_capture_ui_window_identity(
            false,
            false,
            false,
            Some(r"C:\Windows\SystemApps\SnippingTool.exe"),
            "SnippingTool"
        ));
        assert!(!is_capture_ui_window_identity(
            true,
            true,
            false,
            Some(r"C:\Windows\SystemApps\SnippingTool.exe"),
            "SnippingTool"
        ));
        assert!(!is_capture_ui_window_identity(
            true,
            false,
            true,
            Some(r"C:\Windows\SystemApps\SnippingTool.exe"),
            "SnippingTool"
        ));
        assert!(!is_capture_ui_window_identity(
            true,
            false,
            false,
            Some(r"C:\Windows\explorer.exe"),
            "Shell_TrayWnd"
        ));
    }

    #[test]
    fn the_notch_never_reserves_the_work_area() {
        // The notch overlays top appbars (e.g. MyDockFinder). Registering an
        // ABE_TOP AppBar lets the shell clamp it below an earlier top appbar,
        // so no mode reserves screen space.
        for mode in [
            Some("fixed"),
            Some("smart"),
            Some("peek"),
            Some("auto-hide"),
            None,
        ] {
            assert!(!notch_mode_reserves_work_area(mode));
        }
    }

    #[test]
    fn only_fixed_notch_mode_stays_visible() {
        // Unset defaults to fixed, matching SETTINGS.md
        for (mode, fixed) in [
            (Some("fixed"), true),
            (Some("smart"), false),
            (Some("peek"), false),
            (Some("auto-hide"), false),
            (None, true),
        ] {
            assert_eq!(notch_mode_is_fixed(mode), fixed);
        }
    }

    #[test]
    fn shared_notch_mode_edge_delay_dwell_and_overlap_predicates_match_shipped_rules() {
        assert_eq!(parse_notch_mode(None), NotchMode::Fixed);
        assert_eq!(parse_notch_mode(Some("fixed")), NotchMode::Fixed);
        assert_eq!(parse_notch_mode(Some("unknown")), NotchMode::Fixed);
        assert_eq!(parse_notch_mode(Some("smart")), NotchMode::Smart);
        assert_eq!(parse_notch_mode(Some("auto-hide")), NotchMode::Smart);
        assert_eq!(parse_notch_mode(Some("peek")), NotchMode::Peek);

        assert_eq!(parse_notch_edge_delay_ms(None), TOP_EDGE_DWELL_MS);
        assert_eq!(parse_notch_edge_delay_ms(Some("bad")), TOP_EDGE_DWELL_MS);
        assert_eq!(parse_notch_edge_delay_ms(Some("-50")), 0);
        assert_eq!(parse_notch_edge_delay_ms(Some("450")), 450);
        assert_eq!(parse_notch_edge_delay_ms(Some("5000")), 2000);

        assert!(in_top_edge_band_for_bounds(960, 0, 0, 0, 1920, 1.0));
        assert!(in_top_edge_band_for_bounds(960, 12, 0, 0, 1920, 1.5));
        assert!(!in_top_edge_band_for_bounds(960, 13, 0, 0, 1920, 1.5));
        assert!(!in_top_edge_band_for_bounds(-10, 0, 0, 0, 1920, 1.0));

        let mut enter = 0;
        let mut armed = false;
        assert!(!step_top_edge_dwell(
            &mut enter, &mut armed, true, 200, 1000
        ));
        assert_eq!(enter, 1000);
        assert!(!armed);
        assert!(!step_top_edge_dwell(
            &mut enter, &mut armed, true, 200, 1199
        ));
        assert!(step_top_edge_dwell(&mut enter, &mut armed, true, 200, 1200));
        assert!(!step_top_edge_dwell(
            &mut enter, &mut armed, false, 200, 1250
        ));
        assert_eq!(enter, 0);
        assert!(!armed);
        assert!(step_top_edge_dwell(&mut enter, &mut armed, true, 0, 1300));

        let screen = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let band = Some((740, 1180, 52));
        let full = screen;
        assert_eq!(
            classify_window_overlap(
                true,
                false,
                true,
                false,
                false,
                full,
                Some(full),
                screen,
                band
            ),
            (false, false)
        );
        assert_eq!(
            classify_window_overlap(
                false,
                true,
                true,
                false,
                false,
                full,
                Some(full),
                screen,
                band
            ),
            (false, false)
        );
        assert_eq!(
            classify_window_overlap(
                false,
                false,
                false,
                false,
                false,
                full,
                Some(full),
                screen,
                band
            ),
            (false, false)
        );
        assert_eq!(
            classify_window_overlap(
                false,
                false,
                true,
                true,
                true,
                full,
                Some(full),
                screen,
                band
            ),
            (false, true)
        );
        assert_eq!(
            classify_window_overlap(
                false,
                false,
                true,
                false,
                false,
                full,
                Some(full),
                screen,
                band
            ),
            (true, true)
        );
        let touching = windows::Win32::Foundation::RECT {
            left: 800,
            top: 40,
            right: 1100,
            bottom: 600,
        };
        assert_eq!(
            classify_window_overlap(false, false, true, false, true, touching, None, screen, band),
            (false, true)
        );
        let side = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 700,
            bottom: 600,
        };
        assert_eq!(
            classify_window_overlap(false, false, true, false, true, side, None, screen, band),
            (false, false)
        );
    }

    #[test]
    fn notch_top_left_centres_on_the_monitor_not_the_work_area() {
        // Full-width primary monitor: top-left of rcMonitor, y = 0.
        assert_eq!(notch_top_left(0, 0, 1536, 1536), (0, 0));
        // Narrower window still centres on the monitor rect, y stays 0.
        assert_eq!(notch_top_left(0, 0, 1536, 800), (368, 0));
        // A top appbar shrinking the work area (e.g. work area top 40) must
        // not push the notch down: inputs are the monitor rect only.
        assert_eq!(notch_top_left(1920, 0, 2560, 2560), (1920, 0));
        // Window wider than the monitor clamps at the monitor's left edge.
        assert_eq!(notch_top_left(0, 0, 1536, 2000), (0, 0));
    }

    #[test]
    fn helper_shortcuts_are_not_launchable() {
        assert!(is_helper_name("Uninstall Brave"));
        assert!(is_helper_name("7-Zip Help"));
        assert!(is_helper_name("Readme"));
        assert!(is_helper_name("Get Help"));
        // Whole-word matching: legit names containing helper words survive.
        assert!(!is_helper_name("Helper"));
        assert!(!is_helper_name("Photo Remover"));
        assert!(!is_helper_name("7-Zip File Manager"));
        assert!(!is_helper_name("Brave"));
        assert!(!is_launchable_entry("Docs", "https://example.com"));
        assert!(is_launchable_entry(
            "Brave",
            "C:\\Program Files\\Brave\\brave.exe"
        ));
    }

    fn media_info(track_key: &str, eligible: bool) -> MediaInfo {
        MediaInfo {
            target_generation: "generation".into(),
            app: "Spotify".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            is_playing: true,
            has_media: true,
            artwork: None,
            position_ms: 0,
            duration_ms: 180_000,
            seek_enabled: true,
            position_updated_at: 0,
            lyrics: None,
            track_key: track_key.into(),
            lyrics_lookup_eligible: eligible,
        }
    }

    #[test]
    fn same_title_different_key_emits_media_update() {
        let first = media_info("a", false);
        let last = EmittedInfo::new(&first, None);
        // Identical text, key and capability stay quiet.
        assert!(!last.differs(&EmittedInfo::new(&first, None)));
        // A key change must emit even though title and artist did not move.
        let moved = media_info("b", false);
        assert!(last.differs(&EmittedInfo::new(&moved, None)));
    }

    #[test]
    fn eligibility_change_emits_media_update() {
        let last = EmittedInfo::new(&media_info("a", false), None);
        let eligible = media_info("a", true);
        assert!(last.differs(&EmittedInfo::new(&eligible, None)));
        assert!(!last.differs(&EmittedInfo::new(&media_info("a", false), None)));
    }

    #[test]
    fn lyrics_lookup_eligibility_maps_each_playback_type() {
        use windows::Media::MediaPlaybackType;
        assert!(lyrics_lookup_eligible_for(Some(MediaPlaybackType::Music)));
        for playback in [
            MediaPlaybackType::Video,
            MediaPlaybackType::Image,
            MediaPlaybackType::Unknown,
        ] {
            assert!(
                !lyrics_lookup_eligible_for(Some(playback)),
                "playback={playback:?}"
            );
        }
        // A missing or errored read proves nothing.
        assert!(!lyrics_lookup_eligible_for(None));
    }

    #[test]
    fn connector_families_are_never_lyrics_eligible() {
        use crate::media_queue::Source;
        use windows::Media::MediaPlaybackType;
        assert!(!native_lyrics_lookup_eligible(
            Some(Source::Spotify),
            Some(MediaPlaybackType::Music)
        ));
        assert!(!native_lyrics_lookup_eligible(
            Some(Source::Youtube),
            Some(MediaPlaybackType::Music)
        ));
        assert!(native_lyrics_lookup_eligible(
            None,
            Some(MediaPlaybackType::Music)
        ));
        assert!(!native_lyrics_lookup_eligible(
            None,
            Some(MediaPlaybackType::Video)
        ));
    }

    #[test]
    fn native_track_key_changes_on_a_b_a() {
        use windows::Media::MediaPlaybackType;
        let mut keys = NativeTrackKeys::default();
        let first = keys.key(1, "g", "A", "Artist", 100, Some(MediaPlaybackType::Music));
        let second = keys.key(1, "g", "B", "Artist", 100, Some(MediaPlaybackType::Music));
        let third = keys.key(1, "g", "A", "Artist", 100, Some(MediaPlaybackType::Music));
        assert_eq!(first, "g:r0");
        assert_eq!(second, "g:r1");
        assert_eq!(third, "g:r2");
    }

    #[test]
    fn native_track_key_is_stable_without_observed_change() {
        use windows::Media::MediaPlaybackType;
        let mut keys = NativeTrackKeys::default();
        let first = keys.key(1, "g", "A", "Artist", 100, Some(MediaPlaybackType::Music));
        for _ in 0..3 {
            assert_eq!(
                keys.key(1, "g", "A", "Artist", 100, Some(MediaPlaybackType::Music)),
                first
            );
        }
        // A new SMTC generation restarts the revision at zero.
        assert_eq!(
            keys.key(
                1,
                "other",
                "A",
                "Artist",
                100,
                Some(MediaPlaybackType::Music)
            ),
            "other:r0"
        );
    }

    #[test]
    fn native_track_key_changes_on_duration_or_playback_type() {
        use windows::Media::MediaPlaybackType;
        let mut keys = NativeTrackKeys::default();
        assert_eq!(
            keys.key(1, "g", "A", "Artist", 100, Some(MediaPlaybackType::Music)),
            "g:r0"
        );
        assert_eq!(
            keys.key(1, "g", "A", "Artist", 101, Some(MediaPlaybackType::Music)),
            "g:r1"
        );
        assert_eq!(
            keys.key(1, "g", "A", "Artist", 101, Some(MediaPlaybackType::Video)),
            "g:r2"
        );
    }

    #[test]
    fn native_card_and_media_info_share_key_and_eligibility() {
        use windows::Media::MediaPlaybackType;
        let mut keys = NativeTrackKeys::default();
        let from_info = keys.key(
            7,
            "g",
            "Song",
            "Artist",
            100,
            Some(MediaPlaybackType::Music),
        );
        let from_card = keys.key(
            7,
            "g",
            "Song",
            "Artist",
            100,
            Some(MediaPlaybackType::Music),
        );
        assert_eq!(from_info, from_card);
        // Both surfaces gate on the same helper with the same evidence.
        assert!(native_lyrics_lookup_eligible(
            None,
            Some(MediaPlaybackType::Music)
        ));
        assert!(!native_lyrics_lookup_eligible(
            Some(crate::media_queue::Source::Spotify),
            Some(MediaPlaybackType::Music)
        ));
    }
}
