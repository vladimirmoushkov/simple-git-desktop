//! `packed-refs` is bytes: one reference whose name is not UTF-8 must not hide the others, or a deleted branch comes back at
//! the older commit that was packed. And a file that cannot be read is not an empty one.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{delete_branch, rename_branch, set_failpoint, undo_commit};
use std::path::Path;

fn packed(dir: &Path) -> Vec<u8> {
    std::fs::read(git_dir(dir).join("packed-refs")).unwrap()
}

/// Packs every reference, and adds a tag whose name is Latin-1.
pub fn pack_with_an_odd_name(dir: &Path) {
    git_ok(dir, &["pack-refs", "--all"]);
    let mut bytes = packed(dir);
    bytes.extend_from_slice(format!("{} refs/tags/caf", head_id(dir)).as_bytes());
    bytes.extend_from_slice(b"\xe9\n");
    std::fs::write(git_dir(dir).join("packed-refs"), bytes).unwrap();
}

/// `main` is packed at its first commit, which was amended since.
pub fn first_commit_packed_and_amended(dir: &Path) {
    write(dir, "a.txt", "a\n");
    git_ok(dir, &["add", "a.txt"]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
    pack_with_an_odd_name(dir);
    git_dated_ok(dir, T0 + 60, &["commit", "-q", "--amend", "-m", "first again"]);
}

/// `other` is packed at its commit and has moved to `main~1` since.
fn packed_and_moved(sb: &Sandbox) -> Pair {
    let pair = Pair::new(sb);
    pair.both(|d| {
        pack_with_an_odd_name(d);
        git_dated_ok(d, T0 + 400, &["branch", "-f", "other", "main~1"]);
    });
    pair
}

pub fn assert_same_packed(what: &str, pair: &Pair) {
    assert_same(what, pair);
    assert_eq!(packed(&pair.git), packed(&pair.native), "{what}: packed-refs");
    assert!(packed(&pair.native).ends_with(b"refs/tags/caf\xe9\n"), "{what}: the odd name is lost");
    assert!(lock_files(&pair.native).is_empty(), "{what}: {:?}", lock_files(&pair.native));
}

#[test]
fn a_deleted_branch_stays_deleted_beside_a_name_that_is_not_utf8() {
    let sb = Sandbox::new("packed_bytes_delete");
    let pair = packed_and_moved(&sb);
    git_ok(&pair.git, &["branch", "-D", "other"]);
    delete_branch(&native(), &pair.location(), "other", true, &Cancel::new()).unwrap();
    assert_same_packed("delete", &pair);
    assert_eq!(branch_id(&pair.native, "other"), None);
}

#[test]
fn a_branch_that_is_only_packed_is_deleted_beside_a_name_that_is_not_utf8() {
    let sb = Sandbox::new("packed_bytes_only");
    let pair = Pair::new(&sb);
    pair.both(pack_with_an_odd_name);
    git_ok(&pair.git, &["branch", "-D", "other"]);
    delete_branch(&native(), &pair.location(), "other", true, &Cancel::new()).unwrap();
    assert_same_packed("delete of a packed branch", &pair);
}

#[test]
fn a_renamed_branch_leaves_no_old_name_beside_a_name_that_is_not_utf8() {
    for new in ["renamed", "other/deeper"] {
        let sb = Sandbox::new("packed_bytes_rename");
        let pair = packed_and_moved(&sb);
        git_ok(&pair.git, &["branch", "-m", "other", new]);
        rename_branch(&native(), &pair.location(), "other", new, &Cancel::new()).unwrap();
        assert_same_packed(new, &pair);
        assert_eq!(branch_id(&pair.native, "other"), None, "{new}");
    }
}

// (undo of the first commit is in t5d_rewrite.rs, where its oracle is)

fn stash_change(dir: &Path, n: i64) {
    write(dir, "a.txt", &format!("change {n}\n"));
    git_dated_ok(dir, T0 + 500 + 60 * n, &["stash", "push", "-q", "-m", &format!("stash {n}")]);
}

#[test]
fn a_stash_is_dropped_as_git_drops_it_beside_a_name_that_is_not_utf8() {
    let sb = Sandbox::new("packed_bytes_stash");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        pack_with_an_odd_name(d);
        stash_change(d, 1);
        stash_change(d, 2);
    });
    for left in [1, 0] {
        git_ok(&pair.git, &["stash", "drop", "-q"]);
        let newest = native().stashes(&pair.location()).unwrap().remove(0);
        native().drop_stash(&pair.location(), &newest, &Cancel::new()).unwrap();
        assert_same_packed(&format!("{left} left"), &pair);
    }
}

/// `refs/stash` in `packed-refs` is refused by name. Unseen, dropping the last entry would leave the packed one behind.
#[test]
fn a_packed_stash_is_seen_beside_a_name_that_is_not_utf8() {
    let sb = Sandbox::new("packed_bytes_stash_packed");
    let pair = Pair::new(&sb);
    let dir = &pair.native;
    stash_change(dir, 1);
    pack_with_an_odd_name(dir);
    stash_change(dir, 2);
    let before = (snapshot(dir), packed(dir));
    let newest = native().stashes(&pair.location()).unwrap().remove(0);
    let error = native().drop_stash(&pair.location(), &newest, &Cancel::new()).unwrap_err();
    assert!(is_unsupported(&error) && error.to_string().contains("packed-refs"), "{error}");
    assert_eq!((snapshot(dir), packed(dir)), before, "a refusal changes nothing");
}

