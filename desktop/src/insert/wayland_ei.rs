//! Pure-Rust Wayland keyboard delivery over XDG RemoteDesktop Portal / Mutter EIS (`libei` via `reis`).
//!
//! Only invoked by `atspi::deliver` after AT-SPI confirms the exact original focused editable field
//! is still active, preserving Cadence's verified-target delivery invariant.

use std::io::Write;
use std::path::{Path, PathBuf};

/// Linux evdev keycodes (`linux/input-event-codes.h`).
#[allow(dead_code)]
pub(crate) const EVDEV_LEFTCTRL: u32 = 29;
#[allow(dead_code)]
pub(crate) const EVDEV_LEFTSHIFT: u32 = 42;
#[allow(dead_code)]
pub(crate) const EVDEV_V: u32 = 47;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EiSessionMode {
    Portal,
    Mutter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KeyStep {
    pub(crate) code: u32,
    pub(crate) shift: bool,
}

pub(crate) fn session_mode_from_env(override_val: Option<&str>) -> EiSessionMode {
    if override_val.is_some_and(|v| v.trim().eq_ignore_ascii_case("mutter")) {
        EiSessionMode::Mutter
    } else {
        EiSessionMode::Portal
    }
}

pub(crate) fn is_wayland_session(wayland_display: Option<&str>, session_type: Option<&str>) -> bool {
    wayland_display.is_some_and(|v| !v.trim().is_empty())
        || session_type.is_some_and(|v| v.trim().eq_ignore_ascii_case("wayland"))
}

pub(crate) fn should_try_fallback(wayland: bool, mode: EiSessionMode) -> bool {
    wayland || mode == EiSessionMode::Mutter
}

pub(crate) fn token_path_from(xdg_state_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    if let Some(state) = xdg_state_home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(state).join("cadence").join("remote-desktop-token"));
    }
    let home = home.map(str::trim).filter(|s| !s.is_empty())?;
    Some(
        PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("cadence")
            .join("remote-desktop-token"),
    )
}

/// Persists a RemoteDesktop portal restore token atomically with `0600` permissions on Unix.
/// A blank token removes any existing token file.
pub(crate) fn save_restore_token(path: &Path, token: &str) -> std::io::Result<()> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        };
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut file = open_private_file(&tmp)?;
    file.write_all(trimmed.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
}

fn open_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

