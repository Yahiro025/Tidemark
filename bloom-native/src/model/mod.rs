//! Pure model layer: geometry, modes, host surfaces, tokens, motion.
//!
//! Nothing in here may import `gpui`, `windows`, or perform I/O. The
//! `layer_purity` test enforces that.

pub mod host;
pub mod layout;
pub mod motion;
pub mod notch;
pub mod theme;
