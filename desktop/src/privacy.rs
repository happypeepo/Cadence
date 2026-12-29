//! Local per-app privacy blacklist: detects sensitive apps (password managers,
//! private/incognito browser windows, or user-listed apps) without recording or
//! transmitting window contents, so wake-word standby, history/notes, and AI rewrites pause.

use crate::settings::Settings;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActiveAppInfo {
    pub app_id: Option<String>,
    pub app_name: Option<String>,
    pub window_title: Option<String>,
    pub is_secure_field: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivacyMatch {
    pub app_label: String,
    pub reason: String,
}

const PASSWORD_MANAGERS: &[(&str, &str)] = &[
    ("1password", "1Password"),
    ("com.agilebits", "1Password"),
    ("bitwarden", "Bitwarden"),
    ("keepassxc", "KeePassXC"),
    ("keepass", "KeePass"),
    ("com.apple.passwords", "Passwords"),
    ("keychainaccess", "Keychain Access"),
    ("com.apple.keychainaccess", "Keychain Access"),
    ("dashlane", "Dashlane"),
    ("protonpass", "Proton Pass"),
    ("proton pass", "Proton Pass"),
    ("enpass", "Enpass"),
    ("nordpass", "NordPass"),
    ("lastpass", "LastPass"),
    ("vaultwarden", "Vaultwarden"),
    ("org.gnome.seahorse", "Seahorse"),
    ("seahorse", "Seahorse"),
];

const PRIVATE_WINDOW_MARKERS: &[&str] = &[
    "incognito",
    "private browsing",
    "inprivate",
    "private window",
    "— private",
    "- private",
];

/// Matches active app metadata against universal password fields, built-in password managers,
/// private browser window markers, and the user's custom blacklist entries.
pub fn match_app(
    info: &ActiveAppInfo,
    enabled: bool,
    block_private_windows: bool,
    custom_list: &[String],
) -> Option<PrivacyMatch> {
    let label = info
        .app_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| info.app_id.as_deref().filter(|s| !s.trim().is_empty()));

    // Universal password-field guard: any focused OS-reported password field pauses dictation,
    // history, notes, and AI rewrites regardless of app name, window title, or blacklist toggle.
    if info.is_secure_field {
        return Some(PrivacyMatch {
            app_label: label.unwrap_or("Password field").to_string(),
            reason: "password field".into(),
        });
    }

    if !enabled {
        return None;
    }

    let id_lc = info.app_id.as_deref().unwrap_or("").to_ascii_lowercase();
    let name_lc = info.app_name.as_deref().unwrap_or("").to_ascii_lowercase();
    let title_lc = info
        .window_title
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();

    let label = label.unwrap_or("Private app").to_string();

    for (needle, display) in PASSWORD_MANAGERS {
        if id_lc.contains(needle) || name_lc.contains(needle) {
            return Some(PrivacyMatch {
                app_label: (*display).to_string(),
                reason: "password manager".into(),
            });
        }
    }

    if block_private_windows
        && !title_lc.is_empty()
        && PRIVATE_WINDOW_MARKERS.iter().any(|m| title_lc.contains(m))
    {
        return Some(PrivacyMatch {
            app_label: label,
            reason: "private browser window".into(),
        });
    }

    for entry in custom_list {
        let needle = entry.trim().to_ascii_lowercase();
        if needle.is_empty() {
            continue;
        }
        if id_lc.contains(&needle) || name_lc.contains(&needle) || title_lc.contains(&needle) {
            return Some(PrivacyMatch {
                app_label: label,
                reason: format!("custom blacklist ({})", entry.trim()),
            });
        }
    }

    None
}

/// Checks whether the currently focused external application is privacy-blacklisted
/// or has focus inside a secure password field.
pub fn check_focused_app(settings: &Settings) -> Option<PrivacyMatch> {
    let info = focused_app_info()?;
    match_app(
        &info,
        settings.privacy_blacklist_enabled,
        settings.privacy_block_private_windows,
        &settings.privacy_blacklist,
    )
}

/// Returns `Some(PrivacyMatch)` if an external AI / BYOK rewrite or summary step should
/// be blocked for the currently focused application.
pub fn is_ai_blocked(settings: &Settings) -> Option<PrivacyMatch> {
    check_focused_app(settings)
}

