//! Launch-at-login registration for macOS (SMAppService / LaunchAgent), Windows, and Linux.

use std::path::{Path, PathBuf};

use anyhow::Result;

pub const LAUNCHD_LABEL: &str = "dev.cadence.desktop";

/// Formats a macOS `launchd` user agent plist for unbundled runs.
pub fn launchd_plist(exe_path: &Path) -> String {
    let exe = xml_escape(&exe_path.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LAUNCHD_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
    )
}

/// Formats an XDG autostart `.desktop` entry for Linux.
pub fn xdg_desktop_entry(exe_path: &Path) -> String {
    let exec = desktop_exec_escape(&exe_path.to_string_lossy());
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Cadence\n\
         Comment=Local voice dictation\n\
         Exec={exec}\n\
         Terminal=false\n\
         Categories=Utility;\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

fn desktop_exec_escape(s: &str) -> String {
    if !s.chars().any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '$')) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if matches!(c, '"' | '\\' | '$' | '`') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

pub fn is_enabled() -> bool {
    platform::is_enabled()
}

pub fn set_enabled(enabled: bool) -> Result<()> {
    platform::set_enabled(enabled)
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use anyhow::{anyhow, Context};
    use objc2::msg_send;
    use objc2::rc::{autoreleasepool, Retained};
    use objc2::runtime::{AnyClass, AnyObject, Bool};

    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}

    const SM_APP_SERVICE_STATUS_ENABLED: isize = 1;
    const SM_APP_SERVICE_STATUS_REQUIRES_APPROVAL: isize = 2;

    fn is_app_bundle(exe: &Path) -> bool {
        let mut comps = exe.components().rev();
        let _bin = comps.next();
        let macos = comps.next().and_then(|c| c.as_os_str().to_str());
        let contents = comps.next().and_then(|c| c.as_os_str().to_str());
        let bundle = comps.next().and_then(|c| c.as_os_str().to_str());
        macos == Some("MacOS")
            && contents == Some("Contents")
            && bundle.is_some_and(|b| b.ends_with(".app"))
    }

    fn launch_agent_path() -> Result<PathBuf> {
        let home = std::env::var_os("HOME").ok_or_else(|| anyhow!("HOME is not set"))?;
        Ok(PathBuf::from(home)
            .join("Library/LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist")))
    }

    fn sm_main_service() -> Option<Retained<AnyObject>> {
        unsafe {
            let cls = AnyClass::get(c"SMAppService")?;
            let svc: Retained<AnyObject> = msg_send![cls, mainAppService];
            Some(svc)
        }
    }

    fn ns_error_desc(err: *mut AnyObject) -> String {
        if err.is_null() {
            return "unknown ServiceManagement error".into();
        }
        unsafe {
            let desc: *const AnyObject = msg_send![err, localizedDescription];
            if desc.is_null() {
                return "ServiceManagement error".into();
            }
            let ptr: *const std::ffi::c_char = msg_send![desc, UTF8String];
            if ptr.is_null() {
                return "ServiceManagement error".into();
            }
            std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    }

    pub fn is_enabled() -> bool {
        if std::env::current_exe().ok().is_some_and(|p| is_app_bundle(&p)) {
            return autoreleasepool(|_| {
                let Some(svc) = sm_main_service() else {
                    return false;
                };
                let status: isize = unsafe { msg_send![&*svc, status] };
                status == SM_APP_SERVICE_STATUS_ENABLED || status == SM_APP_SERVICE_STATUS_REQUIRES_APPROVAL
            });
        }
        launch_agent_path().map(|p| p.exists()).unwrap_or(false)
    }

    pub fn set_enabled(enabled: bool) -> Result<()> {
        let exe = std::env::current_exe().context("locating cadence executable")?;
        if is_app_bundle(&exe) {
            return autoreleasepool(|_| {
                let svc = sm_main_service().ok_or_else(|| anyhow!("SMAppService unavailable (requires macOS 13+)"))?;
                let mut err: *mut AnyObject = std::ptr::null_mut();
                let ok: Bool = unsafe {
                    if enabled {
                        msg_send![&*svc, registerAndReturnError: &mut err]
                    } else {
                        msg_send![&*svc, unregisterAndReturnError: &mut err]
                    }
                };
                if ok.as_bool() {
                    Ok(())
                } else {
                    Err(anyhow!("failed to update login item: {}", ns_error_desc(err)))
                }
            });
        }
        let plist_path = launch_agent_path()?;
        if enabled {
            if let Some(dir) = plist_path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&plist_path, launchd_plist(&exe))?;
        } else if let Err(e) = std::fs::remove_file(&plist_path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(e.into());
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    use anyhow::{anyhow, Context};

    const HKEY_CURRENT_USER: *mut c_void = 0x8000_0001usize as *mut c_void;
    const KEY_READ: u32 = 0x20019;
    const KEY_WRITE: u32 = 0x20006;
    const REG_SZ: u32 = 1;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_FILE_NOT_FOUND: i32 = 2;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(
            hkey: *mut c_void,
            sub_key: *const u16,
            options: u32,
            sam_desired: u32,
            phk_result: *mut *mut c_void,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: *mut c_void,
            value_name: *const u16,
            reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            hkey: *mut c_void,
            value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> i32;
        fn RegDeleteValueW(hkey: *mut c_void, value_name: *const u16) -> i32;
        fn RegCloseKey(hkey: *mut c_void) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const VALUE_NAME: &str = "Cadence";

    pub fn is_enabled() -> bool {
        let subkey = wide(RUN_KEY);
        let name = wide(VALUE_NAME);
        let mut hkey: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc != ERROR_SUCCESS {
            return false;
        }
        let mut size: u32 = 0;
        let q = unsafe {
            RegQueryValueExW(
                hkey,
                name.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            )
        };
        unsafe { RegCloseKey(hkey) };
        q == ERROR_SUCCESS && size > 2
    }

    pub fn set_enabled(enabled: bool) -> Result<()> {
        let subkey = wide(RUN_KEY);
        let name = wide(VALUE_NAME);
        let mut hkey: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey) };
        if rc != ERROR_SUCCESS {
            return Err(anyhow!("RegOpenKeyExW failed with code {rc}"));
        }
        let res = if enabled {
            let exe = std::env::current_exe().context("locating cadence executable")?;
            let quoted = format!("\"{}\"", exe.to_string_lossy());
            let data: Vec<u16> = quoted.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = (data.len() * 2) as u32;
            let wr = unsafe {
                RegSetValueExW(hkey, name.as_ptr(), 0, REG_SZ, data.as_ptr() as *const u8, bytes)
            };
            if wr == ERROR_SUCCESS {
                Ok(())
            } else {
                Err(anyhow!("RegSetValueExW failed with code {wr}"))
            }
        } else {
            let dr = unsafe { RegDeleteValueW(hkey, name.as_ptr()) };
            if dr == ERROR_SUCCESS || dr == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(anyhow!("RegDeleteValueW failed with code {dr}"))
            }
        };
        unsafe { RegCloseKey(hkey) };
        res
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use super::*;
    use anyhow::{anyhow, Context};

    fn desktop_path() -> Result<PathBuf> {
        let base = if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            PathBuf::from(xdg)
        } else {
            let home = std::env::var_os("HOME").ok_or_else(|| anyhow!("HOME is not set"))?;
            PathBuf::from(home).join(".config")
        };
        Ok(base.join("autostart").join("cadence.desktop"))
    }

    pub fn is_enabled() -> bool {
        desktop_path().is_ok_and(|p| p.exists())
    }

    pub fn set_enabled(enabled: bool) -> Result<()> {
        let path = desktop_path()?;
        if enabled {
            let exe = std::env::current_exe().context("locating cadence executable")?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, xdg_desktop_entry(&exe))?;
        } else if let Err(e) = std::fs::remove_file(&path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(e.into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_launchd_plist_with_xml_escaping() {
        let plist = launchd_plist(Path::new("/Applications/Cadence & Co/cadence<dev>"));
        assert!(plist.contains("<string>dev.cadence.desktop</string>"));
        assert!(plist.contains("<string>/Applications/Cadence &amp; Co/cadence&lt;dev&gt;</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>\n    <true/>"));
    }

    #[test]
    fn formats_xdg_desktop_entry_with_exec_quoting() {
        let simple = xdg_desktop_entry(Path::new("/usr/bin/cadence-desktop"));
        assert!(simple.contains("Exec=/usr/bin/cadence-desktop\n"));
        assert!(simple.contains("X-GNOME-Autostart-enabled=true\n"));

        let spaced = xdg_desktop_entry(Path::new("/opt/My Apps/cadence-desktop"));
        assert!(spaced.contains("Exec=\"/opt/My Apps/cadence-desktop\"\n"));
    }
}
