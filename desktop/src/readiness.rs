//! Capabilities belong to the live host, not to the model picker.
use super::*;

#[derive(Default)]
pub(super) struct Speech {
    pub languages: Vec<String>,
    pub system: Option<String>,
    installed: Option<Vec<String>>,
}

impl Speech {
    pub fn from_info(info: &serde_json::Value) -> Self {
        let c = &info["capabilities"];
        let list = |field: &str| {
            c[field]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        };
        let apple = info["id"] == "apple-speech";
        Self {
            languages: list("languages"),
            system: apple.then(|| c["system_locale"].as_str().unwrap_or("").to_string()),
            installed: apple.then(|| list("installed")),
        }
    }

    pub fn check(&self, language: Option<&str>) -> Result<(), String> {
        if let Some(code) = language {
            if !self.languages.iter().any(|l| l == code) {
                return Err("Choose a language supported by the selected engine.".into());
            }
        } else if self.system.as_deref() == Some("") {
            return Err("System language unavailable. Choose an installed language.".into());
        }
        if let Some(installed) = &self.installed {
            if !installed.iter().any(|l| l == language.unwrap_or("system")) {
                return Err("Install this Apple speech language or choose another.".into());
            }
        }
        Ok(())
    }

    pub fn options(&self) -> Vec<(Option<String>, String)> {
        let first = match self.system.as_deref() {
            Some("") => "system language unavailable".to_string(),
            Some(locale) => format!("system language · {locale}"),
            None => "detect automatically".to_string(),
        };
        std::iter::once((None, first))
            .chain(self.languages.iter().map(|l| {
                let suffix = if self.check(Some(l)).is_ok() {
                    ""
                } else {
                    " · install"
                };
                (
                    Some(l.clone()),
                    format!("{}{suffix}", commands::language_name(l)),
                )
            }))
            .collect()
    }

    pub fn install_locale(&self, language: Option<&str>) -> Option<String> {
        let locale = language.unwrap_or(self.system.as_deref()?);
        if self.check(language).is_ok() || locale.is_empty() {
            return None;
        }
        if language.is_some() && !self.languages.iter().any(|s| s == locale) {
            return None;
        }
        Some(locale.to_string())
    }
}

impl Cadence {
    pub(super) fn install_language(&mut self) {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        if self.switching || self.session.is_some() || self.settings.engine != "apple-speech" {
            return;
        }
        let Some(locale) = self
            .speech
            .install_locale(self.settings.language.as_deref())
        else {
            return;
        };
        self.switching = true;
        self.note = Some("Installing Apple speech language…".into());
        let gen = self.starts.load(Ordering::SeqCst);
        let send = self.send();
        std::thread::spawn(move || {
            let install = || -> anyhow::Result<()> {
                let mut child = Command::new(paths().hosts.join("cadence-apple-host"))
                    .args(["--install", &locale])
                    .stdout(Stdio::piped())
                    .spawn()?;
                let out = child.stdout.take().unwrap();
                let progress = send.clone();
                let reader = std::thread::spawn(move || {
                    for line in BufReader::new(out).lines().map_while(Result::ok) {
                        if let Some(n) = line
                            .strip_prefix("progress ")
                            .and_then(|p| p.parse::<f32>().ok())
                        {
                            progress(Msg::Download {
                                id: "apple-speech".into(),
                                progress: Some(n),
                                text: format!("Installing speech language · {:.0}%", 100.0 * n),
                            });
                        }
                    }
                });
                let started = Instant::now();
                loop {
                    if let Some(status) = child.try_wait()? {
                        let _ = reader.join();
                        anyhow::ensure!(
                            status.success(),
                            "Installation failed. Check storage and connection, then retry."
                        );
                        break;
                    }
                    if started.elapsed() > Duration::from_secs(600) {
                        let _ = child.kill();
                        let _ = child.wait();
                        anyhow::bail!("Installation timed out. Check your connection and retry.");
                    }
                    std::thread::sleep(Duration::from_millis(150));
                }
                Ok(())
            };
            send(Msg::AssetsInstalled(
                gen,
                install().map_err(|e| e.to_string()),
            ));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_locale_is_distinct_from_detection_and_must_be_installed() {
        let mut speech = Speech::from_info(&json!({"id":"apple-speech","capabilities":{
            "languages":["en","fr"], "system_locale":"en-GB","installed":["en"]}}));
        assert!(speech.check(None).is_err());
        assert_eq!(speech.install_locale(None).as_deref(), Some("en-GB"));
        assert!(speech.check(Some("en")).is_ok());
        assert_eq!(speech.install_locale(Some("fr")).as_deref(), Some("fr"));
        assert!(speech.install_locale(Some("xx")).is_none());
        assert!(speech.check(Some("xx")).is_err());
        speech.installed.as_mut().unwrap().push("system".into());
        assert!(speech.check(None).is_ok());
        assert!(speech.options()[0].1.contains("en-GB"));
        let nano =
            Speech::from_info(&json!({"id":"nano-q3","capabilities":{"languages":["ar","en"]}}));
        assert!(nano.check(Some("ar")).is_ok());
        assert_eq!(nano.options()[0].1, "detect automatically");
    }
}