/// Queries metadata about the currently focused non-Cadence application.
/// Returns `None` in headless/unit-test environments.
pub fn focused_app_info() -> Option<ActiveAppInfo> {
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        platform_focused_app_info()
    }
}

#[cfg(all(not(test), target_os = "macos"))]
fn platform_focused_app_info() -> Option<ActiveAppInfo> {
    let (app_id, app_name, window_title, is_secure_field) = crate::insert::frontmost_app_metadata()?;
    Some(ActiveAppInfo {
        app_id,
        app_name,
        window_title,
        is_secure_field,
    })
}

#[cfg(all(not(test), target_os = "windows"))]
fn platform_focused_app_info() -> Option<ActiveAppInfo> {
    use std::path::Path;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
    };

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == std::process::id() {
            return None;
        }

        let mut title_buf = [0u16; 512];
        let title_len = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
        let window_title = (title_len > 0)
            .then(|| String::from_utf16_lossy(&title_buf[..title_len as usize]))
            .filter(|s| !s.trim().is_empty());

        let mut app_id = None;
        let mut app_name = None;
        let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !proc_handle.is_null() {
            let mut exe_buf = [0u16; 1024];
            let mut size = exe_buf.len() as u32;
            if QueryFullProcessImageNameW(proc_handle, 0, exe_buf.as_mut_ptr(), &mut size) != 0
                && size > 0
            {
                let full = String::from_utf16_lossy(&exe_buf[..size as usize]);
                if let Some(base) = Path::new(&full).file_name().and_then(|s| s.to_str()) {
                    app_id = Some(base.to_string());
                    app_name = Path::new(base)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .map(str::to_string);
                }
            }
            CloseHandle(proc_handle);
        }

        Some(ActiveAppInfo {
            app_id,
            app_name,
            window_title,
            is_secure_field: crate::insert::focused_field_is_secure(),
        })
    }
}

#[cfg(all(not(test), target_os = "linux"))]
fn platform_focused_app_info() -> Option<ActiveAppInfo> {
    let is_secure_field = crate::insert::focused_field_is_secure();
    if let Some(mut info) = x11_focused_app_info() {
        info.is_secure_field = is_secure_field;
        return Some(info);
    }
    is_secure_field.then(|| ActiveAppInfo {
        app_id: None,
        app_name: None,
        window_title: None,
        is_secure_field: true,
    })
}

#[cfg(all(not(test), target_os = "linux"))]
fn x11_focused_app_info() -> Option<ActiveAppInfo> {
    use x11rb::connection::Connection;
    use x11rb::properties::WmClass;
    use x11rb::protocol::xproto::{self, AtomEnum, Window};

    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let screen = conn.setup().roots.get(screen_num)?;
    let root = screen.root;

    let active_atom = xproto::intern_atom(&conn, true, b"_NET_ACTIVE_WINDOW")
        .ok()?
        .reply()
        .ok()?
        .atom;
    if active_atom == 0 {
        return None;
    }
    let active_reply = xproto::get_property(&conn, false, root, active_atom, AtomEnum::WINDOW, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    let win: Window = active_reply.value32()?.next()?;
    if win == 0 {
        return None;
    }

    let wm_class = WmClass::get(&conn, win).ok()?.reply_unchecked().ok().flatten();
    let app_id = wm_class
        .as_ref()
        .and_then(|c| std::str::from_utf8(c.class()).ok())
        .map(|s| s.trim_matches('\0').to_string())
        .filter(|s| !s.is_empty());
    let app_name = wm_class
        .as_ref()
        .and_then(|c| std::str::from_utf8(c.instance()).ok())
        .map(|s| s.trim_matches('\0').to_string())
        .filter(|s| !s.is_empty());

    let net_wm_name = xproto::intern_atom(&conn, true, b"_NET_WM_NAME")
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.atom)
        .unwrap_or(0);
    let utf8_atom = xproto::intern_atom(&conn, true, b"UTF8_STRING")
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.atom)
        .unwrap_or(0);

    let mut window_title = None;
    if net_wm_name != 0 && utf8_atom != 0 {
        if let Ok(cookie) = xproto::get_property(&conn, false, win, net_wm_name, utf8_atom, 0, 1024) {
            if let Ok(Some(reply)) = cookie.reply_unchecked() {
                if let Ok(title) = std::str::from_utf8(&reply.value) {
                    let trimmed = title.trim_matches('\0').trim();
                    if !trimmed.is_empty() {
                        window_title = Some(trimmed.to_string());
                    }
                }
            }
        }
    }
    if window_title.is_none() {
        if let Ok(cookie) =
            xproto::get_property(&conn, false, win, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 1024)
        {
            if let Ok(Some(reply)) = cookie.reply_unchecked() {
                if let Ok(title) = std::str::from_utf8(&reply.value) {
                    let trimmed = title.trim_matches('\0').trim();
                    if !trimmed.is_empty() {
                        window_title = Some(trimmed.to_string());
                    }
                }
            }
        }
    }

    if app_id.as_deref() == Some("cadence-desktop")
        || app_name.as_deref() == Some("cadence-desktop")
    {
        return None;
    }

    Some(ActiveAppInfo {
        app_id,
        app_name,
        window_title,
        is_secure_field: false,
    })
}

