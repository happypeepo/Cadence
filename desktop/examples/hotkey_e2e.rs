//! End-to-end check of the running app: focuses a new TextEdit document, holds the dictation hotkey
//! (Alt+Space) while macOS `say` speaks into BlackHole, releases, and reads back what was pasted.
//! The app must be running with its microphone set to "BlackHole 2ch" and hold mode.
//! cargo run -p cadence-desktop --example hotkey_e2e
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

use enigo::{Direction, Enigo, Key, Keyboard, Settings};

fn osa(script: &str) -> String {
    let out = Command::new("osascript").arg("-e").arg(script).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn main() -> anyhow::Result<()> {
    let text = "Cadence end to end test, the quick brown fox.";
    osa(r#"tell application "TextEdit" to activate
tell application "TextEdit" to make new document"#);
    sleep(Duration::from_millis(800));
    let mut keys = Enigo::new(&Settings::default())?;
    keys.key(Key::Alt, Direction::Press)?;
    keys.key(Key::Space, Direction::Press)?;
    sleep(Duration::from_millis(300));
    Command::new("say").args(["-a", "BlackHole 2ch", text]).status()?;
    sleep(Duration::from_millis(200));
    keys.key(Key::Space, Direction::Release)?;
    keys.key(Key::Alt, Direction::Release)?;
    sleep(Duration::from_millis(2500));
    let got = osa(r#"tell application "TextEdit" to get text of front document"#);
    osa(r#"tell application "TextEdit" to close front document saving no"#);
    println!("said:   {text}\npasted: {got:?}");
    Ok(())
}
