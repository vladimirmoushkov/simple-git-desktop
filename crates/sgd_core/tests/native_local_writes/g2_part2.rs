//! Part 2: cases that were refused and are now ported.

use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{create_branch, rename_branch, switch_branch};

/// A clone of the pair's repository as `origin`: both sides get the same remote content.
fn with_origin(sb: &Sandbox, pair: &Pair) {
    let origin = sb.path("origin.git");
    git_ok(&pair.git, &["clone", "-q", "--bare", pair.git.to_str().unwrap(), origin.to_str().unwrap()]);
    git_ok(&origin, &["branch", "topic", "other"]);
    pair.both(|d| {
        git_ok(d, &["remote", "add", "origin", origin.to_str().unwrap()]);
        git_ok(d, &["fetch", "-q", "origin"]);
    });
}

#[test]
fn switching_to_a_branch_that_only_a_remote_has_creates_it_and_tracks_it() {
    let sb = Sandbox::new("g2_p2_dwim");
    let pair = Pair::new(&sb);
    with_origin(&sb, &pair);
    git_ok(&pair.git, &["switch", "-q", "topic"]);
    switch_branch(&native(), &pair.location(), "topic", &Cancel::new()).expect("remote branch");
    assert_same("DWIM switch", &pair);
    assert!(read(&git_dir(&pair.native), "config").contains("[branch \"topic\"]"));
    assert_eq!(git_ok(&pair.native, &["rev-parse", "--abbrev-ref", "topic@{upstream}"]).trim(), "origin/topic");
}

#[test]
fn a_name_on_two_remotes_is_refused_by_name() {
    let sb = Sandbox::new("g2_p2_dwim_two");
    let pair = Pair::new(&sb);
    with_origin(&sb, &pair);
    let second = sb.path("second.git");
    git_ok(&pair.git, &["clone", "-q", "--bare", pair.git.to_str().unwrap(), second.to_str().unwrap()]);
    git_ok(&second, &["branch", "topic", "main"]);
    pair.both(|d| {
        git_ok(d, &["remote", "add", "second", second.to_str().unwrap()]);
        git_ok(d, &["fetch", "-q", "second"]);
    });
    let oracle = git_try(&pair.git, &["switch", "-q", "topic"]);
    assert!(!oracle.ok(), "{}", oracle.text());
    let before = snapshot(&pair.native);
    let error = switch_branch(&native(), &pair.location(), "topic", &Cancel::new()).expect_err("ambiguous");
    assert!(error.to_string().contains("topic"), "{error}");
    assert_eq!(snapshot(&pair.native), before);
}

#[test]
fn create_and_rename_work_before_the_first_commit() {
    let sb = Sandbox::new("g2_p2_unborn");
    let pair = Pair::empty(&sb);
    git_ok(&pair.git, &["switch", "-q", "-c", "feature"]);
    create_branch(&native(), &pair.location(), "feature", &Cancel::new()).expect("create on an unborn branch");
    assert_same("create before the first commit", &pair);
    git_ok(&pair.git, &["branch", "-m", "feature", "renamed"]);
    rename_branch(&native(), &pair.location(), "feature", "renamed", &Cancel::new())
        .expect("rename on an unborn branch");
    assert_same("rename before the first commit", &pair);
    assert_eq!(read(&git_dir(&pair.native), "HEAD").trim(), "ref: refs/heads/renamed");
}

#[test]
fn create_honours_auto_setup_merge() {
    for mode in ["always", "inherit"] {
        let sb = Sandbox::new("g2_f14");
        let pair = Pair::new(&sb);
        pair.both(|d| git_ok(d, &["config", "branch.autoSetupMerge", mode]));
        git_ok(&pair.git, &["switch", "-q", "-c", "tracked"]);
        create_branch(&native(), &pair.location(), "tracked", &Cancel::new()).unwrap();
        assert_same(&format!("create with autoSetupMerge={mode}"), &pair);
        // `always` makes the new branch follow the current one; `inherit` copies an upstream the current branch does not have
        let tracks = read(&git_dir(&pair.native), "config").contains("merge = refs/heads/main");
        assert_eq!(tracks, mode == "always", "{mode}");
    }
}
