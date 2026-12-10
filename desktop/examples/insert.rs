//! Checks pasting into a real app without anyone at the keyboard: opens a TextEdit document, pastes into it
//! through the same code the app uses, reads the document back, and checks the clipboard was restored.
//! cargo run -p cadence-desktop --example insert
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

fn osa(script: &str) -> String {
    let out = Command::new("osascript").arg("-e").arg(script).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn main() -> anyhow::Result<()> {
    let text = "Pasted by Cadence: héllo, wörld 123.";
    arboard::Clipboard::new()?.set_text("user clipboard")?;
    osa(r#"tell application "TextEdit" to activate
tell application "TextEdit" to make new document"#);
    sleep(Duration::from_millis(800));
    cadence_desktop_lib::insert::insert(text)?;
    sleep(Duration::from_millis(300));
    let got = osa(r#"tell application "TextEdit" to get text of front document"#);
    let clip = arboard::Clipboard::new()?.get_text()?;
    osa(r#"tell application "TextEdit" to close front document saving no"#);
    println!("document:  {got:?}\nclipboard: {clip:?}");
    assert_eq!(got, text);
    assert_eq!(clip, "user clipboard");
    println!("ok");
    Ok(())
}
