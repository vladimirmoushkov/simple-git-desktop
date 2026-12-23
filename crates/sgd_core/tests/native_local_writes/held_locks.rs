//! A lock that another Git program holds, met by a write that changes several things: the answer is true, and what was
//! changed before the lock was met is taken back or named.

use super::support::*;
use sgd_core::native_write::{lock_held, rename_branch, set_failpoint};
use sgd_core::{Cancel, Git};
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
