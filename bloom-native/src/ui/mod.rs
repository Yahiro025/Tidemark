//! View layer: GPUI elements only. No `windows`, no `std::process`, and no
//! direct service access. Views read model snapshots and emit typed actions.

pub mod assets;
pub mod marks;
pub mod settings;
pub mod taskbar;
pub mod text_field;
