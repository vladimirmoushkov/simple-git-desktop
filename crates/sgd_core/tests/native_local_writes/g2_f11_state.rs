//! G2 finding 11: switch and create refuse while a merge or cherry-pick is in progress (a bisect is allowed).

use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{create_branch, switch_branch};

fn conflicting_merge(pair: &Pair) {
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "m1", "main"]);
        write(d, "a.txt", "one\n");
        git_dated_ok(d, T0 + 500, &["commit", "-q", "-am", "one"]);
        git_ok(d, &["switch", "-q", "-c", "m2", "main"]);
        write(d, "a.txt", "two\n");
        git_dated_ok(d, T0 + 510, &["commit", "-q", "-am", "two"]);
        git_ok(d, &["switch", "-q", "m1"]);
    });
    let oracle = git_try(&pair.git, &["merge", "m2"]);
    assert!(!oracle.ok(), "the fixture needs a conflict");
    let _ = git_try(&pair.native, &["merge", "m2"]);
}

#[test]
fn switch_and_create_refuse_during_a_merge_like_git() {
    let sb = Sandbox::new("g2_f11_merge");
    let pair = Pair::new(&sb);
    conflicting_merge(&pair);
    let before = snapshot(&pair.native);
    for (what, oracle, result) in [
        (
            "switch",
            git_try(&pair.git, &["switch", "-q", "other"]),
            switch_branch(&native(), &pair.location(), "other", &Cancel::new()),
        ),
        (
            "create",
            git_try(&pair.git, &["switch", "-q", "-c", "fresh"]),
            create_branch(&native(), &pair.location(), "fresh", &Cancel::new()),
        ),
    ] {
        assert!(!oracle.ok(), "{what}: git {}", oracle.text());
        let error = result.expect_err(what);
        assert_eq!(
            error.downcast_ref::<sgd_core::GitError>().map(|e| e.exit_code),
            Some(oracle.code),
            "{what}: git {}; native {error}",
            oracle.text()
        );
        assert!(error.to_string().contains("cannot switch branch while merging"), "{what}: {error}");
        assert_eq!(snapshot(&pair.native), before, "{what} changed something");
    }
    assert_same("refused during a merge", &pair);
}

#[test]
fn a_bisect_does_not_stop_a_switch() {
    let sb = Sandbox::new("g2_f11_bisect");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["bisect", "start"]);
    });
    git_ok(&pair.git, &["switch", "-q", "other"]);
    switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect("a bisect allows a switch");
    assert_same("switch during a bisect", &pair);
}
