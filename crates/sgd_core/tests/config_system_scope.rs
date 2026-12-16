//! The system scope, measured (nogit boundary, contract section 4).
//!
//! Git for Windows ships a system configuration (`etc/gitconfig` of the installation) that sets `core.autocrlf=true`
//! and more; the built-in engine reads it only at the standard install places (`config_system_install_root.rs`), and
//! otherwise `/etc/gitconfig` on Unix and, on Windows, Git for Windows' own `etc\gitconfig` (never
//! `%PROGRAMDATA%\Git\config`, which Git ignores). A checkout whose line endings depend on that system setting
//! therefore reads differently. This binary measures it with `GIT_CONFIG_SYSTEM` standing for the installation's file in the
//! oracle (the installed Git), and shows that the engine follows an explicit system file exactly.
//!
//! One test per context: this binary's native Git has no system file (`GIT_CONFIG_NOSYSTEM`), the other binary
//! `config_system_file.rs` names one.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryLocation, RepositoryStatus};
use std::path::{Path, PathBuf};

pub fn summary(status: &RepositoryStatus) -> Vec<String> {
    status.changes.iter().map(|c| format!("{}{} {}", c.index_code, c.worktree_code, c.path)).collect()
}

/// A checkout as a Windows user has it under `core.autocrlf=true`: the blob has LF, the working file has CRLF, and the
/// file was just written again (a new modification time, so Git compares the content instead of trusting the index).
/// The repository itself sets nothing: only a system file could.
pub fn crlf_checkout(sandbox: &Sandbox, native: &Git) -> (PathBuf, RepositoryLocation) {
    let repo = sandbox.init_with("repo", true);
    sandbox.write_bytes(&repo, "text.txt", b"one\r\ntwo\r\n");
    sandbox.commit(&repo, "first");
    std::fs::remove_file(repo.join("text.txt")).unwrap();
    run(&repo, &["checkout", "--quiet", "--", "text.txt"]);
    run(&repo, &["config", "--unset", "core.autocrlf"]);
    assert_eq!(std::fs::read(repo.join("text.txt")).unwrap(), b"one\r\ntwo\r\n", "checked out with CRLF");
    std::thread::sleep(std::time::Duration::from_millis(50));
    std::fs::write(repo.join("text.txt"), b"one\r\ntwo\r\n").unwrap();
    let location = native.open(&repo).expect("open");
    (repo, location)
}

pub fn oracle_status(system_file: Option<&Path>, repo: &Path, location: &RepositoryLocation) -> Vec<String> {
    let variables: Vec<(String, String)> = match system_file {
        Some(file) => vec![("GIT_CONFIG_SYSTEM".into(), file.display().to_string())],
        None => vec![("GIT_CONFIG_NOSYSTEM".into(), "1".into())],
    };
    let git = Git::with_environment(common::git_executable(), variables);
    let _ = repo;
    summary(&git.status_command(location).expect("oracle status"))
}

#[test]
fn without_a_system_file_crlf_files_differ_from_git_with_the_installations_autocrlf() {
    common::git_executable();
    let sandbox = Sandbox::new("system_scope_measured");
    // The app's context where no Git for Windows install is at the standard places (the machine running this test may
    // have one, so its places are pointed at empty folders): no system file of a Git installation.
    let empty = sandbox.path(&["no-install"]);
    std::fs::create_dir_all(&empty).unwrap();
    let native = Git::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ]);
    let (repo, location) = crlf_checkout(&sandbox, &native);
    let installation = sandbox.write(&sandbox.root, "installation-gitconfig", "[core]\n\tautocrlf = true\n");

    let ours = summary(&native.status(&location).expect("native status"));

    let git_without_system = oracle_status(None, &repo, &location);
    let git_with_installation = oracle_status(Some(&installation), &repo, &location);

    // Measured: with the installation's `core.autocrlf=true` Git calls this checkout clean; without any system file
    // (Git's own answer, and the built-in engine's) every CRLF file is modified.
    assert_eq!(git_with_installation, Vec::<String>::new(), "Git with the installation's system file");
    assert_eq!(git_without_system, [".M text.txt"], "Git without a system file");
    assert_eq!(ours, git_without_system, "the built-in engine reads no system file here");
    assert!(native.cli_attempts().is_empty());
}