pub(crate) fn load_restore_token(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Encodes printable US-ASCII (`0x20..=0x7E`) into Linux evdev keycodes.
/// Returns `None` for control characters or any non-ASCII Unicode scalar so callers fall back to
/// clipboard paste over `libei`.
pub(crate) fn encode_ascii_keys(text: &str) -> Option<Vec<KeyStep>> {
    let mut out = Vec::with_capacity(text.len());
    for ch in text.chars() {
        let (code, shift) = ascii_to_evdev(ch)?;
        out.push(KeyStep { code, shift });
    }
    Some(out)
}

fn ascii_to_evdev(ch: char) -> Option<(u32, bool)> {
    // Standard US QWERTY evdev scancodes (linux/input-event-codes.h).
    // shortcut: assumes US layout for direct ASCII typing; non-ASCII text uses clipboard Ctrl+V.
    let pair = match ch {
        'a' => (30, false), 'A' => (30, true),
        'b' => (48, false), 'B' => (48, true),
        'c' => (46, false), 'C' => (46, true),
        'd' => (32, false), 'D' => (32, true),
        'e' => (18, false), 'E' => (18, true),
        'f' => (33, false), 'F' => (33, true),
        'g' => (34, false), 'G' => (34, true),
        'h' => (35, false), 'H' => (35, true),
        'i' => (23, false), 'I' => (23, true),
        'j' => (36, false), 'J' => (36, true),
        'k' => (37, false), 'K' => (37, true),
        'l' => (38, false), 'L' => (38, true),
        'm' => (50, false), 'M' => (50, true),
        'n' => (49, false), 'N' => (49, true),
        'o' => (24, false), 'O' => (24, true),
        'p' => (25, false), 'P' => (25, true),
        'q' => (16, false), 'Q' => (16, true),
        'r' => (19, false), 'R' => (19, true),
        's' => (31, false), 'S' => (31, true),
        't' => (20, false), 'T' => (20, true),
        'u' => (22, false), 'U' => (22, true),
        'v' => (47, false), 'V' => (47, true),
        'w' => (17, false), 'W' => (17, true),
        'x' => (45, false), 'X' => (45, true),
        'y' => (21, false), 'Y' => (21, true),
        'z' => (44, false), 'Z' => (44, true),
        '1' => (2, false),  '!' => (2, true),
        '2' => (3, false),  '@' => (3, true),
        '3' => (4, false),  '#' => (4, true),
        '4' => (5, false),  '$' => (5, true),
        '5' => (6, false),  '%' => (6, true),
        '6' => (7, false),  '^' => (7, true),
        '7' => (8, false),  '&' => (8, true),
        '8' => (9, false),  '*' => (9, true),
        '9' => (10, false), '(' => (10, true),
        '0' => (11, false), ')' => (11, true),
        '-' => (12, false), '_' => (12, true),
        '=' => (13, false), '+' => (13, true),
        '[' => (26, false), '{' => (26, true),
        ']' => (27, false), '}' => (27, true),
        ';' => (39, false), ':' => (39, true),
        '\'' => (40, false), '"' => (40, true),
        '`' => (41, false), '~' => (41, true),
        '\\' => (43, false), '|' => (43, true),
        ',' => (51, false), '<' => (51, true),
        '.' => (52, false), '>' => (52, true),
        '/' => (53, false), '?' => (53, true),
        ' ' => (57, false),
        _ => return None,
    };
    Some(pair)
}

#[cfg(target_os = "linux")]
mod runtime {
    use super::*;
    use std::collections::HashMap;
    use std::io::{ErrorKind, Read};
    use std::os::unix::net::UnixStream;
    use std::process::{Command as ProcessCommand, Stdio};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{mpsc, Mutex, OnceLock};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use reis::ei;
    use reis::enumflags2::BitFlags;
    use reis::event::{Device, DeviceCapability, EiEvent, EiEventConverter};
    use reis::PendingRequestResult;
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedFd, OwnedObjectPath, OwnedValue, Value};

    const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const PORTAL_RD_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
    const PORTAL_REQ_IFACE: &str = "org.freedesktop.portal.Request";
    const MUTTER_RD_DEST: &str = "org.gnome.Mutter.RemoteDesktop";
    const MUTTER_RD_PATH: &str = "/org/gnome/Mutter/RemoteDesktop";
    const MUTTER_SESSION_IFACE: &str = "org.gnome.Mutter.RemoteDesktop.Session";
    const WAYLAND_TEXT_MIME: &str = "text/plain;charset=utf-8";
    const MAX_CLIPBOARD_BYTES: usize = 8 * 1024 * 1024;
    const READY_TIMEOUT: Duration = Duration::from_secs(5);
    const CMD_TIMEOUT: Duration = Duration::from_secs(3);

    static TOKEN_SEQ: AtomicU32 = AtomicU32::new(1);
    static CLIENT: OnceLock<Mutex<Option<EiClient>>> = OnceLock::new();

    enum EiCommand {
        TypeKeys(Vec<KeyStep>),
        KeyChord(Vec<u32>),
    }

    struct EiClient {
        tx: mpsc::Sender<(EiCommand, mpsc::Sender<Result<(), String>>)>,
    }

    impl EiClient {
        fn connect() -> Result<Self, String> {
            let mode = session_mode_from_env(std::env::var("CADENCE_LINUX_INPUT").ok().as_deref());
            let (stream, dbus) = match mode {
                EiSessionMode::Mutter => connect_mutter_eis()?,
                EiSessionMode::Portal => connect_portal_eis()?,
            };
            let (tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::channel();
            std::thread::Builder::new()
                .name("cadence-wayland-ei".into())
                .spawn(move || {
                    // Keep the D-Bus connection alive for the lifetime of the EIS session.
                    let _keep_dbus = dbus;
                    ei_worker_loop(stream, rx, ready_tx);
                })
                .map_err(|e| format!("failed spawning libei worker: {e}"))?;
            match ready_rx.recv_timeout(READY_TIMEOUT) {
                Ok(Ok(())) => Ok(Self { tx }),
                Ok(Err(e)) => Err(e),
                Err(_) => Err("libei keyboard device did not become ready in time".into()),
            }
        }

        fn send(&self, cmd: EiCommand) -> Option<Result<(), String>> {
            let (reply_tx, reply_rx) = mpsc::channel();
            self.tx.send((cmd, reply_tx)).ok()?;
            reply_rx.recv_timeout(CMD_TIMEOUT).ok()
        }
    }

    pub(crate) fn is_fallback_eligible() -> bool {
        let wayland = is_wayland_session(
            std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
            std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
        );
        let mode = session_mode_from_env(std::env::var("CADENCE_LINUX_INPUT").ok().as_deref());
        should_try_fallback(wayland, mode)
    }

    pub(crate) fn deliver_text(text: &str) -> Result<(), String> {
        if text.is_empty() || text.chars().any(char::is_control) {
            return Err("invalid text for libei delivery".into());
        }
        if let Some(steps) = encode_ascii_keys(text) {
            return run_with_reconnect(EiCommand::TypeKeys(steps));
        }
        deliver_unicode_via_clipboard(text)
    }

    fn run_with_reconnect(cmd: EiCommand) -> Result<(), String> {
        let slot = CLIENT.get_or_init(|| Mutex::new(None));
        let mut guard = slot.lock().map_err(|_| "libei client lock poisoned".to_string())?;
        for attempt in 0..2 {
            if guard.is_none() {
                *guard = Some(EiClient::connect()?);
            }
            let payload = match &cmd {
                EiCommand::TypeKeys(k) => EiCommand::TypeKeys(k.clone()),
                EiCommand::KeyChord(c) => EiCommand::KeyChord(c.clone()),
            };
            if let Some(res) = guard.as_ref().unwrap().send(payload) {
                return res;
            }
            // Compositor closed the session (e.g. user stopped remote control); reconnect once.
            *guard = None;
            if attempt == 1 {
                return Err("libei session disconnected".into());
            }
        }
        Err("libei delivery failed".into())
    }

    fn timestamp_us() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_micros() as u64)
            .unwrap_or(0)
    }

    fn ei_worker_loop(
        stream: UnixStream,
        rx: mpsc::Receiver<(EiCommand, mpsc::Sender<Result<(), String>>)>,
        ready_tx: mpsc::Sender<Result<(), String>>,
    ) {
        let context = match ei::Context::new(stream) {
            Ok(c) => c,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("libei context init failed: {e}")));
                return;
            }
        };
        let handshake = match reis::handshake::ei_handshake_blocking(
            &context,
            "Cadence",
            ei::handshake::ContextType::Sender,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("libei handshake failed: {e}")));
                return;
            }
        };

        let mut converter = EiEventConverter::new(&context, handshake);
        let mut keyboard: Option<Device> = None;
        let mut keyboard_resumed = false;
        let mut ready_sent = false;
        let mut sequence: u32 = 1;
        let start = Instant::now();

        loop {
            match context.read() {
                Ok(0) => {
                    if !ready_sent {
                        let _ = ready_tx.send(Err("libei socket closed before keyboard ready".into()));
                    }
                    return;
                }
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => {
                    if !ready_sent {
                        let _ = ready_tx.send(Err(format!("libei read error: {e}")));
                    }
                    return;
                }
            }

            while let Some(pending) = context.pending_event() {
                let event = match pending {
                    PendingRequestResult::Request(ev) => ev,
                    PendingRequestResult::ParseError(e) => {
                        if !ready_sent {
                            let _ = ready_tx.send(Err(format!("libei parse error: {e}")));
                        }
                        return;
                    }
                    PendingRequestResult::InvalidObject(_) => continue,
                };
                if let Err(e) = converter.handle_event(event) {
                    if !ready_sent {
                        let _ = ready_tx.send(Err(format!("libei event error: {e}")));
                    }
                    return;
                }
            }

            while let Some(ev) = converter.next_event() {
                match ev {
                    EiEvent::SeatAdded(s) => {
                        s.seat.bind_capabilities(BitFlags::from(DeviceCapability::Keyboard));
                        let _ = converter.connection().flush();
                    }
                    EiEvent::DeviceAdded(d) => {
                        if d.device.has_capability(DeviceCapability::Keyboard) {
                            keyboard = Some(d.device);
                        }
                    }
                    EiEvent::DeviceResumed(d) => {
                        if d.device.has_capability(DeviceCapability::Keyboard) {
                            keyboard = Some(d.device);
                            keyboard_resumed = true;
                            if !ready_sent {
                                ready_sent = true;
                                let _ = ready_tx.send(Ok(()));
                            }
                        }
                    }
                    EiEvent::DevicePaused(d) => {
                        if keyboard.as_ref().is_some_and(|k| k == &d.device) {
                            keyboard_resumed = false;
                        }
                    }
                    EiEvent::DeviceRemoved(d) => {
                        if keyboard.as_ref().is_some_and(|k| k == &d.device) {
                            keyboard = None;
                            keyboard_resumed = false;
                        }
                    }
                    EiEvent::Disconnected(_) => {
                        if !ready_sent {
                            let _ = ready_tx.send(Err("libei server disconnected".into()));
                        }
                        return;
                    }
                    _ => {}
                }
            }

            if !ready_sent && start.elapsed() > READY_TIMEOUT {
                let _ = ready_tx.send(Err("timed out waiting for libei keyboard device".into()));
                return;
            }

            if ready_sent {
                match rx.try_recv() {
                    Ok((cmd, reply)) => {
                        let res = execute_ei_command(
                            &converter,
                            keyboard.as_ref(),
                            keyboard_resumed,
                            &mut sequence,
                            cmd,
                        );
                        let _ = reply.send(res);
                    }
                    Err(mpsc::TryRecvError::Disconnected) => return,
                    Err(mpsc::TryRecvError::Empty) => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn execute_ei_command(
        converter: &EiEventConverter,
        device: Option<&Device>,
        resumed: bool,
        sequence: &mut u32,
        cmd: EiCommand,
    ) -> Result<(), String> {
        if !resumed {
            return Err("libei keyboard device is paused".into());
        }
        let dev = device.ok_or_else(|| "no libei keyboard device available".to_string())?;
        let kbd: ei::Keyboard = dev
            .interface()
            .ok_or_else(|| "libei device missing keyboard interface".to_string())?;
        let conn = converter.connection();
        let serial = conn.serial();
        let seq = *sequence;
        *sequence = sequence.wrapping_add(1).max(1);

        dev.device().start_emulating(serial, seq);
        match cmd {
            EiCommand::TypeKeys(steps) => {
                for step in steps {
                    if step.shift {
                        kbd.key(EVDEV_LEFTSHIFT, ei::keyboard::KeyState::Press);
                        dev.device().frame(conn.serial(), timestamp_us());
                    }
                    kbd.key(step.code, ei::keyboard::KeyState::Press);
                    dev.device().frame(conn.serial(), timestamp_us());
                    kbd.key(step.code, ei::keyboard::KeyState::Released);
                    dev.device().frame(conn.serial(), timestamp_us());
                    if step.shift {
                        kbd.key(EVDEV_LEFTSHIFT, ei::keyboard::KeyState::Released);
                        dev.device().frame(conn.serial(), timestamp_us());
                    }
                }
            }
            EiCommand::KeyChord(codes) => {
                for &code in &codes {
                    kbd.key(code, ei::keyboard::KeyState::Press);
                    dev.device().frame(conn.serial(), timestamp_us());
                }
                for &code in codes.iter().rev() {
                    kbd.key(code, ei::keyboard::KeyState::Released);
                    dev.device().frame(conn.serial(), timestamp_us());
                }
            }
        }
        dev.device().stop_emulating(conn.serial());
        conn.flush().map_err(|e| format!("libei flush failed: {e}"))
    }

    fn empty_options() -> HashMap<&'static str, Value<'static>> {
        HashMap::new()
    }

    fn connect_mutter_eis() -> Result<(UnixStream, Connection), String> {
        let conn = Connection::session().map_err(|e| format!("D-Bus session error: {e}"))?;
        let rd = Proxy::new(&conn, MUTTER_RD_DEST, MUTTER_RD_PATH, MUTTER_RD_DEST)
            .map_err(|e| format!("Mutter RemoteDesktop proxy error: {e}"))?;
        let session_path: OwnedObjectPath = rd
            .call("CreateSession", &())
            .map_err(|e| format!("Mutter CreateSession failed: {e}"))?;
        let session = Proxy::new(&conn, MUTTER_RD_DEST, session_path, MUTTER_SESSION_IFACE)
            .map_err(|e| format!("Mutter Session proxy error: {e}"))?;
        session
            .call::<_, _, ()>("Start", &())
            .map_err(|e| format!("Mutter Start failed: {e}"))?;
        let fd: OwnedFd = session
            .call("ConnectToEIS", &(empty_options(),))
            .map_err(|e| format!("Mutter ConnectToEIS failed: {e}"))?;
        Ok((UnixStream::from(std::os::fd::OwnedFd::from(fd)), conn))
    }

    fn portal_call(
        conn: &Connection,
        invoke: impl FnOnce(String) -> Result<OwnedObjectPath, String>,
    ) -> Result<HashMap<String, OwnedValue>, String> {
        let seq = TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
        let token = format!("cadence_{}_{}", std::process::id(), seq);
        let unique = conn
            .unique_name()
            .ok_or_else(|| "D-Bus connection missing unique name".to_string())?;
        let sender = unique.trim_start_matches(':').replace('.', "_");
        let expected_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
        let req = Proxy::new(conn, PORTAL_DEST, expected_path.as_str(), PORTAL_REQ_IFACE)
            .map_err(|e| format!("portal request proxy error: {e}"))?;
        let mut signals = req
            .receive_signal("Response")
            .map_err(|e| format!("portal Response signal error: {e}"))?;
        let _actual_path = invoke(token)?;
        let msg = signals
            .next()
            .ok_or_else(|| "portal closed without Response".to_string())?;
        let (code, results): (u32, HashMap<String, OwnedValue>) = msg
            .body()
            .deserialize()
            .map_err(|e| format!("portal Response decode error: {e}"))?;
        if code != 0 {
            return Err(format!("RemoteDesktop portal rejected request (code {code})"));
        }
        Ok(results)
    }

    fn connect_portal_eis() -> Result<(UnixStream, Connection), String> {
        let conn = Connection::session().map_err(|e| format!("D-Bus session error: {e}"))?;
        let rd = Proxy::new(&conn, PORTAL_DEST, PORTAL_PATH, PORTAL_RD_IFACE)
            .map_err(|e| format!("RemoteDesktop portal proxy error: {e}"))?;

        let created = portal_call(&conn, |handle_token| {
            let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
            opts.insert("handle_token", Value::from(handle_token));
            opts.insert("session_handle_token", Value::from("cadence_ei"));
            rd.call("CreateSession", &(opts,))
                .map_err(|e| format!("portal CreateSession failed: {e}"))
        })?;
        let session_str: &str = created
            .get("session_handle")
            .and_then(|v| v.downcast_ref::<&str>().ok())
            .ok_or_else(|| "portal CreateSession returned no session_handle".to_string())?;
        let session_path = OwnedObjectPath::try_from(session_str)
            .map_err(|e| format!("invalid portal session_handle: {e}"))?;

        let token_path = token_path_from(
            std::env::var("XDG_STATE_HOME").ok().as_deref(),
            std::env::var("HOME").ok().as_deref(),
        );
        let saved_token = token_path.as_deref().and_then(load_restore_token);

        portal_call(&conn, |handle_token| {
            let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
            opts.insert("handle_token", Value::from(handle_token));
            // 1 = KEYBOARD only (least privilege: no pointer or touchscreen access requested).
            opts.insert("types", Value::from(1u32));
            // 2 = persist permission across restarts until user revokes it.
            opts.insert("persist_mode", Value::from(2u32));
            if let Some(ref tok) = saved_token {
                opts.insert("restore_token", Value::from(tok.as_str()));
            }
            rd.call("SelectDevices", &(&session_path, opts))
                .map_err(|e| format!("portal SelectDevices failed: {e}"))
        })?;

        let started = portal_call(&conn, |handle_token| {
            let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
            opts.insert("handle_token", Value::from(handle_token));
            rd.call("Start", &(&session_path, "", opts))
                .map_err(|e| format!("portal Start failed: {e}"))
        })?;
        if let (Some(path), Some(new_token)) = (
            token_path.as_deref(),
            started
                .get("restore_token")
                .and_then(|v| v.downcast_ref::<&str>().ok()),
        ) {
            let _ = save_restore_token(path, new_token);
        }

        let fd: OwnedFd = rd
            .call("ConnectToEIS", &(&session_path, empty_options()))
            .map_err(|e| format!("portal ConnectToEIS failed: {e}"))?;
        Ok((UnixStream::from(std::os::fd::OwnedFd::from(fd)), conn))
    }

    enum SavedClipboard {
        Data { mime: String, bytes: Vec<u8> },
        Empty,
        SkipRestore,
    }

    fn snapshot_wl_clipboard() -> Result<SavedClipboard, String> {
        let out = ProcessCommand::new("wl-paste")
            .arg("--list-types")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| format!("wl-paste unavailable for non-ASCII Wayland delivery: {e}"))?;
        if !out.status.success() {
            return Ok(SavedClipboard::Empty);
        }
        let raw = String::from_utf8_lossy(&out.stdout);
        let types: Vec<&str> = raw.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if types.is_empty() {
            return Ok(SavedClipboard::Empty);
        }
        if types
            .iter()
            .any(|t| matches!(*t, "x-kde-passwordManagerHint" | "x-kde-passwordMangagerHint"))
        {
            return Ok(SavedClipboard::SkipRestore);
        }
        let mime = [WAYLAND_TEXT_MIME, "text/plain", "UTF8_STRING", "image/png"]
            .into_iter()
            .find(|p| types.contains(p))
            .or_else(|| types.first().copied())
            .unwrap()
            .to_string();
        let mut child = ProcessCommand::new("wl-paste")
            .args(["--no-newline", "--type", &mime])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("wl-paste spawn failed: {e}"))?;
        let mut buf = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            let _ = stdout.take((MAX_CLIPBOARD_BYTES + 1) as u64).read_to_end(&mut buf);
        }
        let status = child.wait().map_err(|e| format!("wl-paste wait failed: {e}"))?;
        if !status.success() || buf.len() > MAX_CLIPBOARD_BYTES {
            return Ok(SavedClipboard::SkipRestore);
        }
        Ok(SavedClipboard::Data { mime, bytes: buf })
    }

    fn set_wl_clipboard(mime: &str, bytes: &[u8]) -> Result<(), String> {
        let mut child = ProcessCommand::new("wl-copy")
            .args(["--type", mime])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("wl-copy unavailable for non-ASCII Wayland delivery: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(bytes)
                .map_err(|e| format!("wl-copy write failed: {e}"))?;
        }
        let status = child.wait().map_err(|e| format!("wl-copy wait failed: {e}"))?;
        if !status.success() {
            return Err(format!("wl-copy exited with {status}"));
        }
        Ok(())
    }

    fn deliver_unicode_via_clipboard(text: &str) -> Result<(), String> {
        let saved = snapshot_wl_clipboard()?;
        set_wl_clipboard(WAYLAND_TEXT_MIME, text.as_bytes())?;
        let res = run_with_reconnect(EiCommand::KeyChord(vec![EVDEV_LEFTCTRL, EVDEV_V]));
        std::thread::sleep(Duration::from_millis(40));
        // Only restore clipboard if it still holds the text we just placed there.
        let still_ours = ProcessCommand::new("wl-paste")
            .args(["--no-newline", "--type", WAYLAND_TEXT_MIME])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .is_ok_and(|o| o.status.success() && o.stdout == text.as_bytes());
        if still_ours {
            match saved {
                SavedClipboard::Data { mime, bytes } => {
                    let _ = set_wl_clipboard(&mime, &bytes);
                }
                SavedClipboard::Empty => {
                    let _ = ProcessCommand::new("wl-copy")
                        .arg("--clear")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                SavedClipboard::SkipRestore => {}
            }
        }
        res
    }
}

