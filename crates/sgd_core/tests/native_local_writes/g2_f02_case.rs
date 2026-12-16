//! G2 finding 2: a switch must not overwrite an untracked file whose name differs only in capitals, nor lose the file
//! of a branch that renames a path only in capitals.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::switch_branch;

#[test]
fn an_untracked_file_that_differs_only_in_case_is_not_overwritten() {
    let sb = Sandbox::new("g2_f02_untracked");
    let pair = Pair::new(&sb);
    pair.both(|d| write(d, "C.TXT", "my untracked work\n"));
    let oracle = git_try(&pair.git, &["switch", "-q", "other"]);
    evidence("g2 f02 git switch with C.TXT beside c.txt", oracle.text());
    let before = snapshot(&pair.native);
    let result = switch_branch(&native(), &pair.location(), "other", &Cancel::new());
    assert_eq!(oracle.ok(), result.is_ok(), "git: {}; native: {result:?}", oracle.text());
    if oracle.ok() {
        assert_same("a switch with a differently-cased untracked file", &pair);
    } else {
        assert!(result.is_err());
        assert_eq!(snapshot(&pair.native), before, "a refusal changes nothing");
        assert_eq!(read(&pair.native, "C.TXT"), "my untracked work\n");
    }
}

#[test]
fn a_branch_that_renames_a_file_only_in_capitals_loses_nothing() {
    let sb = Sandbox::new("g2_f02_rename");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "caps", "main"]);
        git_ok(d, &["mv", "-f", "a.txt", "A.txt"]);
        git_dated_ok(d, T0 + 400, &["commit", "-q", "-m", "caps"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    let oracle = git_try(&pair.git, &["switch", "-q", "caps"]);
    assert!(oracle.ok(), "{}", oracle.text());
    let before = snapshot(&pair.native);
    let result = switch_branch(&native(), &pair.location(), "caps", &Cancel::new());
    if ignorecase(&pair.native) {
        // a refusal by name, or the same result as Git, but never a lost file
        match result {
            Ok(()) => assert_same("case-only rename", &pair),
            Err(error) => {
                assert!(is_unsupported(&error), "{error}");
                assert_eq!(snapshot(&pair.native), before);
            }
        }
    } else {
        result.expect("case-sensitive: a plain switch");
        assert_same("case-only rename", &pair);
    }
    let listed = git_ok(&pair.native, &["ls-files"]);
    assert!(listed.contains("a.txt") || listed.contains("A.txt"), "the file must still exist: {listed}");
}
