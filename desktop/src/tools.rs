//! User-initiated local jobs. Results never enter session commands, delivery or history.
use super::*;
use anyhow::{ensure, Context};
use std::io::Write;

#[derive(Default)]
pub(super) struct Tools {
    #[cfg(target_os = "macos")]
    pub selection: Option<(insert::Target, String)>,
    pub path: String,
    pub source: String,
    pub task: String,
    pub result: String,
    pub status: String,
    pub save_path: String,
    pub active: Option<Arc<AtomicBool>>,
    pub learn: learn::LearnState,
}

impl Tools {
    pub fn cancel(&mut self) {
        if let Some(job) = self.active.take() {
            job.store(true, Ordering::Release);
            self.status = "Cancelled".into();
        }
    }

    pub fn update(&mut self, job: Arc<AtomicBool>, result: Result<String, String>) {
        if !self.active.as_ref().is_some_and(|a| Arc::ptr_eq(a, &job)) {
            return;
        }
        self.active = None;
        match result {
            Ok(text) => {
                self.status = if text.is_empty() {
                    "No speech detected"
                } else {
                    "Review before copying"
                }
                .into();
                self.result = text;
            }
            Err(e) => self.status = e,
        }
    }

    pub fn export(&self) -> anyhow::Result<()> {
        let path = std::path::Path::new(self.save_path.trim());
        ensure!(path.is_absolute(), "Enter an absolute output path");
        let body = match path.extension().and_then(|x| x.to_str()) {
            Some("txt" | "md") => self.result.clone(),
            Some("json") => serde_json::to_string(&json!({"text":self.result}))?,
            _ => anyhow::bail!("Choose .txt, .md or .json"),
        };
        let mut opts = std::fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .create_new(true)
            .write(true)
            .open(path)
            .context("Choose a new file in a writable folder")?;
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }
}

impl Cadence {
    pub(super) fn promote_learned_candidate(&mut self, candidate: &learn::LearnCandidate) -> bool {
        self.save_error = None;
        self.dictionary.reload_if_changed();
        if !self.tools.learn.promote(&mut self.dictionary, candidate) {
            self.save_error = Some("A replacement already uses this phrase. Review Dictionary.".into());
            return false;
        }
        if let Err(e) = self.dictionary.save() {
            self.dictionary.remove_replacement(self.dictionary.replacements().len() - 1);
            self.save_error = Some(format!("couldn't save dictionary: {e}"));
            return false;
        }
        true
    }

    pub(super) fn start_tool(&mut self, rewrite: bool) {
        if self.tools.active.is_some() {
            return;
        }
        let path = self.tools.path.trim().to_owned();
        if !rewrite
            && (!std::path::Path::new(&path).is_absolute()
                || path.starts_with(r"\\")
                || path.starts_with("//"))
        {
            self.tools.status = "Enter an absolute path to a local WAV file".into();
            return;
        }
        #[cfg(target_os = "macos")]
        if !rewrite { self.tools.selection = None; }
        let job = Arc::new(AtomicBool::new(false));
        let send = self.send();
        let engine = self.settings.engine.clone();
        let lang = self.settings.language.clone();
        let (task, source) = if rewrite {
            (self.tools.task.clone(), self.tools.source.clone())
        } else {
            Default::default()
        };
        self.tools.active = Some(job.clone());
        self.tools.result.clear();
        self.tools.status = "Working locally…".into();
        std::thread::spawn(move || {
            let result = if rewrite {
                local_rewrite(&source, &task, &job)
            } else {
                files::run(&path, &engine, lang.as_deref(), |seconds| {
                    ensure!(!job.load(Ordering::Acquire), "Cancelled");
                    send(Msg::FileProgress(job.clone(), seconds));
                    Ok(())
                })
            };
            send(Msg::ToolDone(job, result.map_err(|e| format!("{e:#}"))));
        });
    }
}

fn validate(source: &str, output: String) -> anyhow::Result<String> {
    let text = output.trim();
    ensure!(
        !text.is_empty() && text.len() <= source.len() * 3 + 128,
        "Unexpected response length. Original preserved."
    );
    let protected = |s: &str| {
        s.split_whitespace()
            .filter(|w| {
                w.contains(|c: char| c.is_numeric() || "@/_".contains(c)) || w.contains("://")
            })
            .map(|w| w.trim_matches([',', '.', '!', '?']).to_owned())
            .collect::<Vec<_>>()
    };
    ensure!(
        protected(source) == protected(text),
        "Numbers or identifiers changed. Original preserved."
    );
    Ok(text.to_owned())
}

pub(crate) fn local_rewrite(source: &str, task: &str, cancel: &AtomicBool) -> anyhow::Result<String> {
    use std::process::{Command, Stdio};
    ensure!(
        engine::apple_speech_available(),
        "Requires an Apple Silicon Mac with macOS 26 and an available on-device writing model"
    );
    ensure!(
        !source.trim().is_empty()
            && source.len() <= 6000
            && !task.trim().is_empty()
            && task.len() <= 500,
        "Enter up to 6,000 bytes of text and 500 bytes of instructions"
    );
    let mut child = Command::new(paths().hosts.join("cadence-apple-host"))
        .arg("--rewrite")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Writing helper unavailable")?;
    let start = Instant::now();
    let input = serde_json::to_vec(&json!({"text":source,"task":task}))?;
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut out = String::new();
        stdout.by_ref().take(32768).read_to_string(&mut out)?;
        Ok::<_, std::io::Error>(out)
    });
    while child.try_wait()?.is_none() {
        if cancel.load(Ordering::Acquire) || start.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("Writing cancelled or timed out");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let status = child.wait()?;
    ensure!(
        status.code() != Some(3),
        "Apple Intelligence model unavailable. Original preserved."
    );
    ensure!(
        status.success(),
        "Could not generate a local preview. Original preserved."
    );
    writer
        .join()
        .map_err(|_| anyhow::anyhow!("Writing helper stopped"))??;
    validate(
        source,
        reader.join().map_err(|_| anyhow::anyhow!("No preview"))??,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_preview_is_discarded() {
        let mut t = Tools::default();
        let job = Arc::new(AtomicBool::new(false));
        t.active = Some(job.clone());
        t.cancel();
        t.update(job, Ok("old".into()));
        assert!(t.result.is_empty());
    }
    #[test]
    fn reject_changed_identifiers() {
        for changed in ["", "Pay $10 to foo_bar.", "Pay $12 to foobar."] {
            assert!(validate("Pay $12 to foo_bar.", changed.into()).is_err());
        }
        assert!(validate("Pay $12 to foo_bar.", "Please pay $12 to foo_bar.".into()).is_ok());
    }
    #[test]
    fn exports_never_overwrite() {
        let p =
            std::env::temp_dir().join(format!("cadence-export-test-{}.json", std::process::id()));
        let t = Tools {
            save_path: p.display().to_string(),
            result: "hello".into(),
            ..Default::default()
        };
        t.export().unwrap();
        assert!(t.export().is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), r#"{"text":"hello"}"#);
        std::fs::remove_file(p).unwrap();
    }
}
