//! `GIT_CONFIG_SYSTEM` in the built-in engine's environment names the system file, which is read exactly as Git
//! reads it (a file with any name). Shares its fixture with `config_system_scope.rs`.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryLocation, RepositoryStatus};
use std::path::PathBuf;

fn summary(status: &RepositoryStatus) -> Vec<String> {
    status.changes.iter().map(|c| format!("{}{} {}", c.index_code, c.worktree_code, c.path)).collect()
}

#[test]
fn an_explicit_system_file_with_autocrlf_makes_a_crlf_checkout_clean_as_in_git() {
    common::git_executable();
    let sandbox = Sandbox::new("system_file_followed");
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
    let installation = sandbox.write(&sandbox.root, "installation-gitconfig", "[core]\n\tautocrlf = true\n");
    let variable = ("GIT_CONFIG_SYSTEM".to_string(), installation.display().to_string());

    let native = Git::native([variable.clone()]);
    let location: RepositoryLocation = native.open(&repo).expect("open");
    let ours = summary(&native.status(&location).expect("native status"));
    let set = [("GIT_CONFIG_SYSTEM", variable.1.as_str()), ("GIT_CONFIG_NOSYSTEM", "0")];
    let theirs = summary(&common::oracle::status_in(&repo, &set, true).expect("oracle status"));
    assert_eq!(theirs, ["?? note.md"], "Git sees the CRLF file as unchanged");
    assert_eq!(ours, theirs);
    assert!(native.cli_attempts().is_empty());
}
