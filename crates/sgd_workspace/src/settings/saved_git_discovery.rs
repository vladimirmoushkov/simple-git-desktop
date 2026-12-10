//! Port of `Settings/SavedGitDiscovery.cs`.
//!
//! The Git the app uses: the executable saved in Settings when it still exists, else the platform's discovery
//! (R32: the saved `GitPath`, or `FindGit()` when none is saved). `find_git` runs on a worker and waits for the
//! settings read that started with the process.
//!
//! Deviation: the settings are not handed over as a `SettingsStore` (a UI-thread value) but as a function that reads
//! the saved `git_path` (`saved_git_path`), and the `Task settingsLoaded` is a `Signal`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::platform::GitDiscovery;
use crate::threading::Signal;

/// C#: `SavedGitDiscovery`.
pub struct SavedGitDiscovery {
    platform: Arc<dyn GitDiscovery>,
    saved_git_path: Box<dyn Fn() -> Option<String> + Send + Sync>,
    settings_loaded: Arc<Signal>,
    current: Mutex<Option<String>>,
}

impl SavedGitDiscovery {
    pub fn new(
        platform: Arc<dyn GitDiscovery>,
        saved_git_path: impl Fn() -> Option<String> + Send + Sync + 'static,
        settings_loaded: Arc<Signal>,
    ) -> Self {
        Self { platform, saved_git_path: Box::new(saved_git_path), settings_loaded, current: Mutex::new(None) }
    }

    /// The path the last `find_git` returned (or `use_git` set).
    pub fn current(&self) -> Option<String> {
        self.current.lock().unwrap().clone()
    }

    /// Records the Git chosen in Settings (the workspace then reopens with it).
    pub fn use_git(&self, path: Option<String>) {
        *self.current.lock().unwrap() = path;
    }
}

impl GitDiscovery for SavedGitDiscovery {
    fn find_git(&self) -> Option<String> {
        self.settings_loaded.wait_timeout(Duration::from_secs(10));
        let saved = (self.saved_git_path)();
        let path = match saved {
            Some(saved)
                if !saved.trim().is_empty() && Path::new(&saved).is_absolute() && Path::new(&saved).is_file() =>
            {
                Some(saved)
            }
            _ => self.platform.find_git(),
        };
        *self.current.lock().unwrap() = path.clone();
        path
    }

    fn candidates(&self) -> Vec<String> {
        self.platform.candidates()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct Platform(AtomicUsize);

    impl GitDiscovery for Platform {
        fn find_git(&self) -> Option<String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Some("platform-git".into())
        }

        fn candidates(&self) -> Vec<String> {
            vec!["a".into(), "b".into()]
        }
    }

    #[test]
    fn a_saved_git_that_exists_wins_and_anything_else_falls_back_to_the_platform() {
        let folder = tempfile::tempdir().unwrap();
        let existing = folder.path().join("git-for-test");
        std::fs::write(&existing, "").unwrap();
        let existing = existing.to_string_lossy().into_owned();

        let platform = Arc::new(Platform(AtomicUsize::new(0)));
        let saved = Arc::new(Mutex::new(Some(existing.clone())));
        let reader = saved.clone();
        let discovery = SavedGitDiscovery::new(
            platform.clone(),
            move || reader.lock().unwrap().clone(),
            Arc::new(Signal::completed()),
        );

        assert_eq!(discovery.find_git(), Some(existing.clone()));
        assert_eq!(discovery.current(), Some(existing));
        assert_eq!(platform.0.load(Ordering::SeqCst), 0);

        for fallback in [
            None,
            Some("   ".to_string()),
            Some("relative/git".to_string()),
            Some(folder.path().join("missing").to_string_lossy().into_owned()),
        ] {
            *saved.lock().unwrap() = fallback;
            assert_eq!(discovery.find_git().as_deref(), Some("platform-git"));
        }
        assert_eq!(platform.0.load(Ordering::SeqCst), 4);
        assert_eq!(discovery.candidates(), vec!["a", "b"]);
        discovery.use_git(Some("chosen".into()));
        assert_eq!(discovery.current().as_deref(), Some("chosen"));
    }

    #[test]
    fn find_git_waits_for_the_settings_read() {
        let signal = Arc::new(Signal::new());
        let platform = Arc::new(Platform(AtomicUsize::new(0)));
        let discovery = Arc::new(SavedGitDiscovery::new(platform, || None, signal.clone()));
        let worker = {
            let discovery = discovery.clone();
            std::thread::spawn(move || discovery.find_git())
        };
        std::thread::sleep(Duration::from_millis(100));
        assert!(!worker.is_finished());
        signal.set();
        assert_eq!(worker.join().unwrap().as_deref(), Some("platform-git"));
    }
}
