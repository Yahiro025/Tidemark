//! Which shell surface the notch is anchored to. Detection is OS work
//! (`platform/hooks.rs`); the priority and anchor math here is pure.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostSurface {
    /// A real Windows taskbar, either the stock one or a replacement shell.
    Taskbar,
    /// MyDockFinder's menu bar, which bloom/AGENTS.md names as the live shell.
    MyFinder,
    /// No recognised shell: float over the bare work area.
    Standalone,
}

impl HostSurface {
    /// Higher wins when more than one surface reports itself.
    pub fn priority(&self) -> u8 {
        match self {
            HostSurface::MyFinder => 3,
            HostSurface::Taskbar => 2,
            HostSurface::Standalone => 1,
        }
    }

    /// Gap between the top of the work area and the notch frame, in physical
    /// pixels. Standalone needs a small gap so the pill does not touch the
    /// screen edge; a shell bar already provides its own separation.
    pub fn top_gap(&self, scale: f32) -> f32 {
        match self {
            HostSurface::Standalone => 8.0 * scale,
            HostSurface::MyFinder | HostSurface::Taskbar => 0.0,
        }
    }

    /// Pure mapping from a detected marker string to a host surface.
    pub fn from_marker(marker: &str) -> Self {
        let lower = marker.to_ascii_lowercase();
        if lower.contains("mydock") || lower.contains("myfinder") {
            HostSurface::MyFinder
        } else if lower.contains("taskbar") || lower.contains("tray") || lower.contains("explorer")
        {
            HostSurface::Taskbar
        } else {
            HostSurface::Standalone
        }
    }

    /// The surface to anchor to when several are present.
    pub fn prefer(candidates: &[HostSurface]) -> HostSurface {
        candidates
            .iter()
            .copied()
            .max_by_key(HostSurface::priority)
            .unwrap_or(HostSurface::Standalone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefer_keeps_myfinder_over_a_plain_taskbar() {
        assert_eq!(
            HostSurface::prefer(&[HostSurface::Taskbar, HostSurface::MyFinder]),
            HostSurface::MyFinder
        );
        assert_eq!(HostSurface::prefer(&[]), HostSurface::Standalone);
    }

    #[test]
    fn marker_mapping_is_case_insensitive() {
        assert_eq!(
            HostSurface::from_marker("MyDockFinder"),
            HostSurface::MyFinder
        );
        assert_eq!(
            HostSurface::from_marker("shell_traywnd"),
            HostSurface::Taskbar
        );
        assert_eq!(HostSurface::from_marker(""), HostSurface::Standalone);
    }
}