/// The first read of `packed-refs`, and the one under its lock: a failure of either stops the deletion.
#[test]
fn a_read_of_packed_refs_that_fails_changes_nothing() {
    for step in ["delete-ref:read-packed", "delete-ref:read-packed-again"] {
        let sb = Sandbox::new("packed_bytes_fails");
        let pair = packed_and_moved(&sb);
        let dir = &pair.native;
        let before = (snapshot(dir), packed(dir), git_files(dir));
        set_failpoint(Some(Box::new(move |name| (name == step).then_some(false))));
        let result = delete_branch(&native(), &pair.location(), "other", true, &Cancel::new());
        set_failpoint(None);
        let error = result.expect_err(step);
        assert!(error.to_string().contains("packed-refs"), "{step}: {error}");
        assert_eq!((snapshot(dir), packed(dir), git_files(dir)), before, "{step}");
    }
}

/// The same for the undo of the first commit, which deletes the branch.
#[test]
fn an_undo_whose_read_of_packed_refs_fails_keeps_the_branch() {
    for step in ["delete-ref:read-packed", "delete-ref:read-packed-again"] {
        let sb = Sandbox::new("packed_bytes_undo_fails");
        let pair = Pair::empty(&sb);
        let dir = &pair.native;
        first_commit_packed_and_amended(dir);
        let (before, tip) = ((snapshot(dir), packed(dir)), head_id(dir));
        set_failpoint(Some(Box::new(move |name| (name == step).then_some(false))));
        let result = undo_commit(&native(), &pair.location(), "main", &tip, &Cancel::new());
        set_failpoint(None);
        let error = result.expect_err(step);
        assert!(error.to_string().contains("packed-refs"), "{step}: {error}");
        assert_eq!((snapshot(dir), packed(dir)), before, "{step}");
        assert!(lock_files(dir).is_empty(), "{step}: {:?}", lock_files(dir));
    }
}

/// `path` cannot be read while `work` runs. False where that is not possible (an account that may read everything).
#[cfg(unix)]
fn while_unreadable(path: &Path, work: impl FnOnce()) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).unwrap().permissions();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = std::fs::read(path).is_err();
    if unreadable {
        work();
    }
    std::fs::set_permissions(path, mode).unwrap();
    unreadable
}

#[cfg(unix)]
#[test]
fn an_unreadable_packed_refs_changes_nothing() {
    type Action = fn(&Pair) -> anyhow::Result<()>;
    let actions: [(&str, Action); 4] = [
        ("delete", |p| delete_branch(&native(), &p.location(), "other", true, &Cancel::new()).map(|_| ())),
        ("rename", |p| rename_branch(&native(), &p.location(), "other", "renamed", &Cancel::new())),
        ("rename below", |p| rename_branch(&native(), &p.location(), "other", "other/deeper", &Cancel::new())),
        ("drop a stash", |p| {
            let newest = native().stashes(&p.location())?.remove(0);
            native().drop_stash(&p.location(), &newest, &Cancel::new())
        }),
    ];
    for (what, action) in actions {
        let sb = Sandbox::new("packed_bytes_unreadable");
        let pair = packed_and_moved(&sb);
        let dir = &pair.native;
        stash_change(dir, 1);
        let before = (snapshot(dir), packed(dir), git_files(dir));
        let ran = while_unreadable(&git_dir(dir).join("packed-refs"), || {
            let error = action(&pair).expect_err(what);
            assert!(error.to_string().contains("packed-refs"), "{what}: {error}");
        });
        assert_eq!((snapshot(dir), packed(dir), git_files(dir)), before, "{what}");
        assert!(ran || cfg!(not(target_os = "linux")), "{what}: this account reads everything, nothing was tested");
    }
}

#[cfg(unix)]
#[test]
fn the_undo_of_the_first_commit_with_an_unreadable_packed_refs_changes_nothing() {
    let sb = Sandbox::new("packed_bytes_unreadable_undo");
    let pair = Pair::empty(&sb);
    let dir = &pair.native;
    first_commit_packed_and_amended(dir);
    let (before, tip) = ((snapshot(dir), packed(dir)), head_id(dir));
    let ran = while_unreadable(&git_dir(dir).join("packed-refs"), || {
        undo_commit(&native(), &pair.location(), "main", &tip, &Cancel::new()).expect_err("undo");
    });
    assert_eq!((snapshot(dir), packed(dir)), before);
    assert!(lock_files(dir).is_empty(), "{:?}", lock_files(dir));
    assert!(ran || cfg!(not(target_os = "linux")), "this account reads everything, nothing was tested");
}

/// A `refs/stash` that cannot be read is not a missing one: a new stash would begin a second chain in the reflog.
#[cfg(unix)]
#[test]
fn a_stash_beside_an_unreadable_refs_stash_changes_nothing() {
    let sb = Sandbox::new("packed_bytes_unreadable_stash");
    let pair = Pair::new(&sb);
    let dir = &pair.native;
    stash_change(dir, 1);
    write(dir, "a.txt", "another change\n");
    let (before, location) = (snapshot(dir), pair.location());
    let ran = while_unreadable(&git_dir(dir).join("refs/stash"), || {
        let error = native().stash(&location, Some("second"), false, &Cancel::new()).expect_err("stash");
        assert!(error.to_string().contains("stash"), "{error}");
    });
    assert_eq!(snapshot(dir), before);
    assert!(ran || cfg!(not(target_os = "linux")), "this account reads everything, nothing was tested");
}
