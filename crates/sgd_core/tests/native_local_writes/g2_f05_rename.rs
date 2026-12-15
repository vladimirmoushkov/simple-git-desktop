//! G2 findings 5 and 12: packed branches, reflogs, `packed-refs.lock`, and renames that Git can do.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{delete_branch, rename_branch};

fn pack(pair: &Pair) {
    pair.both(|d| git_ok(d, &["pack-refs", "--all"]));
}

#[test]
fn renaming_a_packed_branch_to_a_name_that_differs_only_in_case_never_loses_it() {
    let sb = Sandbox::new("g2_f05_case");
    let pair = Pair::new(&sb);
    pack(&pair);
    let oracle = git_try(&pair.git, &["branch", "-m", "other", "Other"]);
    evidence("g2 f05 git case-only rename of a packed branch", oracle.text());
    let before = snapshot(&pair.native);
    let result = rename_branch(&native(), &pair.location(), "other", "Other", &Cancel::new());
    let tips = git_ok(&pair.native, &["for-each-ref", "--format=%(refname)", "refs/heads"]);
    assert!(tips.contains("refs/heads/other") || tips.contains("refs/heads/Other"), "the branch is gone: {tips}");
    match result {
        Ok(()) => assert_same("case-only rename", &pair),
        Err(error) => {
            assert!(is_unsupported(&error), "{error}");
            assert_eq!(snapshot(&pair.native), before, "a refusal changes nothing");
        }
    }
}

#[test]
fn renaming_a_packed_branch_matches_git_including_the_reflog() {
    let sb = Sandbox::new("g2_f05_packed");
    let pair = Pair::new(&sb);
    pack(&pair);
    git_ok(&pair.git, &["branch", "-m", "other", "renamed"]);
    rename_branch(&native(), &pair.location(), "other", "renamed", &Cancel::new()).unwrap();
    assert_same("rename of a packed branch", &pair);
    assert!(!read(&git_dir(&pair.native), "packed-refs").contains("refs/heads/other"));
}

#[test]
fn deleting_a_packed_branch_matches_git() {
    let sb = Sandbox::new("g2_f05_delete_packed");
    let pair = Pair::new(&sb);
    pack(&pair);
    git_ok(&pair.git, &["branch", "-D", "other"]);
    delete_branch(&native(), &pair.location(), "other", true, &Cancel::new()).unwrap();
    assert_same("delete of a packed branch", &pair);
    assert_eq!(read(&git_dir(&pair.native), "packed-refs"), read(&git_dir(&pair.git), "packed-refs"));
}

#[test]
fn a_delete_blocked_by_packed_refs_lock_keeps_the_branch_and_its_reflog() {
    let sb = Sandbox::new("g2_f12_lock");
    let pair = Pair::new(&sb);
    pack(&pair);
    // a loose reflog for the branch (a rename or a commit on it would have made one)
    let log = git_dir(&pair.native).join("logs/refs/heads/other");
    assert!(log.exists(), "the fixture's branch has a reflog");
    let log_before = std::fs::read(&log).unwrap();
    std::fs::write(git_dir(&pair.native).join("packed-refs.lock"), "").unwrap();
    let before = snapshot(&pair.native);
    let error = delete_branch(&native(), &pair.location(), "other", true, &Cancel::new()).expect_err("locked");
    assert!(is_lock(&error), "{error}");
    assert_eq!(std::fs::read(&log).unwrap(), log_before, "the reflog must survive a failed delete");
    assert_eq!(snapshot(&pair.native), before);
    assert!(branch_id(&pair.native, "other").is_some());
}

#[test]
fn rename_keeps_a_reflog_that_is_not_utf8_byte_for_byte() {
    let sb = Sandbox::new("g2_f12_bytes");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        let log = git_dir(d).join("logs/refs/heads/other");
        let mut bytes = std::fs::read(&log).unwrap();
        // a line whose message holds bytes that are not UTF-8 (a latin-1 name)
        bytes.extend_from_slice(b"0000000000000000000000000000000000000000 0000000000000000000000000000000000000000 A <a@example.com> 1700000000 +0000\tnote \xe9\xe8\n");
        std::fs::write(&log, &bytes).unwrap();
    });
    git_ok(&pair.git, &["branch", "-m", "other", "renamed"]);
    rename_branch(&native(), &pair.location(), "other", "renamed", &Cancel::new()).unwrap();
    let g = std::fs::read(git_dir(&pair.git).join("logs/refs/heads/renamed")).unwrap();
    let n = std::fs::read(git_dir(&pair.native).join("logs/refs/heads/renamed")).unwrap();
    assert!(n.windows(2).any(|w| w == [0xe9, 0xe8]), "the non-UTF-8 line must be kept");
    let lines = |b: &[u8]| b.split(|c| *c == b'\n').count();
    assert_eq!(lines(&g), lines(&n));
    assert!(g.windows(2).any(|w| w == [0xe9, 0xe8]));
}

#[test]
fn a_branch_can_be_renamed_to_a_name_below_itself_and_back() {
    let sb = Sandbox::new("g2_f05_folder");
    let pair = Pair::new(&sb);
    git_ok(&pair.git, &["branch", "-m", "other", "other/y"]);
    rename_branch(&native(), &pair.location(), "other", "other/y", &Cancel::new()).unwrap();
    assert_same("x to x/y", &pair);
    git_ok(&pair.git, &["branch", "-m", "other/y", "other"]);
    rename_branch(&native(), &pair.location(), "other/y", "other", &Cancel::new()).unwrap();
    assert_same("x/y to x", &pair);
    assert_eq!(lock_files(&pair.native), Vec::<String>::new());
}

#[test]
fn a_packed_branch_below_a_folder_name_is_renamed_too() {
    let sb = Sandbox::new("g2_f05_packed_folder");
    let pair = Pair::new(&sb);
    pack(&pair);
    git_ok(&pair.git, &["branch", "-m", "other", "other/y"]);
    rename_branch(&native(), &pair.location(), "other", "other/y", &Cancel::new()).unwrap();
    assert_same("packed x to x/y", &pair);
}