#[cfg(target_os = "linux")]
pub(crate) use runtime::{deliver_text, is_fallback_eligible};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_mode_defaults_to_portal_and_accepts_mutter_override() {
        assert_eq!(session_mode_from_env(None), EiSessionMode::Portal);
        assert_eq!(session_mode_from_env(Some("")), EiSessionMode::Portal);
        assert_eq!(session_mode_from_env(Some("portal")), EiSessionMode::Portal);
        assert_eq!(session_mode_from_env(Some("mutter")), EiSessionMode::Mutter);
        assert_eq!(session_mode_from_env(Some("MUTTER")), EiSessionMode::Mutter);
    }

    #[test]
    fn wayland_session_detection_checks_display_and_session_type() {
        assert!(is_wayland_session(Some("wayland-0"), None));
        assert!(is_wayland_session(None, Some("wayland")));
        assert!(is_wayland_session(None, Some("Wayland")));
        assert!(!is_wayland_session(Some(""), Some("x11")));
        assert!(!is_wayland_session(None, None));
    }

    #[test]
    fn fallback_gate_requires_wayland_or_mutter_override() {
        assert!(should_try_fallback(true, EiSessionMode::Portal));
        assert!(should_try_fallback(true, EiSessionMode::Mutter));
        assert!(should_try_fallback(false, EiSessionMode::Mutter));
        assert!(!should_try_fallback(false, EiSessionMode::Portal));
    }

    #[test]
    fn token_path_prefers_xdg_state_home_then_home_local_state() {
        assert_eq!(
            token_path_from(Some("/var/state"), Some("/home/u")),
            Some(PathBuf::from("/var/state/cadence/remote-desktop-token"))
        );
        assert_eq!(
            token_path_from(Some(""), Some("/home/u")),
            Some(PathBuf::from("/home/u/.local/state/cadence/remote-desktop-token"))
        );
        assert_eq!(
            token_path_from(None, Some("/home/u")),
            Some(PathBuf::from("/home/u/.local/state/cadence/remote-desktop-token"))
        );
        assert_eq!(token_path_from(None, None), None);
    }

    #[test]
    fn restore_token_round_trip_and_strict_permissions() {
        let dir = std::env::temp_dir().join(format!(
            "cadence-ei-token-test-{}",
            std::process::id()
        ));
        let path = dir.join("nested").join("remote-desktop-token");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(load_restore_token(&path), None);

        save_restore_token(&path, "  tok-abc-123 \n").unwrap();
        assert_eq!(load_restore_token(&path).as_deref(), Some("tok-abc-123"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Blank token clears cleanly without panicking.
        save_restore_token(&path, "   ").unwrap();
        assert_eq!(load_restore_token(&path), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ascii_key_encoding_maps_printable_and_rejects_control_or_unicode() {
        let steps = encode_ascii_keys("Hi 1!").expect("printable ASCII encodes");
        assert_eq!(
            steps,
            vec![
                KeyStep { code: 35, shift: true },  // 'H'
                KeyStep { code: 23, shift: false }, // 'i'
                KeyStep { code: 57, shift: false }, // ' '
                KeyStep { code: 2, shift: false },  // '1'
                KeyStep { code: 2, shift: true },   // '!'
            ]
        );
        assert_eq!(encode_ascii_keys(""), Some(vec![]));
        assert_eq!(encode_ascii_keys("line1\nline2"), None);
        assert_eq!(encode_ascii_keys("bad\0byte"), None);
        assert_eq!(encode_ascii_keys("café"), None);
    }
}
