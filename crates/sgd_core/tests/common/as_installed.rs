//! The setting that makes a person's Git for Windows faster, for the Git that is timed.
//!
//! The installer of Git for Windows writes `core.fscache=true` into the system file, unless the person unticks it. The Git of
//! the tests reads no system file, so a cell would measure the engine against a slower Git than the one a person has. Nothing
//! else that the installer writes unasked concerns the speed alone: `core.autocrlf=true` changes what is written, so it
//! would have to be set for both sides.
//!
//! It comes as a system file, as the installer's does. `git -c` would not do: Git gives that to the programs it starts, but
//! not to the other side of a remote that is a folder (`git-upload-pack`, `git-receive-pack` and what they start).
//!
//! Only for the Git that is timed: not for the engine, and not for the tests that compare what the two do.
#![allow(dead_code)]

use std::path::Path;
use std::sync::OnceLock;

/// The variables of a timed Git, to be set after all others. On Linux and macOS there are none.
pub fn variables() -> &'static [(String, String)] {
    if cfg!(windows) { of_the_installer() } else { &[] }
}

/// The variables that let a Git read the installer's setting, on every system.
pub fn of_the_installer() -> &'static [(String, String)] {
    static VARIABLES: OnceLock<[(String, String); 2]> = OnceLock::new();
    VARIABLES.get_or_init(|| {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/common/as_installed.gitconfig");
        // (Git says nothing about a system file that is not there)
        assert!(file.is_file(), "no file {}", file.display());
        [
            ("GIT_CONFIG_NOSYSTEM".to_string(), "0".to_string()),
            ("GIT_CONFIG_SYSTEM".to_string(), file.to_str().expect("a folder of the tests").to_string()),
        ]
    })
}
