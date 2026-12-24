//! A lock that another Git program holds, met by a write that changes several things: the answer is true, and what was
//! changed before the lock was met is taken back or named.

use super::support::*;
use sgd_core::native_write::{lock_held, rename_branch, set_failpoint};
use sgd_core::{Cancel, CherryPickOptions, Git};
use std::path::Path;

fn rename(git: &Git, pair: &Pair) -> anyhow::Result<()> {
    rename_branch(git, &pair.location(), "main", "renamed", &Cancel::new())
}

fn to_rename(name: &str, packed: bool) -> (Sandbox, Pair) {
    let sb = Sandbox::new(name);
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "branch.main.note", "kept"]);
        if packed {
            git_ok(d, &["pack-refs", "--all"]);
        }
    });
    (sb, pair)
}

/// Runs `write` while another program takes `lock` once the merged files are written.
pub fn held_after_the_files<T>(d: &Path, lock: &str, write: impl FnOnce() -> T) -> T {
    let (folder, lock) = (d.to_path_buf(), lock.to_string());
    set_failpoint(Some(Box::new(move |step| {
        if step == "merge:index-saved" {
            hold(&folder, &lock);
        }
        None
    })));
    let done = write();
    set_failpoint(None);
    done
}

fn hold(d: &Path, lock: &str) -> std::path::PathBuf {
    let lock = git_dir(d).join(lock);
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    std::fs::write(&lock, "").unwrap();
    lock
}

