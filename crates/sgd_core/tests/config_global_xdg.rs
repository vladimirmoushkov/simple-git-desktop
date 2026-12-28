//! `GIT_CONFIG_GLOBAL` redirects the global configuration file only. Git still reads `$XDG_CONFIG_HOME/git/ignore` and
//! `$XDG_CONFIG_HOME/git/attributes`, so the built-in engine does too: an isolated run (AGENTS.md sets
//! `GIT_CONFIG_GLOBAL` and `GIT_CONFIG_NOSYSTEM`) must not list ignored files as untracked or lose attribute rules.
//!
//! A binary of its own because libgit2's search paths are process-wide, and this one has no `$XDG/git/config` (Git
//! ignores that file under `GIT_CONFIG_GLOBAL`, which the engine reports instead of reading: see
//! `config_context::tests`).

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryStatus};
use std::path::PathBuf;

fn summary(status: &RepositoryStatus) -> Vec<String> {
    status.changes.iter().map(|c| format!("{}{} {}", c.index_code, c.worktree_code, c.path)).collect()
}

fn xdg_git_folder() -> PathBuf {
    common::git_executable();
    PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").expect("the test's XDG_CONFIG_HOME")).join("git")
}

#[test]
fn the_xdg_ignore_and_attributes_files_still_apply_under_git_config_global() {
    common::git_executable();
    let sandbox = Sandbox::new("xdg_under_global");
    let folder = xdg_git_folder();
    std::fs::create_dir_all(&folder).unwrap();
    assert!(!folder.join("config").exists(), "the harness has no XDG configuration file");
    std::fs::write(folder.join("ignore"), "*.log\n").unwrap();
    std::fs::write(folder.join("attributes"), "*.txt text\n").unwrap();

    let global = sandbox.write(&sandbox.root, "isolated-global.cfg", "[user]\n\tname = Isolated\n");
    let variables = [
        ("GIT_CONFIG_GLOBAL".to_string(), global.display().to_string()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
    ];
    // A checkout as `core.autocrlf=true` leaves it: LF blob, CRLF working file of the size the index recorded. The
    // repository then sets nothing about line endings, so only the XDG attributes can make the file count as text.
    let repo = sandbox.init_with("repo", true);
    sandbox.write_bytes(&repo, "text.txt", b"one\r\ntwo\r\n");
    sandbox.commit(&repo, "first");
    std::fs::remove_file(repo.join("text.txt")).unwrap();
    run(&repo, &["checkout", "--quiet", "--", "text.txt"]);
    run(&repo, &["config", "--unset", "core.autocrlf"]);
    assert_eq!(std::fs::read(repo.join("text.txt")).unwrap(), b"one\r\ntwo\r\n", "checked out with CRLF");
    std::thread::sleep(std::time::Duration::from_millis(50));
    std::fs::write(repo.join("text.txt"), b"one\r\ntwo\r\n").unwrap();
    sandbox.write(&repo, "debug.log", "ignored by the XDG file\n");
    sandbox.write(&repo, "note.md", "not ignored\n");

    let native = Git::native(variables.clone());
    let location = native.open(&repo).expect("open");
    let ours = summary(&native.status(&location).expect("native status"));

    // The oracle: the installed Git with the same two variables (and the same XDG_CONFIG_HOME).
    let set: Vec<(&str, &str)> = variables.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
    let status = || common::oracle::status_in(&repo, &set, true).expect("Git's status");
    let theirs = summary(&status());

    // With the XDG files Git ignores `debug.log` and sees the CRLF file as unchanged text.
    assert_eq!(theirs, ["?? note.md"], "Git's own answer");
    assert_eq!(ours, theirs, "the built-in engine reads the XDG ignore and attributes files too");
    assert!(native.cli_attempts().is_empty());

    // Without them the answers differ, so the check above does test the files (Git is the judge again).
    std::fs::remove_file(folder.join("ignore")).unwrap();
    std::fs::remove_file(folder.join("attributes")).unwrap();
    let without = summary(&status());
    assert_eq!(without, [".M text.txt", "?? debug.log", "?? note.md"], "Git without the XDG files");
}
