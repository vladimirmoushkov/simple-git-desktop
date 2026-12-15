//! G2 finding 6: a path added with `git add -N` is not committed (and not as an empty file).

use super::support::*;

#[test]
fn intent_to_add_paths_stay_out_of_the_commit_like_git() {
    let sb = Sandbox::new("g2_f06");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "new.txt", "new file with real content\n");
        git_ok(d, &["add", "-N", "new.txt"]);
        write(d, "b.txt", "b changed\n");
        git_ok(d, &["add", "b.txt"]);
    });
    let (oracle, result) = commit_pair(&pair, "stage b only", T0 + 600);
    assert!(oracle.ok(), "{}", oracle.text());
    result.expect("native commit");
    let tree = |d: &std::path::Path| git_ok(d, &["ls-tree", "-r", "HEAD"]);
    assert_eq!(tree(&pair.native), tree(&pair.git), "the commit must not contain new.txt");
    assert!(!tree(&pair.native).contains("new.txt"));
    assert_eq!(head_id(&pair.native), head_id(&pair.git), "same commit id as Git's");
    assert_same("commit with an intent-to-add path", &pair);
    assert!(git_ok(&pair.native, &["status", "--porcelain=v1"]).contains(" A new.txt"), "still intent-to-add");
}

#[test]
fn a_commit_of_only_an_intent_to_add_path_says_nothing_to_commit() {
    let sb = Sandbox::new("g2_f06_only");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "new.txt", "x\n");
        git_ok(d, &["add", "-N", "new.txt"]);
    });
    let (oracle, result) = commit_pair(&pair, "nothing", T0 + 600);
    assert!(!oracle.ok(), "{}", oracle.text());
    let error = result.expect_err("nothing to commit");
    assert_eq!(error.downcast_ref::<sgd_core::GitError>().map(|e| e.exit_code), Some(oracle.code), "{error}");
    assert_same("only an intent-to-add path", &pair);
}