#[cfg(all(not(test), not(any(target_os = "macos", target_os = "windows", target_os = "linux"))))]
fn platform_focused_app_info() -> Option<ActiveAppInfo> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_built_in_password_managers_case_insensitively() {
        for (id, name, expected) in [
            (Some("com.1password.1password"), Some("1Password"), "1Password"),
            (Some("com.bitwarden.desktop"), Some("Bitwarden"), "Bitwarden"),
            (Some("org.keepassxc.keepassxc"), Some("KeePassXC"), "KeePassXC"),
            (Some("com.apple.Passwords"), Some("Passwords"), "Passwords"),
            (Some("protonpass.exe"), Some("Proton Pass"), "Proton Pass"),
        ] {
            let info = ActiveAppInfo {
                app_id: id.map(str::to_string),
                app_name: name.map(str::to_string),
                window_title: None,
                is_secure_field: false,
            };
            let matched = match_app(&info, true, true, &[]).expect("expected match");
            assert_eq!(matched.app_label, expected);
            assert_eq!(matched.reason, "password manager");
        }
    }

    #[test]
    fn matches_private_browser_windows_when_enabled() {
        let info = ActiveAppInfo {
            app_id: Some("com.google.Chrome".into()),
            app_name: Some("Google Chrome".into()),
            window_title: Some("New Tab - Incognito".into()),
            is_secure_field: false,
        };
        let m = match_app(&info, true, true, &[]).unwrap();
        assert_eq!(m.app_label, "Google Chrome");
        assert_eq!(m.reason, "private browser window");

        assert!(match_app(&info, true, false, &[]).is_none());

        let normal = ActiveAppInfo {
            window_title: Some("Cadence Docs".into()),
            ..info
        };
        assert!(match_app(&normal, true, true, &[]).is_none());
    }

    #[test]
    fn matches_custom_blacklist_by_id_name_or_title() {
        let info = ActiveAppInfo {
            app_id: Some("com.tinyspeck.slackmacgap".into()),
            app_name: Some("Slack".into()),
            window_title: Some("Direct Message - Finance".into()),
            is_secure_field: false,
        };
        assert!(match_app(&info, true, true, &["   ".into(), "slackmacgap".into()]).is_some());
        assert!(match_app(&info, true, true, &["FINANCE".into()]).is_some());
        assert!(match_app(&info, false, true, &["slack".into()]).is_none());
    }

    #[test]
    fn secure_field_blocks_regardless_of_app_name_title_or_blacklist_toggle() {
        let ordinary_app = ActiveAppInfo {
            app_id: Some("com.apple.Safari".into()),
            app_name: Some("Safari".into()),
            window_title: Some("Sign In".into()),
            is_secure_field: true,
        };
        let m = match_app(&ordinary_app, true, false, &[]).expect("secure field must block");
        assert_eq!(m.app_label, "Safari");
        assert_eq!(m.reason, "password field");

        // Even with privacy blacklist disabled, universal password-field guard stays active.
        let m_disabled = match_app(&ordinary_app, false, false, &[]).expect("secure field always blocks");
        assert_eq!(m_disabled.app_label, "Safari");
        assert_eq!(m_disabled.reason, "password field");

        // Works even when app metadata is completely unavailable (e.g. pure Wayland).
        let anonymous = ActiveAppInfo {
            app_id: None,
            app_name: None,
            window_title: None,
            is_secure_field: true,
        };
        let m_anon = match_app(&anonymous, false, false, &[]).expect("anonymous secure field blocks");
        assert_eq!(m_anon.app_label, "Password field");
        assert_eq!(m_anon.reason, "password field");
    }
}
