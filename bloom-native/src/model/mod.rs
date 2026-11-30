//! Pure model layer: geometry, modes, host surfaces, tokens, motion, settings.
//!
//! Nothing in here may import `gpui`, `windows`, or perform I/O. The
//! `layer_purity` test enforces that.

pub mod host;
pub mod layout;
pub mod motion;
pub mod notch;
pub mod quota;
pub mod settings;
pub mod shelf;
pub mod theme;
pub mod timer;
