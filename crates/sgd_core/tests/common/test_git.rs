//! Which Git the tests compare with. (The app looks for none: `tests/no_git_lookup.rs`.)

use std::path::PathBuf;

/// Why a test that needs Git ends without one.
pub const MISSING: &str = "Git is required for these tests: put it in PATH or name it with SIMPLE_GIT_DESKTOP_TEST_GIT";

/// The one that `SIMPLE_GIT_DESKTOP_TEST_GIT` names, else the first in `PATH`, by its full path: a hook that a test writes
/// names it, and in CI's tripwire job the first `git` in `PATH` is a stand-in that fails.
pub fn test_git() -> Option<PathBuf> {
    if let Some(chosen) = std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT").filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(chosen));
    }
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    let folders = std::env::var_os("PATH")?;
    let mut programs =
        std::env::split_paths(&folders).filter(|folder| folder.is_absolute()).map(|folder| folder.join(name));
    programs.find(|program| program.is_file())
}
