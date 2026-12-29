//! Cross-platform power source detection and battery-aware throttling policy.
//!
//! Integration hooks (pure policy helpers ready for callers):
//! - `engine.rs` / `lib.rs` (`idle_sleep_duration`): pass
//!   `power::effective_idle_sleep_secs(settings.engine_idle_sleep_secs, power::current_power_source())`
//!   into `EngineManager::set_idle_timeout` so non-Apple hosts unload sooner on battery.
//! - `notetaker.rs` (visual diff screenshot poll loop): pass
//!   `power::effective_notetaker_poll_ms(NORMAL_POLL_MS, power::current_power_source())`
//!   so background screen diff polling slows down on battery without sacrificing responsiveness on AC.

use std::fmt;
#[cfg(any(target_os = "linux", test))]
use std::path::Path;

const BATTERY_IDLE_MIN_SECS: u64 = 30;
const BATTERY_IDLE_MAX_SECS: u64 = 120;
const BATTERY_NOTETAKER_MAX_POLL_MS: u64 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerSource {
    Ac,
    Battery,
    Unknown,
}

impl PowerSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ac => "ac",
            Self::Battery => "battery",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for PowerSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Returns the effective idle-sleep timeout (in seconds) for non-Apple speech engine hosts.
///
/// - `0` ("never unload") is always preserved.
/// - On `Ac` or `Unknown`, returns `base_secs` unchanged.
/// - On `Battery`, halves `base_secs` and caps within `30..=120` seconds (never exceeding `base_secs`).
pub fn effective_idle_sleep_secs(base_secs: u64, source: PowerSource) -> u64 {
    if base_secs == 0 {
        return 0;
    }
    match source {
        PowerSource::Ac | PowerSource::Unknown => base_secs,
        PowerSource::Battery => (base_secs / 2)
            .clamp(BATTERY_IDLE_MIN_SECS, BATTERY_IDLE_MAX_SECS)
            .min(base_secs),
    }
}

/// Returns the effective visual-diff screenshot poll interval (in milliseconds) for Notetaker.
///
/// - `0` is preserved.
/// - On `Ac` or `Unknown`, returns `base_ms` unchanged.
/// - On `Battery`, doubles `base_ms` (capped at `10_000` ms, never faster than `base_ms`).
pub fn effective_notetaker_poll_ms(base_ms: u64, source: PowerSource) -> u64 {
    if base_ms == 0 {
        return 0;
    }
    match source {
        PowerSource::Ac | PowerSource::Unknown => base_ms,
        PowerSource::Battery => base_ms
            .saturating_mul(2)
            .min(BATTERY_NOTETAKER_MAX_POLL_MS)
            .max(base_ms),
    }
}