/// Git changes nothing either.
#[test]
fn a_rename_that_meets_a_lock_changes_nothing() {
    let mut wrong = Vec::new();
    for packed in [false, true] {
        for lock in ["refs/heads/main.lock", "packed-refs.lock", "refs/heads/renamed.lock", "HEAD.lock", "config.lock"]
        {
            let (_sb, pair) = to_rename(&format!("held_rename_{}_{packed}", lock.replace('/', "_")), packed);
            let label = format!("{lock}, packed {packed}");
            let before = snapshot(&pair.native);
            let held = hold(&pair.native, lock);
            match rename(&native(), &pair) {
                Ok(()) => wrong.push(format!("{label}: renamed")),
                Err(error) => {
                    if lock_held(&error).is_none_or(|held| held.lock != lock) {
                        wrong.push(format!("{label}: the lock is not named: {error:#}"));
                    }
                    if snapshot(&pair.native) != before {
                        wrong.push(format!("{label}: something changed: {error:#}"));
                    }
                }
            }
            std::fs::remove_file(held).unwrap();
            if let Err(error) = rename(&native(), &pair) {
                wrong.push(format!("{label}: it cannot be done again: {error:#}"));
                continue;
            }
            git_ok(&pair.git, &["branch", "-m", "main", "renamed"]);
            assert_same(&label, &pair);
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The lock appears when the new name and the settings are written already: they are taken back.
#[test]
fn a_rename_whose_old_name_stays_is_taken_back() {
    for lock in [None, Some("refs/heads/main.lock"), Some("packed-refs.lock")] {
        let (_sb, pair) = to_rename(&format!("held_rename_late_{}", lock.is_some()), false);
        let d = &pair.native;
        let before = snapshot(d);
        let folder = d.clone();
        set_failpoint(Some(Box::new(move |step| {
            if step != "rename:old-ref" {
                return None;
            }
            match lock {
                Some(lock) => {
                    hold(&folder, lock);
                    None
                }
                None => Some(false),
            }
        })));
        let outcome = rename(&native(), &pair);
        set_failpoint(None);
        let error = format!("{:#}", outcome.expect_err("the old name cannot be removed"));
        if lock == Some("packed-refs.lock") {
            // the new name needs that lock to go again: it stays, and is named
            assert!(!error.contains("nothing was changed"), "{error}");
            assert!(error.contains("'renamed'") && error.contains("'main' is still there"), "{error}");
            assert_eq!(branch_id(d, "main"), branch_id(d, "renamed"));
            assert!(read(&git_dir(d), "config").contains("[branch \"main\"]"));
            continue;
        }
        if let Some(lock) = lock {
            std::fs::remove_file(git_dir(d).join(lock)).unwrap();
        }
        assert_eq!(snapshot(d), before, "{lock:?}: {error}");
        assert!(error.to_lowercase().contains("nothing was changed"), "{lock:?}: {error}");
        rename(&native(), &pair).unwrap();
    }
}

/// `side` leaves `main`'s first commit: it changes `a.txt`, which `main` changes too when `conflict`, and adds a file.
fn with_side(name: &str, conflict: bool) -> (Sandbox, Pair) {
    let sb = Sandbox::new(name);
    let pair = Pair::new(&sb);
    let d = &pair.native;
    git_ok(d, &["switch", "-qc", "side", "main~1"]);
    for (file, message) in [("a.txt", "side one"), ("n.txt", "side two")] {
        write(d, file, "side\n");
        git_ok(d, &["add", "-A"]);
        git_ok(d, &["commit", "-qm", message]);
    }
    git_ok(d, &["switch", "-q", "main"]);
    if conflict {
        write(d, "a.txt", "main\n");
        git_ok(d, &["commit", "-qam", "main"]);
    }
    (sb, pair)
}

/// The files that record a merge or a cherry-pick are written last. Another program's lock of one of them is found before
/// the first file is touched, so "nothing was changed" is true, and the same write goes through when the lock is gone.
#[test]
fn a_lock_of_what_records_a_merge_or_a_pick_is_met_before_anything_changes() {
    let cancel = Cancel::new();
    let options = CherryPickOptions::default();
    let staged_only = CherryPickOptions { no_commit: true, ..Default::default() };
    let mut wrong = Vec::new();
    let cases = [
        ("merge", true, "MERGE_HEAD.lock"),
        ("merge", true, "MERGE_MSG.lock"),
        ("merge", true, "ORIG_HEAD.lock"),
        ("merge", true, "AUTO_MERGE.lock"),
        ("pick", false, "CHERRY_PICK_HEAD.lock"),
        ("picks", false, "CHERRY_PICK_HEAD.lock"),
        ("pick", true, "CHERRY_PICK_HEAD.lock"),
        ("pick", true, "AUTO_MERGE.lock"),
        ("staged pick", false, "MERGE_MSG.lock"),
        ("staged pick", true, "AUTO_MERGE.lock"),
        ("abort a merge", true, "ORIG_HEAD.lock"),
        ("abort a pick", true, "ORIG_HEAD.lock"),
        ("skip", true, "ORIG_HEAD.lock"),
    ];
    for (number, (what, conflict, lock)) in cases.into_iter().enumerate() {
        let (_sb, pair) = with_side(&format!("held_record_{number}"), conflict);
        let (d, git, at) = (&pair.native, native(), pair.location());
        match what {
            "abort a merge" => drop(git_try(d, &["merge", "-q", "side"])),
            "abort a pick" => drop(git_try(d, &["cherry-pick", "side~1"])),
            "skip" => drop(git_try(d, &["cherry-pick", "side~1", "side"])),
            _ => {}
        }
        let act = || -> anyhow::Result<()> {
            let id = |name: &str| git_ok(d, &["rev-parse", name]).trim().to_string();
            match what {
                "merge" => git.merge_branch(&at, "main", &id("main"), "side", None, &cancel),
                "pick" => git.cherry_pick(&at, &[id("side~1")], &options, None, &cancel).map(|_| ()),
                "staged pick" => git.cherry_pick(&at, &[id("side~1")], &staged_only, None, &cancel).map(|_| ()),
                "picks" => git.cherry_pick(&at, &[id("side~1"), id("side")], &options, None, &cancel).map(|_| ()),
                "abort a merge" => {
                    let lost = git.count_lost_with_merge(&at)?;
                    git.abort_merge(&at, &lost, None, &cancel).map(|_| ())
                }
                "abort a pick" => git.abort_cherry_pick(&at, None, &cancel),
                "skip" => git.skip_cherry_pick(&at, None, &cancel).map(|_| ()),
                other => panic!("{other}"),
            }
        };
        let label = format!("{what}, conflict {conflict}, {lock}");
        // (a merge writes ORIG_HEAD before it looks at the files, as Git does)
        let files = || git_files(d).into_iter().filter(|name| name != "ORIG_HEAD").collect::<Vec<_>>();
        let state = || format!("{}{:?}", snapshot(d), files());
        let held = hold(d, lock);
        let before = state();
        match act() {
            Ok(()) => wrong.push(format!("{label}: done")),
            Err(error) => {
                if lock_held(&error).is_none_or(|found| found.lock != lock) {
                    wrong.push(format!("{label}: the lock is not named: {error:#}"));
                }
                if state() != before {
                    wrong.push(format!("{label}: something changed: {error:#}"));
                }
            }
        }
        std::fs::remove_file(held).unwrap();
        // (a merge that conflicts is an answer too)
        match act() {
            Err(error) if !error.to_string().contains("CONFLICT") => {
                wrong.push(format!("{label}: it cannot be done again: {error:#}"));
            }
            _ => {}
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}
