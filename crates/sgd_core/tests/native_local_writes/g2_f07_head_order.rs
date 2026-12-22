//! G2 finding 7: the commit's parent is HEAD as it was when the commit started, not as `pre-commit` left it.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{CommitRequest, commit};

#[test]
fn a_hook_that_moves_the_branch_makes_the_commit_fail_and_is_not_built_on() {
    let sb = Sandbox::new("g2_f07");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "n.txt", "n\n");
        git_ok(d, &["add", "n.txt"]);
        // the hook moves main to the tip of `other` while the commit is being made
        let script = format!("{} update-ref refs/heads/main refs/heads/other", crate::common::git_in_sh());
        install_hook(d, "pre-commit", &script);
    });
    let oracle = git_dated_try(&pair.git, T0 + 700, &["commit", "-q", "-m", "late"]);
    evidence("g2 f07 git", oracle.text());
    let other_tip = git_ok(&pair.native, &["rev-parse", "other"]).trim().to_string();
    let request = CommitRequest { message: "late".into(), default_identity: None };
    let result = commit(&native_dated(T0 + 700), &pair.location(), &request, &Cancel::new());
    assert_eq!(oracle.ok(), result.is_ok(), "git: {}; native: {result:?}", oracle.text());
    assert_eq!(
        git_ok(&pair.native, &["rev-parse", "main"]).trim(),
        other_tip,
        "the hook's move of the branch must not be overwritten"
    );
    assert_eq!(git_ok(&pair.git, &["rev-parse", "main"]).trim(), git_ok(&pair.git, &["rev-parse", "other"]).trim());
    assert_same("commit when a hook moved the branch", &pair);
}
