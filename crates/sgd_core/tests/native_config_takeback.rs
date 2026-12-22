//! A call that set a new branch's upstream and then fails puts the configuration back byte for byte, also when the
//! file is not UTF-8 (Git reads such a file) and held settings of a branch of that name before.

mod common;

use common::{Sandbox, run};
use sgd_core::native_write::{create_branch, set_failpoint, switch_branch};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

/// A name in Latin-1, and what a branch `side` that is gone left behind.
const LEFT: &[u8] = b"[user]\n\tcity = K\xf6ln\n[branch \"side\"]\n\tremote = old\n\tdescription = J\xf6rg's\n";

fn native() -> Git {
    common::native(Vec::new())
}

/// A clone whose branch `side` is on the remote only, with [`LEFT`] in its configuration; and that file's bytes.
fn clone(sandbox: &Sandbox) -> (PathBuf, Vec<u8>) {
    let origin = sandbox.init("origin");
    sandbox.write(&origin, "a.txt", "a\n");
    sandbox.commit(&origin, "one");
    run(&origin, &["checkout", "--quiet", "-b", "side"]);
    sandbox.write(&origin, "b.txt", "b\n");
    sandbox.commit(&origin, "two");
    run(&origin, &["checkout", "--quiet", "main"]);
    let copy = sandbox.path(&["copy"]);
    run(&origin, &["clone", "--quiet", origin.to_str().unwrap(), copy.to_str().unwrap()]);
    let file = copy.join(".git").join("config");
    let bytes = [std::fs::read(&file).unwrap().as_slice(), LEFT].concat();
    std::fs::write(&file, &bytes).unwrap();
    (copy, bytes)
}

/// Fails the step `name` of `call`; then the configuration is `before`.
fn taken_back(copy: &Path, before: &[u8], name: &'static str, call: impl FnOnce() -> anyhow::Result<()>) {
    set_failpoint(Some(Box::new(move |step| (step == name).then_some(false))));
    let result = call();
    set_failpoint(None);
    let error = format!("{:#}", result.expect_err("the step fails"));
    assert!(error.contains(name), "{error}");
    let after = std::fs::read(copy.join(".git").join("config")).unwrap();
    assert_eq!(after.escape_ascii().to_string(), before.escape_ascii().to_string(), "{error}");
}

#[test]
fn a_failed_branch_creation_puts_a_configuration_that_is_not_utf_8_back() {
    let sandbox = Sandbox::new("takeback_create");
    let (copy, _) = clone(&sandbox);
    run(&copy, &["config", "branch.autosetupmerge", "always"]);
    let before = std::fs::read(copy.join(".git").join("config")).unwrap();
    let git = native();
    let location = git.open(&copy).unwrap();
    taken_back(&copy, &before, "create:head", || create_branch(&git, &location, "side", &Cancel::new()));
}

#[test]
fn a_failed_switch_to_a_remote_branch_puts_a_configuration_that_is_not_utf_8_back() {
    let sandbox = Sandbox::new("takeback_switch");
    let (copy, before) = clone(&sandbox);
    let git = native();
    let location = git.open(&copy).unwrap();
    taken_back(&copy, &before, "worktree:index", || switch_branch(&git, &location, "side", &Cancel::new()));
}

#[test]
fn a_failed_worktree_add_puts_a_configuration_that_is_not_utf_8_back() {
    let sandbox = Sandbox::new("takeback_worktree");
    let (copy, before) = clone(&sandbox);
    let git = native();
    let location = git.open(&copy).unwrap();
    let folder = sandbox.path(&["side-folder"]);
    taken_back(&copy, &before, "add:checkout", || {
        git.add_worktree(&location, &folder, "side", Some("origin/side"), None, &Cancel::new())
    });
    assert!(!folder.exists());
}
