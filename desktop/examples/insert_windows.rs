//! Types into real Edge and WinForms fields through the code the app uses, and checks the fields it must leave alone.
//! Each test window shows its fields' contents in its title. Keep hands off the keyboard while it runs.
//! set CADENCE_EXPERIMENTAL_INSERT=1 && cargo run -p cadence-desktop --example insert_windows
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
}

#[cfg(windows)]
fn main() {
    use std::process::{Child, Command};
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use cadence_desktop_lib::insert::{capture_target, paste_to_target};
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetForegroundWindow, GetWindowTextW, SendMessageW, WM_GETTEXT};

    const MARK: &str = "cadence-test:";
    const TEXT: &str = "Grüße, naïve café. 你好 😀";

    fn contents() -> Option<String> {
        let mut title = [0u16; 512];
        let front = unsafe { GetForegroundWindow() };
        let class: Vec<u16> = "Edit\0".encode_utf16().collect();
        let notepad = unsafe { FindWindowExW(front, std::ptr::null_mut(), class.as_ptr(), std::ptr::null()) };
        if !notepad.is_null() {
            let n = unsafe { SendMessageW(notepad, WM_GETTEXT, 512, title.as_mut_ptr() as isize) };
            return Some(String::from_utf16_lossy(&title[..n as usize]));
        }
        let n = unsafe { GetWindowTextW(front, title.as_mut_ptr(), 512) };
        String::from_utf16_lossy(&title[..n as usize]).strip_prefix(MARK)?.strip_suffix(']').map(str::to_string)
    }
    fn wait_for(limit: u64, done: impl Fn(Option<String>) -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(limit) {
            if done(contents()) { return true; }
            sleep(Duration::from_millis(50));
        }
        false
    }
    fn edge(name: &str, body: &str, script: &str) -> Child {
        let dir = std::env::temp_dir().join(format!("cadence-insert-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("page.html");
        std::fs::write(&page, format!(
            "<!doctype html><meta charset=utf-8><body>{body}<script>
            const all = [...document.querySelectorAll('.f')], get = (f) => f.value ?? f.textContent
            all[0].focus(); if (all[0].setSelectionRange) all[0].setSelectionRange(99, 99)
            setInterval(() => document.title = '{MARK}' + all.map(get).join('|') + ']', 50)
            {script}</script>"
        )).unwrap();
        let exe = std::env::var("ProgramFiles(x86)").unwrap() + r"\Microsoft\Edge\Application\msedge.exe";
        Command::new(exe)
            .arg(format!("--app=file:///{}", page.display().to_string().replace('\\', "/")))
            .arg(format!("--user-data-dir={}", dir.join("profile").display()))
            .args(["--no-first-run", "--no-default-browser-check"])
            .spawn().unwrap()
    }
    fn forms(setup: &str) -> Child {
        Command::new("powershell").args(["-NoProfile", "-STA", "-Command", &format!(
            "Add-Type -AssemblyName System.Windows.Forms
            $f = New-Object Windows.Forms.Form; $t = New-Object Windows.Forms.TextBox; $t.Text = 'Hi '; {setup}
            $f.Controls.Add($t); $k = New-Object Windows.Forms.Timer; $k.Interval = 50
            $k.add_Tick({{ $f.Text = '{MARK}' + $t.Text + ']' }}); $k.Start()
            $f.add_Shown({{ $f.Activate(); $t.Focus(); $t.SelectionStart = 99 }}); [void]$f.ShowDialog()"
        )]).spawn().unwrap()
    }

    fn notepad() -> Child {
        let file = std::env::temp_dir().join("cadence-insert.txt");
        std::fs::write(&file, "Hi").unwrap();
        Command::new("notepad").arg(file).spawn().unwrap()
    }

    // name, window, what the fields start with, what they should end with, seconds between capture and delivery
    let area = "<textarea class=f>Hi </textarea>";
    let hi = format!("Hi {TEXT}");
    let cases: Vec<(&str, Box<dyn Fn() -> Child>, &str, &str, u64)> = vec![
        ("browser text box", Box::new(move || edge("area", area, "")), "Hi ", &hi, 0),
        ("browser rich text", Box::new(|| edge("rich", "<div class=f contenteditable></div>", "")), "", TEXT, 0),
        ("browser rich text, not empty", Box::new(|| edge("rich2", "<div class=f contenteditable>Hi</div>", "getSelection().selectAllChildren(all[0]); getSelection().collapseToEnd()")), "Hi", "HiGrüße, naïve café. 你好 😀", 0),
        ("browser, same words again", Box::new(|| edge("again", &format!("<textarea class=f>{TEXT}</textarea>"), "")), TEXT, concat!("Grüße, naïve café. 你好 😀", "Grüße, naïve café. 你好 😀"), 0),
        ("browser password", Box::new(|| edge("password", "<input class=f type=password value=Hi>", "")), "Hi", "Hi", 0),
        ("browser read-only", Box::new(|| edge("readonly", "<textarea class=f readonly>Hi</textarea>", "")), "Hi", "Hi", 0),
        ("browser, other field focused", Box::new(|| edge("moved", "<textarea class=f>a</textarea><textarea class=f>b</textarea>",
            "setInterval(() => { if (document.hasFocus()) setTimeout(() => all[1].focus(), 3000) }, 200)")), "a|b", "a|b", 5),
        ("browser, cursor moved", Box::new(move || edge("caret", area,
            "setInterval(() => { if (document.hasFocus()) setTimeout(() => all[0].setSelectionRange(0, 0), 3000) }, 200)")), "Hi ", "Hi ", 5),
        ("Notepad", Box::new(notepad), "Hi", "Grüße, naïve café. 你好 😀Hi", 0),
        // WinForms boxes do not expose their text, so an insertion could not be confirmed.
        ("WinForms text box", Box::new(|| forms("")), "Hi ", "Hi ", 0),
        ("WinForms password", Box::new(|| forms("$t.UseSystemPasswordChar = $true")), "Hi ", "Hi ", 0),
        ("WinForms read-only", Box::new(|| forms("$t.ReadOnly = $true")), "Hi ", "Hi ", 0),
    ];
    let mut failed = 0;
    for (name, open, before, after, pause) in &cases {
        let mut window = open();
        let ready = wait_for(60, |now| now.as_deref() == Some(before));
        let target = capture_target();
        sleep(Duration::from_secs(*pause));
        let start = Instant::now();
        let result = match &target {
            Some(target) => paste_to_target(target, TEXT).map_err(|e| e.to_string()),
            None => Err("no window".into()),
        };
        let took = start.elapsed().as_millis();
        // An unwanted insertion needs time to show up as well.
        if before == after { sleep(Duration::from_millis(700)); }
        let right = wait_for(3, |now| now.as_deref() == Some(after));
        let ok = ready && right && result.is_ok() == (before != after);
        failed += usize::from(!ok);
        println!("{} {name}: {result:?} in {took} ms, window {:?}{}", if ok { "ok  " } else { "FAIL" }, contents(), if ready { "" } else { " (never ready)" });
        let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &window.id().to_string()]).output();
        let _ = window.wait();
        sleep(Duration::from_millis(500));
    }
    println!("{} of {} passed", cases.len() - failed, cases.len());
    std::process::exit(i32::from(failed > 0));
}
