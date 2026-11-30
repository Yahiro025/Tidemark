//! The notch surface. P1 ships the resting pill; P3 adds panels as siblings.

pub mod panels;
pub mod rounding;
pub mod strip;

pub use strip::{ExpandChangedHook, NotchPanelTab, NotchStrip, TabChangedHook};
