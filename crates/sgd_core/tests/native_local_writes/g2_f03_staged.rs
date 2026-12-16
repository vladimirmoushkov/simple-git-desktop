//! G2 finding 3: staged changes that a switch would replace are Git's "would be overwritten" refusal.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::switch_branch;

#[test]
fn a_staged_only_change_blocks_the_switch_like_git() {
    let sb = Sandbox::new("g2_f03");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    pair.both(|d| {
        write(d, "a.txt", "staged work\n");
        git_ok(d, &["add", "a.txt"]);
        // the working file is back to what HEAD has: only the index differs
        write(d, "a.txt", "a\n");
    });
    let oracle = git_try(&pair.git, &["switch", "-q", "edit"]);
    evidence("g2 f03 git", oracle.text());
    assert!(!oracle.ok(), "Git must refuse: {}", oracle.text());
    let before = snapshot(&pair.native);
    let error = switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect_err("must refuse");
    assert_eq!(
        error.downcast_ref::<sgd_core::GitError>().map(|e| e.exit_code),
        Some(oracle.code),
        "git: {}; native: {error}",
        oracle.text()
    );
    assert!(error.to_string().contains("a.txt"), "{error}");
    assert_eq!(snapshot(&pair.native), before, "the staged change must be untouched");
    assert_same("refused switch with a staged change", &pair);
}

#[test]
fn a_staged_change_to_a_file_the_branch_does_not_touch_is_carried_over() {
    let sb = Sandbox::new("g2_f03_carried");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    pair.both(|d| {
        write(d, "b.txt", "staged b\n");
        git_ok(d, &["add", "b.txt"]);
    });
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("switch");
    assert_same("staged change carried over", &pair);
}
