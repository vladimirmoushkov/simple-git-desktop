//! G2 finding 5: the pre-push hook runs, as Git runs it, for the built-in engine: from a linked worktree (the hook lives
//! in the common folder), with a relative `core.hooksPath` (resolved from the worktree), with Git's arguments and input,
//! and a failing hook stops the push before anything is sent. The installed Git is the oracle for where hooks are found.
//!
//! Needs `sh`: on Windows that of Git for Windows in `%ProgramFiles%\Git` (the test is skipped where it is not).

mod common;

use common::{Sandbox, run};
use sgd_core::Git;
use std::path::{Path, PathBuf};

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn has_shell() -> bool {
    if cfg!(unix) {
        return true;
    }
    let Some(base) = std::env::var_os("ProgramFiles") else { return false };
    let root = PathBuf::from(base).join("Git");
    root.join("bin").join("sh.exe").is_file() || root.join("usr").join("bin").join("sh.exe").is_file()
}

fn engine() -> Git {
    common::git_executable();
    let empty = std::env::temp_dir().join(format!("simplegit-hooks-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    // %ProgramFiles% stays the machine's (where `sh` is); the per-user place is empty
    common::native(vec![("LOCALAPPDATA".to_string(), empty.display().to_string())])
}

fn setup(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let seed = sandbox.init("seed");
    sandbox.write(&seed, "a.txt", "a\n");
    sandbox.commit(&seed, "one");
    run(&seed, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run(&seed, &["push", "--quiet", "origin", "main"]);
    run(&seed, &["branch", "--set-upstream-to=origin/main"]);
    (remote, seed)
}

fn hook(path: &Path, marker: &Path, exit: i32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let script = format!("#!/bin/sh\necho \"$1 $2\" >> '{0}'\ncat >> '{0}'\nexit {exit}\n", text(marker));
    crate::common::write_hook(path, script).unwrap();
}

#[test]
fn the_pre_push_hook_runs_with_gits_arguments_and_input_and_a_failure_stops_the_push() {
    if !has_shell() {
        println!("SKIPPED: no Git for Windows in %ProgramFiles%");
        return;
    }
    let sandbox = Sandbox::new("pre_push_hook");
    let (remote, seed) = setup(&sandbox);
    let marker = sandbox.path(&["marker.txt"]);
    hook(&seed.join(".git").join("hooks").join("pre-push"), &marker, 0);
    let git = engine();
    let location = git.open(&seed).unwrap();
    sandbox.write(&seed, "b.txt", "b\n");
    let old = run(&seed, &["rev-parse", "origin/main"]).trim().to_string();
    let new = sandbox.commit(&seed, "two");
    git.push(&location, "main", None, None).unwrap();
    let seen = std::fs::read_to_string(&marker).unwrap();
    let first = seen.lines().next().unwrap();
    assert!(first.starts_with("origin ") && first.trim_end().ends_with("remote.git"), "arguments: {seen}");
    assert!(seen.contains(&format!("refs/heads/main {new} refs/heads/main {old}")), "input: {seen}");
    assert_eq!(run(&remote, &["rev-parse", "main"]).trim(), new);

    // a failing hook stops the push, and the remote is as it was; the typed error says which hook
    hook(&seed.join(".git").join("hooks").join("pre-push"), &marker, 1);
    sandbox.write(&seed, "c.txt", "c\n");
    sandbox.commit(&seed, "three");
    let error = git.push(&location, "main", None, None).unwrap_err();
    assert!(sgd_core::native_write::hooks::hook_failed(&error).is_some_and(|f| f.hook == "pre-push"), "{error:#}");
    assert_eq!(run(&remote, &["rev-parse", "main"]).trim(), new);
}

#[test]
fn the_hook_is_found_from_a_linked_worktree_and_through_a_relative_hooks_path_like_git_finds_it() {
    if !has_shell() {
        println!("SKIPPED: no Git for Windows in %ProgramFiles%");
        return;
    }
    let sandbox = Sandbox::new("pre_push_worktree");
    let (_remote, seed) = setup(&sandbox);
    let linked = sandbox.path(&["linked"]);
    run(&seed, &["worktree", "add", "--quiet", "-b", "feature", linked.to_str().unwrap(), "main"]);
    run(&linked, &["push", "--quiet", "--set-upstream", "origin", "feature"]);
    let git = engine();
    let location = git.open(&linked).unwrap();

    // 1. the hook is in the common folder, the push is from the linked worktree
    let marker = sandbox.path(&["common-marker.txt"]);
    hook(&seed.join(".git").join("hooks").join("pre-push"), &marker, 0);
    sandbox.write(&linked, "f.txt", "f\n");
    sandbox.commit(&linked, "feature work");
    git.push(&location, "feature", None, None).unwrap();
    assert!(marker.is_file(), "the hook of the common folder did not run");
    std::fs::remove_file(&marker).unwrap();
    run(&linked, &["push", "--quiet", "origin", "feature"]); // the oracle runs it too
    assert!(marker.is_file(), "Git did not run the hook of the common folder (the premise)");
    std::fs::remove_file(&marker).unwrap();
    std::fs::remove_file(seed.join(".git").join("hooks").join("pre-push")).unwrap();

    // 2. a relative core.hooksPath is relative to the worktree (husky: `.husky`)
    let relative = sandbox.path(&["relative-marker.txt"]);
    hook(&linked.join(".husky").join("pre-push"), &relative, 0);
    run(&linked, &["config", "core.hooksPath", ".husky"]);
    sandbox.write(&linked, "g.txt", "g\n");
    sandbox.commit(&linked, "more");
    git.push(&location, "feature", None, None).unwrap();
    assert!(relative.is_file(), "the hook of the relative core.hooksPath did not run");
    std::fs::remove_file(&relative).unwrap();
    sandbox.write(&linked, "h.txt", "h\n");
    sandbox.commit(&linked, "again");
    run(&linked, &["push", "--quiet", "origin", "feature"]);
    assert!(relative.is_file(), "Git did not run the relative hook (the premise)");
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
