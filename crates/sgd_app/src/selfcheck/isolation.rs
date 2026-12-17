//! Keeps the user's data out of a headless run (AGENTS.md, "Keep the user's data out of it"): a private Git
//! configuration, temporary settings and no prompts for the whole process and every Git process it starts.
//!
//! The Git side is `views::minigit`'s environment (the view tests' own: the same configuration file, the
//! test root folder, `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_NOSYSTEM`). This adds the settings file the app would otherwise
//! read from the user's profile (`SIMPLE_GIT_DESKTOP_SETTINGS_PATH`, which also moves the Git-locations cache).

use std::path::PathBuf;

use crate::views::minigit;
use crate::views::test_support::common;

/// The private environment of this process; deletes its temporary folder when dropped.
pub struct Isolation {
    root: PathBuf,
}

impl Isolation {
    /// Sets the process-wide variables. Call it first, before this process starts a thread or a Git process (the
    /// variables are process-wide and changing them later races with whatever reads them). No Git program is needed
    /// or looked for: the fixtures are made by `views::minigit` and the app under test is the built-in engine.
    pub fn enter() -> Result<Isolation, String> {
        // Creates the root, writes the private configuration and sets the Git variables, once.
        let root = minigit::root();
        let config = std::env::var_os("GIT_CONFIG_GLOBAL")
            .map(PathBuf::from)
            .ok_or("the private Git configuration is missing")?;
        if config.parent() != Some(root.as_path()) {
            return Err("the private Git configuration is not in the check folder".into());
        }
        let settings = root.join("settings.json");
        std::fs::write(&settings, r#"{"CheckForUpdates":false}"#).map_err(|error| format!("settings: {error}"))?;
        // SAFETY: still single-threaded (see above); nothing reads these variables concurrently.
        unsafe {
            std::env::set_var("SIMPLE_GIT_DESKTOP_SETTINGS_PATH", &settings);
        }
        println!("Git: none needed (the built-in engine; the checks start no Git program)");
        Ok(Isolation { root })
    }
}

impl Drop for Isolation {
    fn drop(&mut self) {
        // Only the folder `minigit` made for this process (`simplegit-app-checks-<process id>`).
        let ours =
            self.root.file_name().is_some_and(|name| name.to_string_lossy().starts_with("simplegit-app-checks-"));
        if ours && std::env::var_os("SGD_KEEP_FIXTURES").is_none() {
            common::try_delete(&self.root);
        }
    }
}
