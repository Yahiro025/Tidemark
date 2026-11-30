use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CssRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhysRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BloomSlotsPayload {
    updated_ms: u64,
    strip: PhysRect,
    slots: HashMap<String, PhysRect>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UndockRequestPayload {
    agent: String,
    x: i32,
    y: i32,
    seq: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PetAgentDockState {
    pub docked: bool,
    pub drop_hot: bool,
    pub ring_pop: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PetStateFile {
    updated_ms: u64,
    #[serde(default)]
    agents: HashMap<String, PetAgentDockState>,
}

fn bridge_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|v| PathBuf::from(v).join("agent-quota").join("pet-bridge"))
}

fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn write_json_atomic<T: Serialize>(dir: &Path, name: &str, value: &T) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(value) else {
        return;
    };
    let tmp = dir.join(format!("{name}.tmp"));
    let dst = dir.join(name);
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &dst);
    }
}

fn main_origin_and_scale(app: &AppHandle) -> (i32, i32, f64) {
    let Some(win) = app.get_webview_window("main") else {
        return (0, 0, 1.0);
    };
    let pos = win.outer_position().map(|p| (p.x, p.y)).unwrap_or((0, 0));
    let scale = win.scale_factor().unwrap_or(1.0);
    (pos.0, pos.1, scale)
}

fn to_phys_rect(ox: i32, oy: i32, scale: f64, r: &CssRect) -> PhysRect {
    PhysRect {
        x: ox + (r.x * scale).round() as i32,
        y: oy + (r.y * scale).round() as i32,
        w: (r.w * scale).round().max(0.0) as i32,
        h: (r.h * scale).round().max(0.0) as i32,
    }
}

#[tauri::command]
pub fn publish_pet_dock_slots(
    app: AppHandle,
    strip: Option<CssRect>,
    slots: HashMap<String, CssRect>,
) {
    let Some(dir) = bridge_dir() else {
        return;
    };
    let Some(strip_css) = strip else {
        let _ = std::fs::remove_file(dir.join("bloom-slots.json"));
        return;
    };
    let (ox, oy, scale) = main_origin_and_scale(&app);
    let phys_slots = slots
        .into_iter()
        .map(|(k, v)| (k, to_phys_rect(ox, oy, scale, &v)))
        .collect();
    let payload = BloomSlotsPayload {
        updated_ms: epoch_ms(),
        strip: to_phys_rect(ox, oy, scale, &strip_css),
        slots: phys_slots,
    };
    write_json_atomic(&dir, "bloom-slots.json", &payload);
}

#[tauri::command]
pub fn request_pet_undock(app: AppHandle, agent: String, client_x: f64, client_y: f64) {
    let Some(dir) = bridge_dir() else {
        return;
    };
    let (ox, oy, scale) = main_origin_and_scale(&app);
    let payload = UndockRequestPayload {
        agent,
        x: ox + (client_x * scale).round() as i32,
        y: oy + (client_y * scale).round() as i32,
        seq: epoch_ms(),
    };
    write_json_atomic(&dir, "undock-request.json", &payload);
}

pub fn start(app: &AppHandle) {
    let Some(dir) = bridge_dir() else {
        return;
    };
    let handle = app.clone();
    std::thread::spawn(move || {
        let state_path = dir.join("pet-state.json");
        let mut last_sent: HashMap<String, PetAgentDockState> = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_millis(80));
            let now = epoch_ms();
            let next = std::fs::read(&state_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<PetStateFile>(&bytes).ok())
                .filter(|f| now.saturating_sub(f.updated_ms) <= 5000)
                .map(|f| f.agents)
                .unwrap_or_default();
            if next != last_sent {
                let _ = handle.emit("pet-dock-state", &next);
                last_sent = next;
            }
        }
    });
}
