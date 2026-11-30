//! Power state notifications and battery readings.
//!
//! `GetSystemPowerStatus` is the single source: AC line state, battery charge,
//! and the shell's own charging/low flags. The threshold test is pure so the
//! Settings value (`bloom-low-battery-threshold`) is testable without a battery.

use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

/// `BatteryFlag` values from `SYSTEM_POWER_STATUS`.
const BATTERY_FLAG_CHARGING: u8 = 8;
const BATTERY_FLAG_NO_BATTERY: u8 = 128;
const BATTERY_FLAG_CRITICAL: u8 = 4;
const BATTERY_FLAG_LOW: u8 = 2;
const BATTERY_PERCENT_UNKNOWN: u8 = 255;
const AC_LINE_OFFLINE: u8 = 0;

/// Lowest percentage that still counts as "low" when the setting is at its
/// floor; the UI treats 0 as "never warn".
pub const DEFAULT_LOW_BATTERY_THRESHOLD: u8 = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PowerSnapshot {
    /// `None` on a desktop or when the shell does not know the charge.
    pub percent: Option<u8>,
    pub on_battery: bool,
    pub charging: bool,
    pub low_battery: bool,
}

/// Low only while running on battery and at or under the threshold. Plugged in,
/// a low charge is charging, not a warning; a threshold of 0 disables the
/// warning entirely.
pub fn is_low_battery(percent: Option<u8>, on_battery: bool, threshold: u8) -> bool {
    if !on_battery || threshold == 0 {
        return false;
    }
    percent.is_some_and(|percent| percent <= threshold)
}

/// Reads the current power state. An unavailable reading keeps the safe
/// defaults: no battery, not charging, no warning.
pub fn read_power(threshold: u8) -> PowerSnapshot {
    let mut status = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
        return PowerSnapshot::default();
    }

    let has_battery = status.BatteryFlag & BATTERY_FLAG_NO_BATTERY == 0;
    let percent = (has_battery && status.BatteryLifePercent != BATTERY_PERCENT_UNKNOWN)
        .then_some(status.BatteryLifePercent);
    let on_battery = status.ACLineStatus == AC_LINE_OFFLINE;
    let charging = status.BatteryFlag & BATTERY_FLAG_CHARGING != 0;
    let shell_low = status.BatteryFlag & (BATTERY_FLAG_LOW | BATTERY_FLAG_CRITICAL) != 0;

    PowerSnapshot {
        percent,
        on_battery,
        charging,
        // The shell's own flag covers the case where the app's threshold is
        // higher than what Windows reports; the threshold keeps the user's
        // choice authoritative.
        low_battery: (shell_low && on_battery) || is_low_battery(percent, on_battery, threshold),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_battery_requires_battery_power_and_a_threshold() {
        assert!(is_low_battery(Some(20), true, 20));
        assert!(is_low_battery(Some(5), true, 20));
        assert!(!is_low_battery(Some(21), true, 20));
        // Plugged in is charging, not a warning.
        assert!(!is_low_battery(Some(5), false, 20));
        // 0 disables the warning.
        assert!(!is_low_battery(Some(0), true, 0));
        // An unknown charge never warns.
        assert!(!is_low_battery(None, true, 20));
        // A desktop keeps the defaults.
        assert_eq!(PowerSnapshot::default().percent, None);
        assert!(!PowerSnapshot::default().on_battery);
    }
}