/// Queries the current host power source without leaking OS handles or blocking for long.
pub fn current_power_source() -> PowerSource {
    #[cfg(target_os = "macos")]
    {
        macos::detect()
    }
    #[cfg(target_os = "linux")]
    {
        linux::detect()
    }
    #[cfg(target_os = "windows")]
    {
        windows::detect()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        PowerSource::Unknown
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_macos_power_source(source_type: &str) -> PowerSource {
    let s = source_type.trim();
    if s.eq_ignore_ascii_case("AC Power") {
        PowerSource::Ac
    } else if s.eq_ignore_ascii_case("Battery Power") || s.eq_ignore_ascii_case("UPS Power") {
        PowerSource::Battery
    } else {
        PowerSource::Unknown
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_pmset_output(output: &str) -> PowerSource {
    for line in output.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.split("drawing from").nth(1) {
            if rest.contains("ac power") {
                return PowerSource::Ac;
            }
            if rest.contains("battery power") || rest.contains("ups power") {
                return PowerSource::Battery;
            }
        }
    }
    PowerSource::Unknown
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn parse_windows_ac_line_status(ac_line_status: u8) -> PowerSource {
    match ac_line_status {
        0 => PowerSource::Battery,
        1 => PowerSource::Ac,
        _ => PowerSource::Unknown,
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn power_source_from_sysfs(dir: &Path) -> PowerSource {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return PowerSource::Unknown;
    };
    let mut any_ac_online = false;
    let mut any_ac_offline = false;
    let mut any_battery_discharging = false;
    let mut any_battery_on_ac = false;

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind_raw) = std::fs::read_to_string(path.join("type")) else {
            continue;
        };
        let kind = kind_raw.trim().to_ascii_lowercase();
        if matches!(kind.as_str(), "mains" | "usb" | "usb_pd" | "usb_c" | "usb_cdp" | "usb_dcp") {
            if let Ok(online) = std::fs::read_to_string(path.join("online")) {
                match online.trim() {
                    "1" => any_ac_online = true,
                    "0" => any_ac_offline = true,
                    _ => {}
                }
            }
        } else if kind == "battery" {
            if let Ok(status) = std::fs::read_to_string(path.join("status")) {
                match status.trim().to_ascii_lowercase().as_str() {
                    "discharging" => any_battery_discharging = true,
                    "charging" | "full" | "not charging" => any_battery_on_ac = true,
                    _ => {}
                }
            }
        }
    }

    if any_ac_online {
        PowerSource::Ac
    } else if any_battery_discharging || any_ac_offline {
        PowerSource::Battery
    } else if any_battery_on_ac {
        PowerSource::Ac
    } else {
        PowerSource::Unknown
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{parse_macos_power_source, parse_pmset_output, PowerSource};
    use std::ffi::{c_char, c_void, CStr};
    use std::process::{Command, Stdio};

    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFStringGetCString(
            the_string: CFStringRef,
            buffer: *mut c_char,
            buffer_size: isize,
            encoding: u32,
        ) -> u8;
    }

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
        fn IOPSGetProvidingPowerSourceType(snapshot: CFTypeRef) -> CFStringRef;
    }

    struct OwnedCf(CFTypeRef);

    impl Drop for OwnedCf {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    pub(super) fn detect() -> PowerSource {
        let snapshot = OwnedCf(unsafe { IOPSCopyPowerSourcesInfo() });
        if !snapshot.0.is_null() {
            // IOPSGetProvidingPowerSourceType follows the CoreFoundation "Get" rule (borrowed ref).
            let src_ref = unsafe { IOPSGetProvidingPowerSourceType(snapshot.0) };
            if !src_ref.is_null() {
                let mut buf = [0u8; 128];
                let ok = unsafe {
                    CFStringGetCString(
                        src_ref,
                        buf.as_mut_ptr().cast(),
                        buf.len() as isize,
                        CF_STRING_ENCODING_UTF8,
                    )
                };
                if ok != 0 {
                    if let Some(s) = CStr::from_bytes_until_nul(&buf)
                        .ok()
                        .and_then(|c| c.to_str().ok())
                    {
                        let parsed = parse_macos_power_source(s);
                        if parsed != PowerSource::Unknown {
                            return parsed;
                        }
                    }
                }
            }
        }

        // Safe fallback when IOKit snapshot is unavailable.
        Command::new("/usr/bin/pmset")
            .args(["-g", "batt"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| parse_pmset_output(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or(PowerSource::Unknown)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{power_source_from_sysfs, PowerSource};
    use std::path::Path;
    use std::time::Duration;
    use zbus::blocking::{connection::Builder, Proxy};

    fn detect_upower() -> Option<PowerSource> {
        let conn = Builder::system()
            .ok()?
            .method_timeout(Duration::from_millis(200))
            .build()
            .ok()?;
        let proxy = Proxy::new(
            &conn,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower",
            "org.freedesktop.UPower",
        )
        .ok()?;
        let on_battery: bool = proxy.get_property("OnBattery").ok()?;
        Some(if on_battery {
            PowerSource::Battery
        } else {
            PowerSource::Ac
        })
    }

    pub(super) fn detect() -> PowerSource {
        detect_upower().unwrap_or_else(|| power_source_from_sysfs(Path::new("/sys/class/power_supply")))
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use super::{parse_windows_ac_line_status, PowerSource};

    #[repr(C)]
    #[derive(Default)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
    }

    pub(super) fn detect() -> PowerSource {
        let mut status = SystemPowerStatus::default();
        if unsafe { GetSystemPowerStatus(&mut status) } != 0 {
            parse_windows_ac_line_status(status.ac_line_status)
        } else {
            PowerSource::Unknown
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_sleep_policy_throttles_on_battery_and_preserves_ac_unknown_and_zero() {
        assert_eq!(effective_idle_sleep_secs(0, PowerSource::Ac), 0);
        assert_eq!(effective_idle_sleep_secs(0, PowerSource::Battery), 0);
        assert_eq!(effective_idle_sleep_secs(300, PowerSource::Ac), 300);
        assert_eq!(effective_idle_sleep_secs(300, PowerSource::Unknown), 300);

        // Default 300s -> tightened & capped at 120s on battery.
        assert_eq!(effective_idle_sleep_secs(300, PowerSource::Battery), 120);
        assert_eq!(effective_idle_sleep_secs(600, PowerSource::Battery), 120);
        assert_eq!(effective_idle_sleep_secs(180, PowerSource::Battery), 90);
        assert_eq!(effective_idle_sleep_secs(60, PowerSource::Battery), 30);
        // Never lengthens a short user-configured timeout.
        assert_eq!(effective_idle_sleep_secs(20, PowerSource::Battery), 20);
        assert_eq!(effective_idle_sleep_secs(40, PowerSource::Battery), 30);
    }

    #[test]
    fn notetaker_poll_policy_slows_on_battery_and_never_speeds_up() {
        assert_eq!(effective_notetaker_poll_ms(0, PowerSource::Battery), 0);
        assert_eq!(effective_notetaker_poll_ms(1000, PowerSource::Ac), 1000);
        assert_eq!(effective_notetaker_poll_ms(1000, PowerSource::Unknown), 1000);

        assert_eq!(effective_notetaker_poll_ms(1000, PowerSource::Battery), 2000);
        assert_eq!(effective_notetaker_poll_ms(2500, PowerSource::Battery), 5000);
        assert_eq!(effective_notetaker_poll_ms(6000, PowerSource::Battery), 10_000);
        assert_eq!(effective_notetaker_poll_ms(15_000, PowerSource::Battery), 15_000);
    }

    #[test]
    fn parses_macos_iokit_and_pmset_outputs() {
        assert_eq!(parse_macos_power_source("AC Power"), PowerSource::Ac);
        assert_eq!(parse_macos_power_source("Battery Power"), PowerSource::Battery);
        assert_eq!(parse_macos_power_source("UPS Power"), PowerSource::Battery);
        assert_eq!(parse_macos_power_source(""), PowerSource::Unknown);

        assert_eq!(
            parse_pmset_output("Now drawing from 'AC Power'\n -InternalBattery-0\t100%; charged"),
            PowerSource::Ac
        );
        assert_eq!(
            parse_pmset_output("Now drawing from 'Battery Power'\n -InternalBattery-0\t84%; discharging"),
            PowerSource::Battery
        );
        assert_eq!(
            parse_pmset_output("Now drawing from 'UPS Power'\n"),
            PowerSource::Battery
        );
        assert_eq!(parse_pmset_output("unexpected output"), PowerSource::Unknown);
    }

    #[test]
    fn parses_windows_ac_line_status() {
        assert_eq!(parse_windows_ac_line_status(0), PowerSource::Battery);
        assert_eq!(parse_windows_ac_line_status(1), PowerSource::Ac);
        assert_eq!(parse_windows_ac_line_status(255), PowerSource::Unknown);
    }

    #[test]
    fn parses_linux_sysfs_power_supply_tree() {
        let base = std::env::temp_dir().join(format!("cadence-power-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);

        // AC online + battery charging -> Ac
        let ac_dir = base.join("case_ac");
        std::fs::create_dir_all(ac_dir.join("AC")).unwrap();
        std::fs::write(ac_dir.join("AC/type"), "Mains\n").unwrap();
        std::fs::write(ac_dir.join("AC/online"), "1\n").unwrap();
        std::fs::create_dir_all(ac_dir.join("BAT0")).unwrap();
        std::fs::write(ac_dir.join("BAT0/type"), "Battery\n").unwrap();
        std::fs::write(ac_dir.join("BAT0/status"), "Charging\n").unwrap();
        assert_eq!(power_source_from_sysfs(&ac_dir), PowerSource::Ac);

        // AC offline + battery discharging -> Battery
        let batt_dir = base.join("case_batt");
        std::fs::create_dir_all(batt_dir.join("AC")).unwrap();
        std::fs::write(batt_dir.join("AC/type"), "Mains\n").unwrap();
        std::fs::write(batt_dir.join("AC/online"), "0\n").unwrap();
        std::fs::create_dir_all(batt_dir.join("BAT0")).unwrap();
        std::fs::write(batt_dir.join("BAT0/type"), "Battery\n").unwrap();
        std::fs::write(batt_dir.join("BAT0/status"), "Discharging\n").unwrap();
        assert_eq!(power_source_from_sysfs(&batt_dir), PowerSource::Battery);

        // USB-C PD charger online -> Ac
        let usb_dir = base.join("case_usb");
        std::fs::create_dir_all(usb_dir.join("ucsi-source")).unwrap();
        std::fs::write(usb_dir.join("ucsi-source/type"), "USB_PD\n").unwrap();
        std::fs::write(usb_dir.join("ucsi-source/online"), "1\n").unwrap();
        assert_eq!(power_source_from_sysfs(&usb_dir), PowerSource::Ac);

        // Empty / missing -> Unknown
        let empty_dir = base.join("case_empty");
        std::fs::create_dir_all(&empty_dir).unwrap();
        assert_eq!(power_source_from_sysfs(&empty_dir), PowerSource::Unknown);
        assert_eq!(power_source_from_sysfs(&base.join("missing")), PowerSource::Unknown);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn current_power_source_returns_valid_variant_without_panicking() {
        let src = current_power_source();
        assert!(matches!(
            src,
            PowerSource::Ac | PowerSource::Battery | PowerSource::Unknown
        ));
    }
}
