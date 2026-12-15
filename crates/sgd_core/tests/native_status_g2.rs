//! The G2 review's findings on the built-in status (`review-g2.md`, D1-D14): what it answers must equal
//! `git status --porcelain=v2 --branch --untracked-files=all` read through the command Git (the oracle), and what it
//! declines it declines for the file concerned, with a reason. The built-in engine never starts a program.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryStatus};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    Git::native(Vec::new())
}

fn describe(status: &RepositoryStatus) -> String {
    let mut text = format!(
        "{:?}|{:?}|{:?}|{}|{}|{:?}",
        status.head, status.branch, status.upstream, status.ahead, status.behind, status.operation
    );
    for change in &status.changes {
        text.push_str(&format!("\n{change:?}"));
    }
    text
}

/// The built-in status of `checkout` must equal Git's, with no program started.
fn assert_same(checkout: &Path, what: &str) -> RepositoryStatus {
    let oracle = common::git();
    let location = oracle.open(checkout).expect("open (oracle)");
    let want = oracle.status_recursive(&location).expect("git status");
    let built_in = native();
    let location = built_in.open(checkout).expect("open");
    let got =
        built_in.status(&location).unwrap_or_else(|error| panic!("{what}: the built-in status failed: {error:#}"));
    assert_eq!(describe(&want), describe(&got), "{what}");
    assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
    got
}

fn repo(sandbox: &Sandbox, files: &[(&str, &str)]) -> PathBuf {
    let path = sandbox.init("repo");
    for (name, text) in files {
        sandbox.write(&path, name, text);
    }
    sandbox.commit(&path, "base");
    path
}

const TEXT: &str = "line one of the file\nline two of the file\nline three of the file\nline four of the file\n";

/// D4: a new or cloned empty repository whose branch is not `init.defaultBranch` opens.
#[test]
fn d4_an_empty_repository_on_any_branch_name_has_a_status() {
    let sandbox = Sandbox::new("g2_d4");
    let path = sandbox.path(&["trunk-repo"]);
    std::fs::create_dir_all(&path).unwrap();
    run(&path, &["init", "--quiet", "--initial-branch=trunk"]);
    assert_same(&path, "an empty repository on trunk");
    sandbox.write(&path, "first.txt", "one\n");
    assert_same(&path, "an empty repository on trunk with an untracked file");
}

