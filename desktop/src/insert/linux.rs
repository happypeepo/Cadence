//! Linux clipboard snapshot/restore and keystroke injection for Wayland (`wl-copy`/`wl-paste` +
//! `wtype`/`ydotool`/`dotool`) and X11 (`arboard` + `enigo`).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WaylandPasteTool {
    Wtype,
    Ydotool,
    Dotool,
}

impl WaylandPasteTool {
    pub(super) fn paste_command_spec(self) -> (&'static str, &'static [&'static str], Option<&'static [u8]>) {
        match self {
            Self::Wtype => ("wtype", &["-M", "ctrl", "v", "-m", "ctrl"], None),
            Self::Ydotool => ("ydotool", &["key", "29:1", "47:1", "47:0", "29:0"], None),
            Self::Dotool => ("dotool", &[], Some(b"key ctrl+v\n")),
        }
    }
}

pub(super) fn is_wayland_env(wayland_display: Option<&str>, xdg_session_type: Option<&str>) -> bool {
    wayland_display.is_some_and(|v| !v.is_empty())
        || xdg_session_type.is_some_and(|v| v.eq_ignore_ascii_case("wayland"))
}

pub(super) fn select_wayland_paste_tool_with(
    mut has_bin: impl FnMut(&str) -> bool,
) -> Option<WaylandPasteTool> {
    if has_bin("wtype") {
        Some(WaylandPasteTool::Wtype)
    } else if has_bin("ydotool") {
        Some(WaylandPasteTool::Ydotool)
    } else if has_bin("dotool") {
        Some(WaylandPasteTool::Dotool)
    } else {
        None
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod imp {
    use super::*;
    use std::cell::RefCell;
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::{Command as ProcessCommand, Stdio};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use anyhow::{anyhow, bail, Result};
    use arboard::{Error as ArboardError, ImageData, SetExtLinux};
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};

    use crate::commands::{capitalize_first, Command};
    use crate::insert::{CommandOutcome, MAX_SNAPSHOT_BYTES};

    const PASTE_MODIFIER: Key = Key::Control;
    const X11_RELEASE_KEYS: [Key; 5] = [Key::Alt, Key::Meta, Key::Shift, Key::LShift, Key::RShift];
    const WAYLAND_TEXT_MIME: &str = "text/plain;charset=utf-8";

    static WAYLAND_PASTE_TOOL: OnceLock<Option<WaylandPasteTool>> = OnceLock::new();

    pub enum WaylandSaved {
        Data { mime: String, bytes: Vec<u8> },
        Empty,
        SkipRestore,
    }

    pub enum X11Saved {
        Text(String),
        Image(ImageData<'static>),
        FileList(Vec<PathBuf>),
        Html(String),
        NonText,
        Empty,
    }

    pub enum Saved {
        Wayland(WaylandSaved),
        X11(X11Saved),
    }

    thread_local! {
        static ENIGO: RefCell<Option<Enigo>> = const { RefCell::new(None) };
        static CLIPBOARD: RefCell<Option<arboard::Clipboard>> = const { RefCell::new(None) };
    }

    fn is_wayland() -> bool {
        let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
        let xdg_session_type = std::env::var("XDG_SESSION_TYPE").ok();
        is_wayland_env(wayland_display.as_deref(), xdg_session_type.as_deref())
    }

    fn binary_in_path(name: &str) -> bool {
        let Some(path) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&path).any(|dir| {
            let candidate = dir.join(name);
            candidate
                .metadata()
                .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        })
    }

    fn wayland_paste_tool() -> Result<WaylandPasteTool> {
        WAYLAND_PASTE_TOOL
            .get_or_init(|| select_wayland_paste_tool_with(binary_in_path))
            .ok_or_else(|| {
                anyhow!(
                    "dictation copied to clipboard, but no Wayland paste tool found; install wtype, ydotool, or dotool"
                )
            })
    }

    fn run_tool(bin: &str, args: &[&str], stdin_bytes: Option<&[u8]>) -> Result<()> {
        let mut cmd = ProcessCommand::new(bin);
        cmd.args(args).stdout(Stdio::null()).stderr(Stdio::piped());
        if stdin_bytes.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        let mut child = cmd.spawn().map_err(|e| anyhow!("failed running {bin}: {e}"))?;
        if let Some(bytes) = stdin_bytes {
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(bytes)?;
            }
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("{bin} failed ({}): {}", out.status, err.trim());
        }
        Ok(())
    }

    fn pick_wayland_mime(types: &[&str]) -> Option<String> {
        for preferred in [
            "text/plain;charset=utf-8",
            "text/plain",
            "UTF8_STRING",
            "image/png",
            "text/uri-list",
        ] {
            if types.iter().any(|&t| t == preferred) {
                return Some(preferred.to_string());
            }
        }
        if let Some(&img) = types.iter().find(|t| t.starts_with("image/")) {
            return Some(img.to_string());
        }
        types.first().map(|&t| t.to_string())
    }

    fn wl_paste_snapshot() -> Result<WaylandSaved> {
        let list_out = match ProcessCommand::new("wl-paste")
            .arg("--list-types")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        {
            Ok(out) => out,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                bail!("wl-paste not found; install wl-clipboard to dictate on Wayland");
            }
            Err(e) => bail!("failed running wl-paste: {e}"),
        };
        if !list_out.status.success() {
            return Ok(WaylandSaved::Empty);
        }
        let raw = String::from_utf8_lossy(&list_out.stdout);
        let types: Vec<&str> = raw.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if types.is_empty() {
            return Ok(WaylandSaved::Empty);
        }
        if types
            .iter()
            .any(|t| matches!(*t, "x-kde-passwordManagerHint" | "x-kde-passwordMangagerHint"))
        {
            return Ok(WaylandSaved::SkipRestore);
        }
        let Some(mime) = pick_wayland_mime(&types) else {
            return Ok(WaylandSaved::Empty);
        };

        let mut child = ProcessCommand::new("wl-paste")
            .args(["--no-newline", "--type", &mime])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| anyhow!("failed running wl-paste: {e}"))?;
        let mut buf = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            stdout
                .take((MAX_SNAPSHOT_BYTES + 1) as u64)
                .read_to_end(&mut buf)?;
        }
        let status = child.wait()?;
        if !status.success() {
            return Ok(WaylandSaved::SkipRestore);
        }
        if buf.len() > MAX_SNAPSHOT_BYTES {
            return Ok(WaylandSaved::SkipRestore);
        }
        Ok(WaylandSaved::Data { mime, bytes: buf })
    }

    fn wl_copy_set(mime: &str, bytes: &[u8]) -> Result<()> {
        // Redirect stdout/stderr to /dev/null because wl-copy forks a daemon that inherits open pipes.
        let mut child = match ProcessCommand::new("wl-copy")
            .args(["--type", mime])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                bail!("wl-copy not found; install wl-clipboard to dictate on Wayland");
            }
            Err(e) => bail!("failed running wl-copy: {e}"),
        };
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(bytes)?;
        }
        let status = child.wait()?;
        if !status.success() {
            bail!("wl-copy exited with {status}");
        }
        Ok(())
    }

    fn wl_paste_matches_text(text: &str) -> bool {
        let Ok(out) = ProcessCommand::new("wl-paste")
            .args(["--no-newline", "--type", WAYLAND_TEXT_MIME])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        else {
            return false;
        };
        out.status.success() && out.stdout == text.as_bytes()
    }

    fn wayland_paste(text: &str) -> Result<Option<Saved>> {
        let saved = wl_paste_snapshot()?;
        wl_copy_set(WAYLAND_TEXT_MIME, text.as_bytes())?;
        let tool = wayland_paste_tool()?;
        let (bin, args, stdin_bytes) = tool.paste_command_spec();
        run_tool(bin, args, stdin_bytes)?;
        Ok(Some(Saved::Wayland(saved)))
    }

    fn wayland_restore(text: &str, saved: WaylandSaved) -> Result<()> {
        if !wl_paste_matches_text(text) {
            return Ok(());
        }
        match saved {
            WaylandSaved::Data { mime, bytes } => wl_copy_set(&mime, &bytes)?,
            WaylandSaved::Empty => {
                let _ = ProcessCommand::new("wl-copy")
                    .arg("--clear")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            WaylandSaved::SkipRestore => {}
        }
        Ok(())
    }

    fn wayland_execute_command(cmd: &Command, last_text: Option<&str>) -> Result<CommandOutcome> {
        let mut outcome = CommandOutcome {
            updated_last_text: None,
            clipboard_restore: None,
        };
        let tool = wayland_paste_tool()?;
        let send_return = || match tool {
            WaylandPasteTool::Wtype => run_tool("wtype", &["-k", "Return"], None),
            WaylandPasteTool::Ydotool => run_tool("ydotool", &["key", "28:1", "28:0"], None),
            WaylandPasteTool::Dotool => run_tool("dotool", &[], Some(b"key return\n")),
        };
        let send_undo = || match tool {
            WaylandPasteTool::Wtype => run_tool("wtype", &["-M", "ctrl", "z", "-m", "ctrl"], None),
            WaylandPasteTool::Ydotool => {
                run_tool("ydotool", &["key", "29:1", "44:1", "44:0", "29:0"], None)
            }
            WaylandPasteTool::Dotool => run_tool("dotool", &[], Some(b"key ctrl+z\n")),
        };
        let send_backspaces = |count: usize| -> Result<()> {
            if count == 0 {
                return Ok(());
            }
            match tool {
                WaylandPasteTool::Wtype => {
                    let mut args = Vec::with_capacity(count * 2);
                    for _ in 0..count {
                        args.extend(["-k", "BackSpace"]);
                    }
                    run_tool("wtype", &args, None)
                }
                WaylandPasteTool::Ydotool => {
                    let mut args = Vec::with_capacity(1 + count * 2);
                    args.push("key".to_string());
                    for _ in 0..count {
                        args.push("14:1".to_string());
                        args.push("14:0".to_string());
                    }
                    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                    run_tool("ydotool", &refs, None)
                }
                WaylandPasteTool::Dotool => {
                    let script = "key backspace\n".repeat(count);
                    run_tool("dotool", &[], Some(script.as_bytes()))
                }
            }
        };

        match cmd {
            Command::NewLine | Command::Send => send_return()?,
            Command::NewParagraph => {
                send_return()?;
                send_return()?;
            }
            Command::Undo => {
                send_undo()?;
                outcome.updated_last_text = Some(String::new());
            }
            Command::DeleteThat => {
                if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                    send_backspaces(t.chars().count())?;
                } else {
                    send_undo()?;
                }
                outcome.updated_last_text = Some(String::new());
            }
            Command::SelectLastSentence => {
                if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                    let count = t.chars().count();
                    match tool {
                        WaylandPasteTool::Wtype => {
                            let mut args = Vec::with_capacity(4 + count * 2);
                            args.extend(["-M", "shift"]);
                            for _ in 0..count {
                                args.extend(["-k", "Left"]);
                            }
                            args.extend(["-m", "shift"]);
                            run_tool("wtype", &args, None)?;
                        }
                        WaylandPasteTool::Ydotool => {
                            let mut args = Vec::with_capacity(3 + count * 2);
                            args.push("key".to_string());
                            args.push("42:1".to_string());
                            for _ in 0..count {
                                args.push("105:1".to_string());
                                args.push("105:0".to_string());
                            }
                            args.push("42:0".to_string());
                            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                            run_tool("ydotool", &refs, None)?;
                        }
                        WaylandPasteTool::Dotool => {
                            let script = "key shift+left\n".repeat(count);
                            run_tool("dotool", &[], Some(script.as_bytes()))?;
                        }
                    }
                }
            }
            Command::CapitalizeThat => {
                if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                    send_backspaces(t.chars().count())?;
                    let cap = capitalize_first(t);
                    if let Some(saved) = wayland_paste(&cap)? {
                        outcome.clipboard_restore = Some((cap.clone(), saved));
                    }
                    outcome.updated_last_text = Some(cap);
                }
            }
            Command::StopListening | Command::SwitchLanguage(_) => {}
        }
        Ok(outcome)
    }

    fn with_enigo<R>(f: impl FnOnce(&mut Enigo) -> Result<R>) -> Result<R> {
        ENIGO.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = Some(
                    Enigo::new(&Settings::default())
                        .map_err(|e| anyhow!("can't send keystrokes ({e})"))?,
                );
            }
            let res = f(slot.as_mut().unwrap());
            if res.is_err() {
                *slot = None;
            }
            res
        })
    }

    fn with_clipboard<R>(f: impl FnOnce(&mut arboard::Clipboard) -> Result<R>) -> Result<R> {
        CLIPBOARD.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = Some(arboard::Clipboard::new()?);
            }
            let res = f(slot.as_mut().unwrap());
            if res.is_err() {
                *slot = None;
            }
            res
        })
    }

    fn release_x11_modifiers(keys: &mut Enigo) {
        for key in X11_RELEASE_KEYS {
            let _ = keys.key(key, Direction::Release);
        }
    }

    fn send_combo(keys: &mut Enigo, modifier: Key, ch: char) -> Result<()> {
        keys.key(modifier, Direction::Press)?;
        let r = keys.key(Key::Unicode(ch), Direction::Click);
        keys.key(modifier, Direction::Release)?;
        r?;
        Ok(())
    }

    fn snapshot_x11(cb: &mut arboard::Clipboard) -> X11Saved {
        let mut saw_conversion_failure = false;
        match cb.get_text() {
            Ok(text) => return X11Saved::Text(text),
            Err(ArboardError::ConversionFailure) => saw_conversion_failure = true,
            Err(_) => {}
        }
        match cb.get_image() {
            Ok(img) if img.bytes.len() <= MAX_SNAPSHOT_BYTES => return X11Saved::Image(img),
            Ok(_) | Err(ArboardError::ConversionFailure) => saw_conversion_failure = true,
            Err(_) => {}
        }
        match cb.get().file_list() {
            Ok(files) if !files.is_empty() => return X11Saved::FileList(files),
            Err(ArboardError::ConversionFailure) => saw_conversion_failure = true,
            _ => {}
        }
        match cb.get().html() {
            Ok(html) if !html.is_empty() => return X11Saved::Html(html),
            Err(ArboardError::ConversionFailure) => saw_conversion_failure = true,
            _ => {}
        }
        if saw_conversion_failure {
            X11Saved::NonText
        } else {
            X11Saved::Empty
        }
    }

    pub fn paste(text: &str) -> Result<Option<Saved>> {
        if text.is_empty() {
            return Ok(None);
        }
        if is_wayland() {
            return wayland_paste(text);
        }
        let saved = with_clipboard(|cb| {
            let saved = snapshot_x11(cb);
            cb.set()
                .exclude_from_history()
                .wait_until(Instant::now() + Duration::from_millis(20))
                .text(text)?;
            Ok(saved)
        })?;
        with_enigo(|keys| {
            release_x11_modifiers(keys);
            send_combo(keys, PASTE_MODIFIER, 'v')
        })?;
        Ok(Some(Saved::X11(saved)))
    }

    pub fn restore(text: &str, saved: Saved) -> Result<()> {
        match saved {
            Saved::Wayland(w) => wayland_restore(text, w),
            Saved::X11(x) => with_clipboard(|cb| {
                if cb.get_text().ok().as_deref() != Some(text) {
                    return Ok(());
                }
                let deadline = Instant::now() + Duration::from_millis(50);
                match x {
                    X11Saved::Text(s) => cb.set().wait_until(deadline).text(s)?,
                    X11Saved::Image(img) => cb.set().wait_until(deadline).image(img)?,
                    X11Saved::FileList(files) => cb.set().wait_until(deadline).file_list(&files)?,
                    X11Saved::Html(html) => cb.set().wait_until(deadline).html(html, None)?,
                    // Avoid wiping non-text clipboard entries we could not serialize directly.
                    X11Saved::NonText => {}
                    X11Saved::Empty => cb.clear()?,
                }
                Ok(())
            }),
        }
    }

    pub fn execute_command(cmd: &Command, last_text: Option<&str>) -> Result<CommandOutcome> {
        if matches!(cmd, Command::StopListening | Command::SwitchLanguage(_)) {
            return Ok(CommandOutcome {
                updated_last_text: None,
                clipboard_restore: None,
            });
        }
        if is_wayland() {
            return wayland_execute_command(cmd, last_text);
        }
        let mut outcome = CommandOutcome {
            updated_last_text: None,
            clipboard_restore: None,
        };
        let cap_to_paste = with_enigo(|keys| {
            release_x11_modifiers(keys);
            match cmd {
                Command::NewLine | Command::Send => {
                    keys.key(Key::Return, Direction::Click)?;
                    Ok(None)
                }
                Command::NewParagraph => {
                    keys.key(Key::Return, Direction::Click)?;
                    keys.key(Key::Return, Direction::Click)?;
                    Ok(None)
                }
                Command::Undo => {
                    send_combo(keys, PASTE_MODIFIER, 'z')?;
                    outcome.updated_last_text = Some(String::new());
                    Ok(None)
                }
                Command::DeleteThat => {
                    if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                        for _ in 0..t.chars().count() {
                            keys.key(Key::Backspace, Direction::Click)?;
                        }
                    } else {
                        send_combo(keys, PASTE_MODIFIER, 'z')?;
                    }
                    outcome.updated_last_text = Some(String::new());
                    Ok(None)
                }
                Command::SelectLastSentence => {
                    if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                        keys.key(Key::Shift, Direction::Press)?;
                        for _ in 0..t.chars().count() {
                            if let Err(e) = keys.key(Key::LeftArrow, Direction::Click) {
                                let _ = keys.key(Key::Shift, Direction::Release);
                                return Err(e.into());
                            }
                        }
                        keys.key(Key::Shift, Direction::Release)?;
                    }
                    Ok(None)
                }
                Command::CapitalizeThat => {
                    if let Some(t) = last_text.filter(|t| !t.is_empty()) {
                        for _ in 0..t.chars().count() {
                            keys.key(Key::Backspace, Direction::Click)?;
                        }
                        Ok(Some(capitalize_first(t)))
                    } else {
                        Ok(None)
                    }
                }
                Command::StopListening | Command::SwitchLanguage(_) => Ok(None),
            }
        })?;
        // Release the ENIGO RefCell borrow before paste() re-enters with_enigo().
        if let Some(cap) = cap_to_paste {
            if let Some(saved) = paste(&cap)? {
                outcome.clipboard_restore = Some((cap.clone(), saved));
            }
            outcome.updated_last_text = Some(cap);
        }
        Ok(outcome)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub use imp::{execute_command, paste, restore, Saved};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_tool_selection_prefers_wtype_then_ydotool_then_dotool() {
        assert_eq!(
            select_wayland_paste_tool_with(|bin| matches!(bin, "wtype" | "ydotool" | "dotool")),
            Some(WaylandPasteTool::Wtype)
        );
        assert_eq!(
            select_wayland_paste_tool_with(|bin| matches!(bin, "ydotool" | "dotool")),
            Some(WaylandPasteTool::Ydotool)
        );
        assert_eq!(
            select_wayland_paste_tool_with(|bin| bin == "dotool"),
            Some(WaylandPasteTool::Dotool)
        );
        assert_eq!(select_wayland_paste_tool_with(|_| false), None);

        assert_eq!(
            WaylandPasteTool::Wtype.paste_command_spec(),
            ("wtype", &["-M", "ctrl", "v", "-m", "ctrl"][..], None)
        );
        assert_eq!(
            WaylandPasteTool::Ydotool.paste_command_spec(),
            ("ydotool", &["key", "29:1", "47:1", "47:0", "29:0"][..], None)
        );
        assert_eq!(
            WaylandPasteTool::Dotool.paste_command_spec(),
            ("dotool", &[][..], Some(&b"key ctrl+v\n"[..]))
        );
    }

    #[test]
    fn wayland_env_detection_handles_display_and_session_type() {
        assert!(is_wayland_env(Some("wayland-0"), None));
        assert!(!is_wayland_env(Some(""), None));
        assert!(is_wayland_env(None, Some("wayland")));
        assert!(is_wayland_env(None, Some("Wayland")));
        assert!(!is_wayland_env(None, Some("x11")));
        assert!(!is_wayland_env(None, None));
    }
}
