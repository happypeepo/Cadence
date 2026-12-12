//! Automatic media ducking or pause/resume during active dictation via RAII `MediaGuard`.

use serde::{Deserialize, Serialize};

const USER_OVERRIDE_EPSILON: f32 = 0.02;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaAction {
    #[default]
    Keep,
    Duck,
    Pause,
}

/// Computes the ducked volume level given `original` in `0.0..=1.0` and `duck_ratio`.
pub fn compute_ducked_volume(original: f32, duck_ratio: f32) -> f32 {
    (original.clamp(0.0, 1.0) * duck_ratio.clamp(0.0, 1.0)).clamp(0.0, 1.0)
}

/// Returns `true` only if the user has not manually moved volume away from `target`.
pub fn should_restore_volume(current: f32, target: f32) -> bool {
    (current - target).abs() < USER_OVERRIDE_EPSILON
}

enum GuardKind {
    Duck { original: f32, target: f32 },
    Pause { state: platform::PauseState },
}

/// RAII guard that lowers or pauses background media while alive and restores it on `Drop`
/// unless the user manually changed volume/playback in the meantime.
pub struct MediaGuard {
    kind: GuardKind,
}

impl MediaGuard {
    pub fn engage(action: MediaAction, duck_ratio: f32) -> Option<Self> {
        match action {
            MediaAction::Keep => None,
            MediaAction::Duck => engage_duck(duck_ratio),
            MediaAction::Pause => {
                if let Some(state) = platform::pause_media() {
                    Some(Self { kind: GuardKind::Pause { state } })
                } else {
                    engage_duck(duck_ratio)
                }
            }
        }
    }
}

fn engage_duck(duck_ratio: f32) -> Option<MediaGuard> {
    let original = platform::get_volume()?;
    if original <= 0.001 {
        return None;
    }
    let target = compute_ducked_volume(original, duck_ratio);
    if (original - target).abs() < 0.005 {
        return None;
    }
    if platform::set_volume(target) {
        Some(MediaGuard { kind: GuardKind::Duck { original, target } })
    } else {
        None
    }
}

