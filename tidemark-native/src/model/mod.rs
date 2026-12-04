//! Pure model layer: quota readings, taskbar geometry, design tokens, and the
//! typed settings file.
//!
//! Nothing in here may import `gpui`, `windows`, or perform I/O. The
//! `layer_purity` test enforces that.

pub mod geometry;
pub mod quota;
pub mod settings;
pub mod taskbar;
pub mod theme;
