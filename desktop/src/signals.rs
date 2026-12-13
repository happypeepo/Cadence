//! Unix PID file RAII guard and SIGUSR1/SIGUSR2 signal watcher.

use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

use anyhow::{Context, Result};
use signal_hook::consts::signal::{SIGUSR1, SIGUSR2};
use signal_hook::iterator::{Handle, Signals};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalAction {
    Toggle,
    Cancel,
}

/// RAII guard for `<config_dir>/cadence.pid`.
pub struct PidFile {
    path: PathBuf,
    pid: u32,
}

impl PidFile {
    pub fn path_in(config_dir: &Path) -> PathBuf {
        config_dir.join("cadence.pid")
    }

    pub fn create(config_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(config_dir)
            .with_context(|| format!("creating PID directory {}", config_dir.display()))?;
        let path = Self::path_in(config_dir);
        let pid = std::process::id();
        let tmp = config_dir.join(format!("cadence.pid.{pid}.tmp"));
        std::fs::write(&tmp, format!("{pid}\n"))
            .with_context(|| format!("writing temp PID file {}", tmp.display()))?;
        std::fs::rename(&tmp, &path)
            .with_context(|| format!("installing PID file {}", path.display()))?;
        Ok(Self { path, pid })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn read(config_dir: &Path) -> Option<u32> {
        let raw = std::fs::read_to_string(Self::path_in(config_dir)).ok()?;
        raw.trim().parse().ok()
    }
}

impl Drop for PidFile {
    fn drop(&mut self) {
        let matches_self = std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            == Some(self.pid);
        if matches_self {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Watches `SIGUSR1` (Toggle) and `SIGUSR2` (Cancel) on a dedicated background thread.
pub struct SignalWatcher {
    handle: Handle,
    thread: Option<JoinHandle<()>>,
}

impl SignalWatcher {
    pub fn start<F>(mut on_signal: F) -> Result<Self>
    where
        F: FnMut(SignalAction) + Send + 'static,
    {
        let mut signals = Signals::new([SIGUSR1, SIGUSR2])
            .context("registering SIGUSR1/SIGUSR2 signal handlers")?;
        let handle = signals.handle();
        let thread = std::thread::Builder::new()
            .name("cadence-signals".into())
            .spawn(move || {
                for sig in signals.forever() {
                    match sig {
                        SIGUSR1 => on_signal(SignalAction::Toggle),
                        SIGUSR2 => on_signal(SignalAction::Cancel),
                        _ => {}
                    }
                }
            })
            .context("spawning signal watcher thread")?;
        Ok(Self {
            handle,
            thread: Some(thread),
        })
    }
}

impl Drop for SignalWatcher {
    fn drop(&mut self) {
        self.handle.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn pid_file_creates_and_cleans_up_only_own_pid() {
        let dir = std::env::temp_dir().join(format!("cad-pid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        {
            let guard = PidFile::create(&dir).unwrap();
            assert_eq!(PidFile::read(&dir), Some(std::process::id()));
            assert!(guard.path().exists());
        }
        assert!(!PidFile::path_in(&dir).exists());

        // If overwritten by another PID, Drop must leave the newer PID file intact.
        {
            let guard = PidFile::create(&dir).unwrap();
            std::fs::write(guard.path(), "999999\n").unwrap();
        }
        assert_eq!(PidFile::read(&dir), Some(999999));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signal_watcher_dispatches_usr1_and_usr2() {
        let (tx, rx) = mpsc::channel();
        let watcher = SignalWatcher::start(move |action| {
            let _ = tx.send(action);
        })
        .unwrap();

        signal_hook::low_level::raise(SIGUSR1).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            SignalAction::Toggle
        );

        signal_hook::low_level::raise(SIGUSR2).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            SignalAction::Cancel
        );

        drop(watcher);
    }
}
