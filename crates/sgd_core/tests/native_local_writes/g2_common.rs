//! Fixtures shared by the G2 test files.
#![allow(dead_code)]

use super::support::*;
use sgd_core::native_write::{lock_held, partial_write};
use std::path::Path;

/// `edit`: one commit ahead of `main` that changes `a.txt` and adds `z.txt` (a branch that changes tracked files).
pub fn add_edit_branch(pair: &Pair) {
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "edit", "main"]);
        write(d, "a.txt", "a2\n");
        write(d, "z.txt", "z2\n");
        git_ok(d, &["add", "a.txt", "z.txt"]);
        git_dated_ok(d, T0 + 200, &["commit", "-q", "-m", "edit"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
}

/// A repository `src` with one commit, to be added as a submodule.
pub fn submodule_source(sb: &Sandbox) -> std::path::PathBuf {
    let src = sb.path("subsrc");
    std::fs::create_dir_all(&src).unwrap();
    git_ok(&src, &["init", "-q", "--initial-branch=main"]);
    git_ok(&src, &["config", "user.name", COMMITTER.0]);
    git_ok(&src, &["config", "user.email", COMMITTER.1]);
    write(&src, "s.txt", "s\n");
    git_ok(&src, &["add", "s.txt"]);
    git_dated_ok(&src, T0, &["commit", "-q", "-m", "sub"]);
    src
}

/// `main` gets the submodule `sub`; `nosub` is `main` before it.
pub fn add_submodule(pair: &Pair, src: &Path) {
    pair.both(|d| {
        git_ok(d, &["branch", "nosub", "main"]);
        git_ok(d, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", src.to_str().unwrap(), "sub"]);
        git_dated_ok(d, T0 + 300, &["commit", "-q", "-m", "add sub"]);
    });
}

pub fn is_unsupported(error: &anyhow::Error) -> bool {
    sgd_core::unsupported(error).is_some()
}

pub fn is_lock(error: &anyhow::Error) -> bool {
    lock_held(error).is_some()
}

pub fn is_partial(error: &anyhow::Error) -> bool {
    partial_write(error).is_some()
}

/// Whether this machine's Git treats the working folder's names without regard to case.
pub fn ignorecase(dir: &Path) -> bool {
    // (not set at all on a disk that tells capitals apart)
    git_try(dir, &["config", "--bool", "core.ignorecase"]).stdout.trim() == "true"
}

pub fn install_hook(dir: &Path, name: &str, body: &str) {
    let folder = git_dir(dir).join("hooks");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}