impl Drop for MediaGuard {
    fn drop(&mut self) {
        match &self.kind {
            GuardKind::Duck { original, target } => {
                if let Some(current) = platform::get_volume() {
                    if should_restore_volume(current, *target) {
                        let _ = platform::set_volume(*original);
                    }
                }
            }
            GuardKind::Pause { state } => platform::resume_media(state),
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;
    use std::process::Command;

    const K_AUDIO_OBJECT_SYSTEM_OBJECT: u32 = 1;
    const K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE: u32 = u32::from_be_bytes(*b"dOut");
    const K_AUDIO_HARDWARE_SERVICE_DEVICE_PROPERTY_VIRTUAL_MAIN_VOLUME: u32 = u32::from_be_bytes(*b"vmvc");
    const K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL: u32 = u32::from_be_bytes(*b"glob");
    const K_AUDIO_OBJECT_PROPERTY_SCOPE_OUTPUT: u32 = u32::from_be_bytes(*b"outp");
    const K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN: u32 = 0;

    #[repr(C)]
    struct AudioObjectPropertyAddress {
        selector: u32,
        scope: u32,
        element: u32,
    }

    #[link(name = "CoreAudio", kind = "framework")]
    unsafe extern "C" {
        fn AudioObjectHasProperty(object_id: u32, address: *const AudioObjectPropertyAddress) -> u8;
        fn AudioObjectIsPropertySettable(
            object_id: u32,
            address: *const AudioObjectPropertyAddress,
            is_settable: *mut u8,
        ) -> i32;
        fn AudioObjectGetPropertyData(
            object_id: u32,
            address: *const AudioObjectPropertyAddress,
            qualifier_data_size: u32,
            qualifier_data: *const c_void,
            io_data_size: *mut u32,
            out_data: *mut c_void,
        ) -> i32;
        fn AudioObjectSetPropertyData(
            object_id: u32,
            address: *const AudioObjectPropertyAddress,
            qualifier_data_size: u32,
            qualifier_data: *const c_void,
            data_size: u32,
            in_data: *const c_void,
        ) -> i32;
    }

    fn default_output_device() -> Option<u32> {
        let addr = AudioObjectPropertyAddress {
            selector: K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE,
            scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
            element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        };
        let mut device_id: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = unsafe {
            AudioObjectGetPropertyData(
                K_AUDIO_OBJECT_SYSTEM_OBJECT,
                &addr,
                0,
                std::ptr::null(),
                &mut size,
                (&mut device_id as *mut u32).cast(),
            )
        };
        (status == 0 && device_id != 0).then_some(device_id)
    }

    fn volume_addr() -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress {
            selector: K_AUDIO_HARDWARE_SERVICE_DEVICE_PROPERTY_VIRTUAL_MAIN_VOLUME,
            scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_OUTPUT,
            element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        }
    }

    pub fn get_volume() -> Option<f32> {
        let dev = default_output_device()?;
        let addr = volume_addr();
        if unsafe { AudioObjectHasProperty(dev, &addr) } == 0 {
            return None;
        }
        let mut vol: f32 = 0.0;
        let mut size = std::mem::size_of::<f32>() as u32;
        let status = unsafe {
            AudioObjectGetPropertyData(dev, &addr, 0, std::ptr::null(), &mut size, (&mut vol as *mut f32).cast())
        };
        (status == 0).then(|| vol.clamp(0.0, 1.0))
    }

    pub fn set_volume(volume: f32) -> bool {
        let Some(dev) = default_output_device() else {
            return false;
        };
        let addr = volume_addr();
        let mut settable: u8 = 0;
        let ok = unsafe { AudioObjectIsPropertySettable(dev, &addr, &mut settable) };
        if ok != 0 || settable == 0 {
            return false;
        }
        let vol = volume.clamp(0.0, 1.0);
        let status = unsafe {
            AudioObjectSetPropertyData(
                dev,
                &addr,
                0,
                std::ptr::null(),
                std::mem::size_of::<f32>() as u32,
                (&vol as *const f32).cast(),
            )
        };
        status == 0
    }

    pub struct PauseState {
        apps: Vec<&'static str>,
    }

    fn osascript_ok(script: &str) -> Option<String> {
        let out = Command::new("osascript").arg("-e").arg(script).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub fn pause_media() -> Option<PauseState> {
        let mut paused = Vec::new();
        for app in ["Music", "Spotify"] {
            let check = format!(
                "if application \"{app}\" is running then tell application \"{app}\" to return (player state as string)"
            );
            if osascript_ok(&check).as_deref() == Some("playing") {
                let cmd = format!("tell application \"{app}\" to pause");
                if osascript_ok(&cmd).is_some() {
                    paused.push(app);
                }
            }
        }
        (!paused.is_empty()).then_some(PauseState { apps: paused })
    }

    pub fn resume_media(state: &PauseState) {
        for &app in &state.apps {
            let check = format!(
                "if application \"{app}\" is running then tell application \"{app}\" to return (player state as string)"
            );
            if osascript_ok(&check).as_deref() == Some("paused") {
                let cmd = format!("tell application \"{app}\" to play");
                let _ = osascript_ok(&cmd);
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn run_ps(script: &str) -> Option<String> {
        let out = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    const VOLUME_HELPERS: &str = r#"
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
[Guid("5CDF2C82-841E-4546-9722-0CF74078229A"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IAudioEndpointVolume {
    int f0(); int f1(); int f2(); int f3();
    int SetMasterVolumeLevelScalar(float fLevel, Guid pguidEventContext);
    int f5();
    int GetMasterVolumeLevelScalar(out float pfLevel);
}
[Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDevice {
    int Activate(ref Guid id, int clsCtx, IntPtr activationParams, [MarshalAs(UnmanagedType.IUnknown)] out object ppInterface);
}
[Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDeviceEnumerator {
    int f0();
    int GetDefaultAudioEndpoint(int dataFlow, int role, out IMMDevice ppDevice);
}
[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]
public class MMDeviceEnumerator {}
public class VolHelper {
    static IAudioEndpointVolume Endpoint() {
        var enumr = (IMMDeviceEnumerator)(new MMDeviceEnumerator());
        IMMDevice dev; enumr.GetDefaultAudioEndpoint(0, 1, out dev);
        var iid = typeof(IAudioEndpointVolume).GUID;
        object ep; dev.Activate(ref iid, 23, IntPtr.Zero, out ep);
        return (IAudioEndpointVolume)ep;
    }
    public static float Get() { float v; Endpoint().GetMasterVolumeLevelScalar(out v); return v; }
    public static void Set(float v) { var g = Guid.Empty; Endpoint().SetMasterVolumeLevelScalar(v, g); }
}
"@
"#;

    pub fn get_volume() -> Option<f32> {
        let script = format!("{VOLUME_HELPERS}\n[VolHelper]::Get()");
        run_ps(&script)?.parse::<f32>().ok().map(|v| v.clamp(0.0, 1.0))
    }

    pub fn set_volume(volume: f32) -> bool {
        let vol = volume.clamp(0.0, 1.0);
        let script = format!("{VOLUME_HELPERS}\n[VolHelper]::Set({vol:.4})");
        run_ps(&script).is_some()
    }

    pub struct PauseState;

    fn smtc_script(action: &str) -> String {
        format!(
            r#"
$null = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager, Windows.Media.Control, ContentType=WindowsRuntime]
$mgr = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager]::RequestAsync().GetAwaiter().GetResult()
$s = $mgr.GetCurrentSession()
if ($null -eq $s) {{ exit 1 }}
$info = $s.GetPlaybackInfo()
if ("{action}" -eq "pause") {{
    if ($info.PlaybackStatus -eq 'Playing') {{ $null = $s.TryPauseAsync().GetAwaiter().GetResult(); "ok" }} else {{ exit 1 }}
}} else {{
    if ($info.PlaybackStatus -eq 'Paused') {{ $null = $s.TryPlayAsync().GetAwaiter().GetResult() }}
}}
"#
        )
    }

    pub fn pause_media() -> Option<PauseState> {
        (run_ps(&smtc_script("pause")).as_deref() == Some("ok")).then_some(PauseState)
    }

    pub fn resume_media(_state: &PauseState) {
        let _ = run_ps(&smtc_script("resume"));
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::process::Command;

    fn cmd_out(bin: &str, args: &[&str]) -> Option<String> {
        let out = Command::new(bin).args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub fn get_volume() -> Option<f32> {
        if let Some(s) = cmd_out("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]) {
            for tok in s.split_whitespace() {
                if let Ok(v) = tok.parse::<f32>() {
                    return Some(v.clamp(0.0, 1.0));
                }
            }
        }
        if let Some(s) = cmd_out("pactl", &["get-sink-volume", "@DEFAULT_SINK@"]) {
            for tok in s.split_whitespace() {
                if let Some(pct) = tok.strip_suffix('%') {
                    if let Ok(v) = pct.parse::<f32>() {
                        return Some((v / 100.0).clamp(0.0, 1.0));
                    }
                }
            }
        }
        None
    }

    pub fn set_volume(volume: f32) -> bool {
        let v = volume.clamp(0.0, 1.0);
        let wp = format!("{v:.3}");
        if cmd_out("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", &wp]).is_some() {
            return true;
        }
        let pct = format!("{}%", (v * 100.0).round() as u32);
        cmd_out("pactl", &["set-sink-volume", "@DEFAULT_SINK@", &pct]).is_some()
    }

    pub struct PauseState {
        players: Vec<String>,
    }

    pub fn pause_media() -> Option<PauseState> {
        let list = cmd_out("playerctl", &["-l"])?;
        let mut paused = Vec::new();
        for player in list.lines().map(str::trim).filter(|p| !p.is_empty()) {
            if cmd_out("playerctl", &["-p", player, "status"]).as_deref() == Some("Playing") {
                if cmd_out("playerctl", &["-p", player, "pause"]).is_some() {
                    paused.push(player.to_string());
                }
            }
        }
        (!paused.is_empty()).then_some(PauseState { players: paused })
    }

    pub fn resume_media(state: &PauseState) {
        for player in &state.players {
            if cmd_out("playerctl", &["-p", player, "status"]).as_deref() == Some("Paused") {
                let _ = cmd_out("playerctl", &["-p", player, "play"]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_math_and_user_override_tolerance() {
        assert!((compute_ducked_volume(0.8, 0.25) - 0.2).abs() < 1e-6);
        assert!((compute_ducked_volume(1.5, 0.5) - 0.5).abs() < 1e-6);
        assert!((compute_ducked_volume(0.5, -0.2) - 0.0).abs() < 1e-6);

        assert!(should_restore_volume(0.20, 0.20));
        assert!(should_restore_volume(0.215, 0.20));
        assert!(!should_restore_volume(0.23, 0.20));
        assert!(!should_restore_volume(0.0, 0.20));
    }

    #[test]
    fn media_action_serde_and_keep_noop() {
        assert_eq!(MediaAction::default(), MediaAction::Keep);
        let json = serde_json::to_string(&MediaAction::Pause).unwrap();
        assert_eq!(json, "\"pause\"");
        let back: MediaAction = serde_json::from_str("\"duck\"").unwrap();
        assert_eq!(back, MediaAction::Duck);
        assert!(MediaGuard::engage(MediaAction::Keep, 0.2).is_none());
    }
}
