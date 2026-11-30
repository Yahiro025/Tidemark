//! View layer: GPUI elements only. No `windows`, no `std::process`, and no
//! direct service access. Views read model snapshots and emit typed actions.

pub mod hud;
pub mod notch;
pub mod settings;
pub mod text_field;
