//! Keeps the user's data out of a headless run (AGENTS.md, "Keep the user's data out of it"): a private Git
//! configuration, temporary settings and no prompts for the whole process and every Git process it starts.
//!
//! The Git side is `views::test_support::common`'s environment (the view tests' own: the same configuration file, the
//! test root folder, `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_NOSYSTEM`). This adds the settings file the app would otherwise
//! read from the user's profile (`SIMPLE_GIT_DESKTOP_SETTINGS_PATH`, which also moves the Git-locations cache).

use std::path::PathBuf;

use crate::views::test_support::common;

/// The private environment of this process; deletes its temporary folder when dropped.
pub struct Isolation {
    root: PathBuf,
}

impl Isolation {
    /// Sets the process-wide variables. Call it first, before this process starts a thread or a Git process (the
    /// variables are process-wide and changing them later races with whatever reads them).
    pub fn enter() -> Result<Isolation, String> {
        // `SIMPLE_GIT_DESKTOP_TEST_GIT` names the fixtures' Git by its full path (the CI lane that puts a failing `git`
        // first on PATH sets it); the search of the PATH is for the other runs.
        let named = std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT").is_some_and(|value| !value.is_empty());
        if !named && sgd_core::Git::find().is_err() {
            return Err(
                "Git was not found: the checks drive real Git (2.36 or later) on disposable repositories.".into()
            );
        }
        // Creates the root, writes the private configuration and sets the Git variables, once.
        let git = common::git_executable();
        let config = std::env::var_os("GIT_CONFIG_GLOBAL")
            .map(PathBuf::from)
            .ok_or("the private Git configuration is missing")?;
        let root = config.parent().ok_or("the private Git configuration has no folder")?.to_path_buf();
        let settings = root.join("settings.json");
        std::fs::write(&settings, r#"{"CheckForUpdates":false}"#).map_err(|error| format!("settings: {error}"))?;
        // SAFETY: still single-threaded (see above); nothing reads these variables concurrently.
        unsafe {
            std::env::set_var("SIMPLE_GIT_DESKTOP_SETTINGS_PATH", &settings);
        }
        println!("Git: {}", git.display());
        Ok(Isolation { root })
    }
}

impl Drop for Isolation {
    fn drop(&mut self) {
        // Only the folder `common` made for this process (`simplegit-workspace-tests-<process id>`).
        let ours =
            self.root.file_name().is_some_and(|name| name.to_string_lossy().starts_with("simplegit-workspace-tests-"));
        if ours {
            common::try_delete(&self.root);
        }
    }
}
