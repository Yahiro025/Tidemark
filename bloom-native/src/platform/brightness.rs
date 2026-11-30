//! Monitor brightness reads and writes over DDC/CI.
//!
//! DDC/CI exposes an arbitrary raw range per monitor (`min..=max`, often
//! `0..=100` but frequently `0..=255` or a narrower panel window). The mapping
//! between a 0–100 percent and that raw range is pure and tested; the Win32
//! wrapper returns `None` for any monitor that does not answer, because a
//! missing DDC/CI channel is normal (external displays on a KVM, virtual
//! displays, some laptops).

use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, SetMonitorBrightness, PHYSICAL_MONITOR,
};
use windows::Win32::Foundation::{HANDLE, POINT};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};

/// A percent of the 0–100 scale as a raw DDC/CI value in `min..=max`.
///
/// A degenerate range (`max <= min`) has one representable value, so every
/// percent maps to `min`. Rounding is half-up, symmetric with
/// [`map_raw_to_percent`].
pub fn map_percent_to_range(percent: u8, min: u32, max: u32) -> u32 {
    if max <= min {
        return min;
    }
    let percent = percent.min(100) as u64;
    let span = u64::from(max - min);
    let offset = (span * percent + 50) / 100;
    min + offset as u32
}

/// The raw DDC/CI value as a 0–100 percent. Out-of-range raw values clamp, and
/// a degenerate range reports 0 because it carries no position information.
pub fn map_raw_to_percent(raw: u32, min: u32, max: u32) -> u8 {
    if max <= min {
        return 0;
    }
    let raw = raw.clamp(min, max);
    let span = u64::from(max - min);
    let offset = u64::from(raw - min);
    let percent = (offset * 100 + span / 2) / span;
    percent.min(100) as u8
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrightnessReading {
    pub percent: u8,
    pub min: u32,
    pub max: u32,
}

/// Runs `read` against the first physical monitor of the primary display, then
/// destroys the monitor handles. Any failure is `None`, never a panic.
fn with_primary_monitor<T>(read: impl FnOnce(HANDLE) -> Option<T>) -> Option<T> {
    unsafe {
        let hmonitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if hmonitor.is_invalid() {
            return None;
        }
        let mut count = 0u32;
        GetNumberOfPhysicalMonitorsFromHMONITOR(hmonitor, &mut count).ok()?;
        if count == 0 {
            return None;
        }
        let mut monitors = vec![PHYSICAL_MONITOR::default(); count as usize];
        if GetPhysicalMonitorsFromHMONITOR(hmonitor, &mut monitors).is_err() {
            return None;
        }
        let result = read(monitors[0].hPhysicalMonitor);
        let _ = DestroyPhysicalMonitors(&monitors);
        result
    }
}

/// The primary display's current brightness, or `None` when DDC/CI is absent.
pub fn read_primary_brightness() -> Option<BrightnessReading> {
    with_primary_monitor(|handle| unsafe {
        let mut min = 0u32;
        let mut current = 0u32;
        let mut max = 0u32;
        if GetMonitorBrightness(handle, &mut min, &mut current, &mut max) == 0 {
            return None;
        }
        Some(BrightnessReading {
            percent: map_raw_to_percent(current, min, max),
            min,
            max,
        })
    })
}

/// Sets the primary display to `percent` of its own range. Returns what the
/// monitor reported afterwards, or `None` when the write was refused.
pub fn set_primary_brightness(percent: u8) -> Option<u8> {
    with_primary_monitor(|handle| unsafe {
        let mut min = 0u32;
        let mut current = 0u32;
        let mut max = 0u32;
        if GetMonitorBrightness(handle, &mut min, &mut current, &mut max) == 0 {
            return None;
        }
        let target = map_percent_to_range(percent, min, max);
        if SetMonitorBrightness(handle, target) == 0 {
            return None;
        }
        Some(map_raw_to_percent(target, min, max))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brightness_maps_0_100_to_each_monitor_range() {
        // The ranges real panels report: full byte, a narrowed window, a
        // single-step range, and a degenerate one.
        let ranges = [(0u32, 100u32), (0, 255), (10, 90), (0, 1), (5, 7), (50, 50)];

        for (min, max) in ranges {
            assert_eq!(map_percent_to_range(0, min, max), min, "{min}..{max}");
            assert_eq!(map_percent_to_range(100, min, max), max, "{min}..{max}");

            if max <= min {
                assert_eq!(map_percent_to_range(42, min, max), min);
                assert_eq!(map_raw_to_percent(min, min, max), 0);
                assert_eq!(map_raw_to_percent(min + 10, min, max), 0);
                continue;
            }

            // Monotonic and inside the range for every percent.
            let mut previous = min;
            for percent in 0u8..=100 {
                let raw = map_percent_to_range(percent, min, max);
                assert!((min..=max).contains(&raw), "{percent}% -> {raw}");
                assert!(raw >= previous, "{percent}% went backwards");
                previous = raw;
            }

            // A round trip costs at most half a raw step, expressed in percent:
            // 1% on a 0..100 panel and 50% on a two-value panel.
            let tolerance = 50_u32.div_ceil(max - min).min(100) as u8;
            for percent in [0u8, 1, 25, 50, 75, 99, 100] {
                let raw = map_percent_to_range(percent, min, max);
                let back = map_raw_to_percent(raw, min, max);
                let delta = back.abs_diff(percent);
                assert!(
                    delta <= tolerance,
                    "{percent}% -> {raw} -> {back}% ({min}..{max})"
                );
            }

            // Out-of-range raw values clamp instead of wrapping.
            assert_eq!(map_raw_to_percent(min.saturating_sub(1), min, max), 0);
            assert_eq!(map_raw_to_percent(max + 1, min, max), 100);
        }

        // A byte percent above 100 clamps, so a caller cannot overflow a range.
        assert_eq!(map_percent_to_range(255, 0, 100), 100);
        // Rounded symmetrically: half a step up, half a step down.
        assert_eq!(map_percent_to_range(50, 0, 1), 1);
        assert_eq!(map_raw_to_percent(1, 0, 2), 50);
    }
}
