//! Git for Windows' system settings at the standard install places (owner decision 2): `%ProgramFiles%\Git\etc\gitconfig`
//! and `%LOCALAPPDATA%\Programs\Git\etc\gitconfig`, found without a PATH or registry search. A fake install under a
//! temporary folder stands for the machine's: the engine reads its `core.autocrlf=true` and shows a CRLF checkout as
//! Git does with that file as its system file (the oracle takes the same file through `GIT_CONFIG_SYSTEM`, because the
//! installed Git always reads its own installation's file). One test per binary: libgit2's search paths are
//! process-wide and are fixed by the first engine that sets them.

#![cfg(windows)]

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryStatus};
use std::path::PathBuf;

fn summary(status: &RepositoryStatus) -> Vec<String> {
    status.changes.iter().map(|c| format!("{}{} {}", c.index_code, c.worktree_code, c.path)).collect()
}

#[test]
fn the_system_file_of_a_git_for_windows_install_is_read_without_any_search() {
    common::git_executable();
    let sandbox = Sandbox::new("install_root");
    let repo: PathBuf = sandbox.init_with("repo", true);
    sandbox.write_bytes(&repo, "text.txt", b"one\r\ntwo\r\n");
    sandbox.commit(&repo, "first");
    std::fs::remove_file(repo.join("text.txt")).unwrap();
    run(&repo, &["checkout", "--quiet", "--", "text.txt"]);
    run(&repo, &["config", "--unset", "core.autocrlf"]);
    std::thread::sleep(std::time::Duration::from_millis(50));
    std::fs::write(repo.join("text.txt"), b"one\r\ntwo\r\n").unwrap();

    // Something both sides must list: without it they would compare nothing.
    sandbox.write(&repo, "note.md", "not tracked\n");

    // A per-user install (the second standard place); the machine-wide place holds nothing.
    let program_files = sandbox.path(&["ProgramFiles"]);
    let local = sandbox.path(&["Local"]);
    std::fs::create_dir_all(&program_files).unwrap();
    let system_file =
        sandbox.write(&local.join("Programs").join("Git").join("etc"), "gitconfig", "[core]\n\tautocrlf = true\n");
    sandbox.write(&local.join("Programs").join("Git").join("bin"), "sh.exe", "");
    let variables = [
        ("ProgramFiles".to_string(), program_files.display().to_string()),
        ("LOCALAPPDATA".to_string(), local.display().to_string()),
    ];

    let native = Git::native(variables.clone());
    let roots = sgd_core::git_for_windows_roots_for(&variables);
    assert_eq!(roots, vec![local.join("Programs").join("Git")]);
    let location = native.open(&repo).expect("open");
    let ours = summary(&native.status(&location).expect("native status"));
    let file = system_file.display().to_string();
    let set = [("GIT_CONFIG_SYSTEM", file.as_str()), ("GIT_CONFIG_NOSYSTEM", "0")];
    let theirs = summary(&common::oracle::status_in(&repo, &set, true).expect("oracle status"));
    assert_eq!(theirs, ["?? note.md"], "Git with the install's file sees the CRLF file as unchanged");
    assert_eq!(ours, theirs);
    assert!(native.cli_attempts().is_empty());
}
