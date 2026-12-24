//! No test starts the machine's own `ssh` by accident. ssh finds the person's `~/.ssh` through the password database, not
//! through `HOME`, so a private home does not keep it away from their keys, configuration and known_hosts.
//!
//! Every harness calls [`guard`] where it makes its private environment: an `ssh` that records the call and fails is then
//! the first one in `PATH`, and [`check`], which every sandbox calls when it ends, fails the test. A test that needs a real
//! client takes [`real_ssh`] and gives it `-F` and every path (keys, known_hosts) itself.
//!
//! On Windows the stand-in is this test program under the name `ssh.exe`: it connects to nothing and speaks no Git
//! protocol, so the operation fails, but the call is not recorded.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// The name of the stand-in's folder: a search for a real client passes over it.
pub const FOLDER: &str = "no-ssh-in-tests";
/// Names the record of the calls. (Two harnesses in one program share one stand-in through it.)
const RECORD: &str = "SGD_TEST_NO_SSH";
/// Set for a test program that is started with ssh variables on purpose: they stay.
pub const KEEP_VARIABLES: &str = "SGD_TEST_KEEP_SSH_VARIABLES";

/// Puts the stand-in first in `PATH` and drops the runner's own ssh variables.
///
/// # Safety
/// It changes the process's environment: call it once, where the harness sets its other variables, before any thread reads
/// them.
pub unsafe fn guard(root: &Path) {
    // SAFETY: the caller's promise.
    unsafe {
        if std::env::var_os(KEEP_VARIABLES).is_none() {
            for name in ["GIT_SSH", "GIT_SSH_COMMAND", "GIT_SSH_VARIANT", "SSH_ASKPASS", "SSH_ASKPASS_REQUIRE"] {
                std::env::remove_var(name);
            }
        }
        if std::env::var_os(RECORD).is_some() {
            return;
        }
        let folder = root.join(FOLDER);
        std::fs::create_dir_all(&folder).expect("create the folder of the ssh stand-in");
        write_stand_in(&folder);
        let path = std::env::var_os("PATH").unwrap_or_default();
        let folders = std::iter::once(folder.clone()).chain(std::env::split_paths(&path));
        std::env::set_var("PATH", std::env::join_paths(folders).expect("a PATH with the ssh stand-in"));
        std::env::set_var(RECORD, folder.join("calls"));
    }
}

#[cfg(unix)]
fn write_stand_in(folder: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let script = "#!/bin/sh\nprintf 'ssh %s\\n' \"$*\" >> \"${0%/*}/calls\"\n\
                  echo 'a test reached for the machine'\"'\"'s own ssh' >&2\nexit 97\n";
    let file = folder.join("ssh");
    std::fs::write(&file, script).expect("write the ssh stand-in");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("make the ssh stand-in executable");
}

#[cfg(windows)]
fn write_stand_in(folder: &Path) {
    let program = std::env::current_exe().expect("this program");
    let file = folder.join("ssh.exe");
    if std::fs::hard_link(&program, &file).is_err() {
        std::fs::copy(&program, &file).expect("make the ssh stand-in");
    }
}

/// Fails the test when the stand-in was started, by this test or by one that ran beside it.
pub fn check() {
    if std::thread::panicking() {
        return;
    }
    let Some(record) = std::env::var_os(RECORD) else { return };
    if let Ok(calls) = std::fs::read_to_string(record) {
        panic!("a test reached for the machine's own ssh (see tests/common/no_ssh.rs):\n{calls}");
    }
}

/// The machine's OpenSSH client. Whoever starts it passes `-F` and the path of every key and known_hosts file.
pub fn real_ssh() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|folder| !folder.ends_with(FOLDER))
        .map(|folder| folder.join(if cfg!(windows) { "ssh.exe" } else { "ssh" }))
        .find(|program| program.is_file())
}
