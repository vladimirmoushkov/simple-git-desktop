//! Submodules in a repository with names and settings that are not UTF-8: nothing is made or written from text that has
//! lost them, and the other submodules of the same repository work as with Git.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use std::path::{Path, PathBuf};
use support::*;

/// A sandbox and a library with two commits (their ids).
fn library(name: &str) -> (Sandbox, PathBuf, [String; 2]) {
    std::fs::write(&environment().global, "[protocol \"file\"]\n\tallow = always\n").unwrap();
    let sb = Sandbox::new(name);
    let far = sb.path("far");
    std::fs::create_dir_all(&far).unwrap();
    git_ok(&far, &["init", "-q", "--initial-branch=main"]);
    let ids = [1, 2].map(|number| {
        write(&far, "l.txt", &format!("{number}\n"));
        git_ok(&far, &["add", "."]);
        git_dated_ok(&far, T0 + number, &["commit", "-q", "-m", "l"]);
        head_id(&far)
    });
    (sb, far, ids)
}

fn address(of: &Path) -> String {
    of.to_str().unwrap().replace('\\', "/")
}

fn config(dir: &Path) -> String {
    std::fs::read(dir.join(".git/config")).unwrap().escape_ascii().to_string()
}

/// An added submodule that fails is taken back, and `.git/config` is then the file it was, byte for byte.
#[test]
fn a_failed_add_leaves_a_configuration_that_is_not_utf8_as_it_was() {
    let (sb, far, _) = library("sub_bytes_config");
    let pair = Pair::empty(&sb);
    let dir = &pair.native;
    write(dir, "a.txt", "1\n");
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "one"]);
    let mut bytes = std::fs::read(dir.join(".git/config")).unwrap();
    bytes.extend_from_slice(b"[user]\n\tname = J\xf6rg\n");
    std::fs::write(dir.join(".git/config"), &bytes).unwrap();
    std::fs::write(dir.join(".git/index.lock"), "").unwrap();
    let engine = native();
    let error = engine.add_submodule(&location(dir), &address(&far), "libs", None, None, &Cancel::new()).unwrap_err();
    assert_eq!(config(dir), bytes.escape_ascii().to_string(), "{error:#}");
    assert!(!dir.join(".gitmodules").exists() && !dir.join("libs").exists(), "{error:#}");
    std::fs::remove_file(dir.join(".git/index.lock")).unwrap();
}
