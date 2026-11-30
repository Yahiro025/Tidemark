//! Status panel: timers, shelf, and system readings.
//!
//! Pure view. Everything it paints arrives in a [`StatusSnapshot`] the app
//! facade fills from `platform::sysinfo`, `platform::power`, and
//! `platform::brightness`; nothing here reaches the OS, so the panel renders
//! identically in `--shot` and in tests.

use gpui::{div, prelude::*, px, rgb, AnyElement, Context, Render, Window};

use crate::model::theme;

/// One paint's worth of host readings. `None` means "not available on this
/// machine", which the panel shows as `--` rather than zero.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusSnapshot {
    pub cpu_percent: Option<u8>,
    pub memory_percent: Option<u8>,
    pub memory_text: Option<String>,
    pub disk_text: Option<String>,
    pub net_text: Option<String>,
    pub battery_percent: Option<u8>,
    pub on_battery: bool,
    pub charging: bool,
    pub low_battery: bool,
    pub brightness_percent: Option<u8>,
    /// Presentation Privacy is on and this window is excluded from capture.
    pub presentation_privacy: bool,
}

impl StatusSnapshot {
    /// `87% · charging`, `87% · on battery`, or `--` on a desktop.
    pub fn battery_label(&self) -> String {
        match self.battery_percent {
            Some(percent) => {
                let state = if self.charging {
                    "charging"
                } else if self.on_battery {
                    "on battery"
                } else {
                    "plugged in"
                };
                format!("{percent}% · {state}")
            }
            None => "--".to_string(),
        }
    }
}

pub struct StatusPanel {
    snapshot: StatusSnapshot,
}

impl StatusPanel {
    pub fn new() -> Self {
        Self {
            snapshot: StatusSnapshot::default(),
        }
    }

    pub fn snapshot(&self) -> &StatusSnapshot {
        &self.snapshot
    }

    pub fn set_snapshot(&mut self, snapshot: StatusSnapshot, cx: &mut Context<Self>) {
        if self.snapshot != snapshot {
            self.snapshot = snapshot;
            cx.notify();
        }
    }
}

impl Default for StatusPanel {
    fn default() -> Self {
        Self::new()
    }
}

fn percent_text(percent: Option<u8>) -> Option<String> {
    percent.map(|percent| format!("{percent}%"))
}

fn metric_row(label: &'static str, value: Option<String>) -> AnyElement {
    metric_row_colored(label, value, theme::TEXT_PRIMARY)
}

fn metric_row_colored(label: &'static str, value: Option<String>, color: u32) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_2))
        .py(px(theme::SPACE_1))
        .child(
            div()
                .text_size(px(theme::TYPE_LABEL))
                .text_color(rgb(theme::TEXT_MUTED))
                .child(label),
        )
        .child(
            div()
                .text_size(px(theme::TYPE_VALUE))
                .text_color(rgb(color))
                .child(value.unwrap_or_else(|| "--".to_string())),
        )
        .into_any_element()
}

fn battery_color(snapshot: &StatusSnapshot) -> u32 {
    if snapshot.low_battery {
        theme::DANGER
    } else if snapshot.charging {
        theme::ACCENT
    } else if snapshot.on_battery {
        theme::WARN
    } else {
        theme::TEXT_PRIMARY
    }
}

fn badge(label: &'static str, color: u32) -> AnyElement {
    div()
        .px(px(theme::SPACE_2))
        .py(px(1.0))
        .rounded(px(theme::RADIUS_BADGE))
        .border_1()
        .border_color(rgb(color))
        .text_size(px(theme::TYPE_LABEL))
        .text_color(rgb(color))
        .child(label)
        .into_any_element()
}

impl Render for StatusPanel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = &self.snapshot;
        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(theme::TYPE_TITLE))
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .child("Status"),
            );
        if snapshot.presentation_privacy {
            header = header.child(badge("PRIVACY ON", theme::ACCENT));
        }
        if snapshot.low_battery {
            header = header.child(badge("LOW BATTERY", theme::DANGER));
        }

        let battery = metric_row_colored(
            "Battery",
            Some(snapshot.battery_label()),
            battery_color(snapshot),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_1))
            .p(px(theme::SPACE_3))
            .rounded(px(theme::RADIUS_CARD))
            .bg(rgb(theme::PILL_BG))
            .text_color(rgb(theme::TEXT_PRIMARY))
            .child(header)
            .child(metric_row("CPU", percent_text(snapshot.cpu_percent)))
            .child(metric_row(
                "Memory",
                snapshot
                    .memory_text
                    .clone()
                    .or_else(|| percent_text(snapshot.memory_percent)),
            ))
            .child(metric_row("Disk", snapshot.disk_text.clone()))
            .child(metric_row("Network", snapshot.net_text.clone()))
            .child(battery)
            .child(metric_row(
                "Brightness",
                percent_text(snapshot.brightness_percent),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_label_covers_every_power_state() {
        let mut snapshot = StatusSnapshot::default();
        assert_eq!(snapshot.battery_label(), "--");

        snapshot.battery_percent = Some(87);
        snapshot.charging = true;
        assert_eq!(snapshot.battery_label(), "87% · charging");

        snapshot.charging = false;
        snapshot.on_battery = true;
        assert_eq!(snapshot.battery_label(), "87% · on battery");

        snapshot.on_battery = false;
        assert_eq!(snapshot.battery_label(), "87% · plugged in");
    }

    #[test]
    fn low_battery_and_privacy_take_the_alarm_colours() {
        let snapshot = StatusSnapshot {
            low_battery: true,
            battery_percent: Some(5),
            on_battery: true,
            presentation_privacy: true,
            ..StatusSnapshot::default()
        };
        assert_eq!(battery_color(&snapshot), theme::DANGER);
        assert_eq!(percent_text(None), None);
        assert_eq!(percent_text(Some(0)), Some("0%".to_string()));
    }
}
