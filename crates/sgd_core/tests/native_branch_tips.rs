//! The branch tips of the History branch list and the branches and worktrees of the selectors, read by the built-in
//! engine, equal what `git for-each-ref` and `git worktree list` answer, and the engine starts no program.

mod common;

use common::{Sandbox, run};
use sgd_core::Git;

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

#[test]
fn branch_tips_branches_and_worktrees_equal_gits_answers() {
    let sandbox = Sandbox::new("w2_branch_tips");
    let remote = sandbox.init("remote");
    sandbox.write(&remote, "a.txt", "one\n");
    sandbox.commit(&remote, "first");
    run(&remote, &["branch", "-M", "main"]);
    run(&remote, &["branch", "release/1.0"]);
    let path = sandbox.path(&["clone"]);
    let url = remote.to_string_lossy().to_string();
    run(&sandbox.path(&[]), &["clone", "--quiet", &url, "clone"]);
    run(&path, &["checkout", "--quiet", "-b", "feature/x"]);
    sandbox.write(&path, "b.txt", "two\n");
    sandbox.commit(&path, "second");
    run(&path, &["branch", "zeta"]);
    run(&path, &["branch", "Alpha"]);
    run(&path, &["worktree", "add", "--quiet", "../linked", "zeta"]);
    run(&path, &["remote", "add", "other", &url]);
    run(&path, &["fetch", "--quiet", "other"]);

    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let oracle = common::git();
    let oracle_location = oracle.open(&path).expect("open");

    let tips = built_in.list_branch_tips(&location).expect("native tips");
    let expected = oracle.list_branch_tips(&oracle_location).expect("command tips");
    assert_eq!(tips, expected);
    assert!(tips.iter().any(|tip| tip.is_remote && tip.name == "origin/release/1.0"));
    assert!(tips.iter().any(|tip| !tip.is_remote && tip.name == "zeta" && tip.worktree_path.is_some()));

    assert_eq!(built_in.branches(&location).expect("branches"), oracle.branches(&oracle_location).expect("branches"));
    assert_eq!(
        built_in.worktrees(&location).expect("worktrees"),
        oracle.worktrees(&oracle_location).expect("worktrees")
    );
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}
