//! Notifications between services, platform, and views.
//!
//! One pending value per key. A burst of quota, media, and audio changes paints
//! once, and an audio FFT frame is replaced rather than queued: a dropped frame
//! is invisible, a backlog is a lagging visualizer.

use std::time::{Duration, Instant};

use smallvec::SmallVec;

use crate::model::host::HostSurface;

/// 60 Hz. Every key shares one deadline so a burst paints one frame.
pub const FRAME_INTERVAL: Duration = Duration::from_nanos(16_666_667);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NotifyKey {
    Quota,
    Media,
    Host,
    Settings,
    Timer,
    Shelf,
    Audio,
    Power,
    Drag,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuotaSnapshot {
    pub used_percent: f32,
    pub reset_label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaDelta {
    pub playing: bool,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SettingsChanged {
    pub key: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShelfDelta {
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spectrum {
    pub bins: SmallVec<[f32; 64]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PowerEvent {
    pub on_battery: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DragEvent {
    pub hovering: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Notify {
    Quota(QuotaSnapshot),
    Media(MediaDelta),
    Host(HostSurface),
    Settings(SettingsChanged),
    Timer,
    Shelf(ShelfDelta),
    Audio(Box<Spectrum>),
    Power(PowerEvent),
    Drag(DragEvent),
}

impl Notify {
    pub fn key(&self) -> NotifyKey {
        match self {
            Notify::Quota(_) => NotifyKey::Quota,
            Notify::Media(_) => NotifyKey::Media,
            Notify::Host(_) => NotifyKey::Host,
            Notify::Settings(_) => NotifyKey::Settings,
            Notify::Timer => NotifyKey::Timer,
            Notify::Shelf(_) => NotifyKey::Shelf,
            Notify::Audio(_) => NotifyKey::Audio,
            Notify::Power(_) => NotifyKey::Power,
            Notify::Drag(_) => NotifyKey::Drag,
        }
    }
}

#[derive(Debug, Default)]
pub struct NotifyBus {
    pending: Vec<(NotifyKey, Notify)>,
    deadline: Option<Instant>,
}

impl NotifyBus {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the pending value for the same key.
    pub fn post(&mut self, notify: Notify) {
        let key = notify.key();
        if let Some(slot) = self.pending.iter_mut().find(|(pending, _)| *pending == key) {
            slot.1 = notify;
        } else {
            self.pending.push((key, notify));
        }
    }

    /// Drains at most one frame. Empty, and deadline untouched, inside 60 Hz.
    pub fn take_frame(&mut self, now: Instant) -> Vec<Notify> {
        if self.pending.is_empty() {
            self.deadline = None;
            return Vec::new();
        }
        if let Some(deadline) = self.deadline {
            if now < deadline {
                return Vec::new();
            }
        }
        self.deadline = Some(now + FRAME_INTERVAL);
        std::mem::take(&mut self.pending)
            .into_iter()
            .map(|(_, notify)| notify)
            .collect()
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_bus_coalesces_same_key_at_60hz() {
        let t0 = Instant::now();
        let mut bus = NotifyBus::new();

        bus.post(Notify::Timer);
        assert_eq!(bus.take_frame(t0), vec![Notify::Timer]);

        // Same key twice inside one frame keeps only the newest value.
        bus.post(Notify::Host(HostSurface::MyFinder));
        bus.post(Notify::Host(HostSurface::Taskbar));
        assert_eq!(bus.pending_len(), 1);
        assert!(bus.take_frame(t0 + Duration::from_millis(5)).is_empty());
        assert_eq!(
            bus.take_frame(t0 + FRAME_INTERVAL),
            vec![Notify::Host(HostSurface::Taskbar)]
        );

        // Distinct keys share one frame.
        bus.post(Notify::Timer);
        bus.post(Notify::Audio(Box::new(Spectrum {
            bins: SmallVec::from_slice(&[0.1, 0.4, 0.9]),
        })));
        let frame = bus.take_frame(t0 + FRAME_INTERVAL * 2);
        assert_eq!(frame.len(), 2);
        assert!(bus.is_empty());
        assert!(bus.take_frame(t0 + FRAME_INTERVAL * 3).is_empty());
    }
}
