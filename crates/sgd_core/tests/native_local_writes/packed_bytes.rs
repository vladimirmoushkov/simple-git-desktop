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

/// The lock of `packed-refs` and the read under it: a failure of either stops the deletion.
#[test]
fn a_read_of_packed_refs_that_fails_changes_nothing() {
    for step in ["delete-ref:packed-lock", "delete-ref:read-packed"] {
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
    for step in ["delete-ref:packed-lock", "delete-ref:read-packed"] {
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

/// Runs `work`; when it comes to the step `at`, Git packs the references first. What Git answered there.
fn with_a_pack_at<R>(dir: &Path, at: &'static str, work: impl FnOnce() -> R) -> (R, Out) {
    let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
    let (heard, folder) = (answer.clone(), dir.to_path_buf());
    set_failpoint(Some(Box::new(move |name| {
        if name == at && heard.borrow().is_none() {
            *heard.borrow_mut() = Some(git_try(&folder, &["pack-refs", "--all"]));
        }
        None
    })));
    let result = work();
    set_failpoint(None);
    let packing = answer.borrow_mut().take().unwrap_or_else(|| panic!("{at} was not reached"));
    (result, packing)
}

fn assert_gave_way(what: &str, dir: &Path, packing: &Out) {
    assert!(!packing.ok() && packing.stderr.contains("packed-refs.lock"), "{what}: {}", packing.text());
    assert!(!git_files(dir).iter().any(|name| name.ends_with(".lock") || name.ends_with(".new")), "{what}");
    git_ok(dir, &["pack-refs", "--all"]);
}

/// `git gc` packs the references just before the loose file goes: it must not bring the branch back.
#[test]
fn a_pack_during_a_deletion_does_not_bring_the_branch_back() {
    type Action = fn(&Pair) -> anyhow::Result<()>;
    let actions: [(&str, Action); 3] = [
        ("delete", |p| delete_branch(&native(), &p.location(), "other", true, &Cancel::new()).map(|_| ())),
        ("rename", |p| rename_branch(&native(), &p.location(), "other", "renamed", &Cancel::new())),
        ("rename below", |p| rename_branch(&native(), &p.location(), "other", "other/deeper", &Cancel::new())),
    ];
    let mut wrong = Vec::new();
    for (what, action) in actions {
        for packed_before in [false, true] {
            let sb = Sandbox::new("packed_race");
            let pair = if packed_before { packed_and_moved(&sb) } else { Pair::new(&sb) };
            let what = format!("{what}, packed before {packed_before}");
            let (result, packing) = with_a_pack_at(&pair.native, "delete-ref:loose", || action(&pair));
            result.unwrap_or_else(|error| panic!("{what}: {error}"));
            if branch_id(&pair.native, "other").is_some() {
                wrong.push(format!("{what}: the branch is back (git: {})", packing.text()));
                continue;
            }
            assert_gave_way(&what, &pair.native, &packing);
            assert_eq!(branch_id(&pair.native, "other"), None, "{what}");
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_pack_during_the_undo_of_the_first_commit_does_not_bring_the_branch_back() {
    let sb = Sandbox::new("packed_race_undo");
    let pair = Pair::empty(&sb);
    let dir = &pair.native;
    write(dir, "a.txt", "a\n");
    git_ok(dir, &["add", "a.txt"]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
    let tip = head_id(dir);
    let (result, packing) = with_a_pack_at(dir, "delete-ref:loose", || {
        undo_commit(&native(), &pair.location(), "main", &tip, &Cancel::new())
    });
    result.unwrap();
    assert_eq!(branch_id(dir, "main"), None, "the branch is back (git: {})", packing.text());
    assert_gave_way("undo", dir, &packing);
}

#[test]
fn a_pack_during_the_drop_of_the_last_stash_does_not_bring_it_back() {
    let sb = Sandbox::new("packed_race_stash");
    let pair = Pair::new(&sb);
    let dir = &pair.native;
    stash_change(dir, 1);
    let newest = native().stashes(&pair.location()).unwrap().remove(0);
    let (result, packing) =
        with_a_pack_at(dir, "stash:remove-ref", || native().drop_stash(&pair.location(), &newest, &Cancel::new()));
    result.unwrap();
    let left = git_try(dir, &["rev-parse", "--verify", "--quiet", "refs/stash"]);
    assert!(!left.ok(), "refs/stash is back at {} (git: {})", left.stdout, packing.text());
    assert_gave_way("stash", dir, &packing);
}

/// Packed after the reference was locked and before `packed-refs.lock` is taken: the packed line is seen under the lock.
#[test]
fn a_pack_just_before_the_lock_is_seen_under_it() {
    let sb = Sandbox::new("packed_race_before");
    let pair = Pair::new(&sb);
    let dir = &pair.native;
    let (result, packing) = with_a_pack_at(dir, "delete-ref:packed-lock", || {
        delete_branch(&native(), &pair.location(), "other", true, &Cancel::new())
    });
    result.unwrap();
    assert!(read(&git_dir(dir), "packed-refs").contains("refs/heads/main"), "git packed: {}", packing.text());
    assert_eq!(branch_id(dir, "other"), None);
    assert!(lock_files(dir).is_empty(), "{:?}", lock_files(dir));

    stash_change(dir, 1);
    let newest = native().stashes(&pair.location()).unwrap().remove(0);
    let (result, packing) =
        with_a_pack_at(dir, "stash:read-ref", || native().drop_stash(&pair.location(), &newest, &Cancel::new()));
    let error = result.expect_err("refs/stash is packed now");
    assert!(is_unsupported(&error) && error.to_string().contains("packed-refs"), "{error} ({})", packing.text());
    assert_eq!(native().stashes(&pair.location()).unwrap(), [newest], "the stash is untouched");
    assert!(lock_files(dir).is_empty(), "{:?}", lock_files(dir));
}

/// Somebody else holds `packed-refs.lock` and no name is packed: refused by name, nothing changed; and a lock that goes
/// within a second is waited for, as Git does.
#[test]
fn a_held_packed_refs_lock_stops_the_deletion_of_a_loose_branch() {
    let sb = Sandbox::new("packed_lock_held");
    let pair = Pair::new(&sb);
    let dir = &pair.native;
    pair.both(|d| {
        stash_change(d, 1);
        write(&git_dir(d), "packed-refs.lock", "");
    });
    let newest = native().stashes(&pair.location()).unwrap().remove(0);
    let before = (snapshot(dir), git_files(dir));
    assert!(!git_try(&pair.git, &["branch", "-D", "other"]).ok(), "Git refuses too");
    let error = delete_branch(&native(), &pair.location(), "other", true, &Cancel::new()).expect_err("locked");
    assert!(is_lock(&error) && error.to_string().contains("packed-refs.lock"), "{error}");
    let error = native().drop_stash(&pair.location(), &newest, &Cancel::new()).expect_err("locked");
    assert!(is_lock(&error) && error.to_string().contains("packed-refs.lock"), "{error}");
    assert_eq!((snapshot(dir), git_files(dir)), before, "a refusal changes nothing");

    let lock = git_dir(dir).join("packed-refs.lock");
    let writer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        std::fs::remove_file(lock).unwrap();
    });
    delete_branch(&native(), &pair.location(), "other", true, &Cancel::new()).unwrap();
    writer.join().unwrap();
    assert_eq!(branch_id(dir, "other"), None);
}
