//! `drop_stash` without Git against `git stash drop`: refs/stash and its reflog, byte for byte but for times, after
//! every drop of every position of the list, the last entry included; a list that changed meanwhile is refused and
//! nothing is touched.

#[path = "common/mod.rs"]
mod common;
#[path = "t5c_support/dump.rs"]
mod dump;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, STASH_LIST_CHANGED, StashEntry};
use std::path::{Path, PathBuf};
use support::*;

struct Sides {
    _sb: Sandbox,
    git: PathBuf,
    native: PathBuf,
    git_root: PathBuf,
    native_root: PathBuf,
}

fn recipe(dir: &Path, stashes: usize) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    write(dir, "a.txt", "a\n");
    write(dir, "b.txt", "b\n");
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
    for n in 0..stashes {
        write(dir, "a.txt", &format!("a change {n}\n"));
        if n % 2 == 1 {
            write(dir, &format!("new{n}.txt"), "untracked\n");
            git_dated_ok(
                dir,
                T0 + 60 * (n as i64 + 1),
                &["stash", "push", "-q", "--include-untracked", "-m", &format!("stash number {n}")],
            );
        } else {
            git_dated_ok(dir, T0 + 60 * (n as i64 + 1), &["stash", "push", "-q", "-m", &format!("stash number {n}")]);
        }
    }
}

fn sides(name: &str, stashes: usize) -> Sides {
    let sb = Sandbox::new(name);
    let (git_root, native_root) = (sb.path("git"), sb.path("native"));
    let (git, native) = (git_root.join("repo"), native_root.join("repo"));
    recipe(&git, stashes);
    recipe(&native, stashes);
    Sides { _sb: sb, git, native, git_root, native_root }
}

fn entries(side: &Sides) -> Vec<StashEntry> {
    native().stashes(&location(&side.native)).unwrap()
}

fn same_state(side: &Sides, context: &str) {
    let (g, n) = (dump::dump(&side.git, &side.git_root), dump::dump(&side.native, &side.native_root));
    if g != n {
        let g_lines: Vec<&str> = g.lines().collect();
        let n_lines: Vec<&str> = n.lines().collect();
        let first =
            g_lines.iter().zip(n_lines.iter()).position(|(a, b)| a != b).unwrap_or(g_lines.len().min(n_lines.len()));
        let from = first.saturating_sub(3);
        panic!(
            "the folders differ {context}\n--- git (from line {from})\n{}\n--- native\n{}",
            g_lines[from..(first + 10).min(g_lines.len())].join("\n"),
            n_lines[from..(first + 10).min(n_lines.len())].join("\n")
        );
    }
}

fn drop_both(side: &Sides, position: usize) {
    let list = entries(side);
    let entry = list[position].clone();
    let out = git_try(&side.git, &["stash", "drop", "--quiet", &format!("stash@{{{position}}}")]);
    assert!(out.ok(), "{}", out.text());
    native().drop_stash(&location(&side.native), &entry, &Cancel::new()).unwrap_or_else(|e| panic!("{e:#}"));
    same_state(side, &format!("after dropping stash@{{{position}}}"));
    // the list Git reports is the list the app reports
    let after: Vec<String> =
        git_ok(&side.native, &["stash", "list", "--format=%H"]).lines().map(str::to_string).collect();
    let ids: Vec<String> = entries(side).into_iter().map(|e| e.id).collect();
    assert_eq!(ids, after);
}

#[test]
fn every_position_of_the_list_is_dropped_as_git_drops_it() {
    for position in 0..4 {
        let s = sides(&format!("stash_drop_{position}"), 4);
        drop_both(&s, position);
    }
}

#[test]
fn the_list_is_emptied_entry_by_entry_in_every_order() {
    let orders: [&[usize]; 5] = [&[0, 0, 0], &[2, 1, 0], &[1, 0, 0], &[2, 0, 0], &[1, 1, 0]];
    for (n, order) in orders.iter().enumerate() {
        let s = sides(&format!("stash_order_{n}"), 3);
        for position in *order {
            drop_both(&s, *position);
        }
        assert!(entries(&s).is_empty());
        assert!(!git_dir(&s.native).join("refs").join("stash").exists(), "refs/stash is left after the last drop");
    }
}

#[test]
fn a_list_that_changed_is_refused_and_nothing_is_touched() {
    let s = sides("stash_stale", 3);
    let list = entries(&s);
    // another program drops the middle entry first
    git_ok(&s.native, &["stash", "drop", "--quiet", "stash@{1}"]);
    git_ok(&s.git, &["stash", "drop", "--quiet", "stash@{1}"]);
    let before = dump::dump(&s.native, &s.native_root);
    let error = native().drop_stash(&location(&s.native), &list[1], &Cancel::new()).unwrap_err();
    assert!(format!("{error:#}").contains(STASH_LIST_CHANGED), "{error:#}");
    // the entry that moved from position 2 to 1 is not what the caller named at 2
    let error = native().drop_stash(&location(&s.native), &list[2], &Cancel::new()).unwrap_err();
    assert!(format!("{error:#}").contains(STASH_LIST_CHANGED), "{error:#}");
    assert_eq!(before, dump::dump(&s.native, &s.native_root));
    same_state(&s, "after the refused drops");
    // the entry that is still where it was goes
    let entry = list[0].clone();
    git_ok(&s.git, &["stash", "drop", "--quiet", "stash@{0}"]);
    native().drop_stash(&location(&s.native), &entry, &Cancel::new()).unwrap();
    same_state(&s, "after the drop of the first");
}

#[test]
fn a_lock_somebody_else_holds_is_reported_and_left_alone() {
    let s = sides("stash_lock", 2);
    let lock = git_dir(&s.native).join("refs").join("stash.lock");
    std::fs::write(&lock, "").unwrap();
    let before = dump::dump(&s.native, &s.native_root);
    let entry = entries(&s)[0].clone();
    let error = native().drop_stash(&location(&s.native), &entry, &Cancel::new()).unwrap_err();
    assert!(sgd_core::native_write::lock_held(&error).is_some(), "{error:#}");
    assert!(lock.exists(), "the other program's lock was removed");
    assert_eq!(before, dump::dump(&s.native, &s.native_root));
}

#[test]
fn a_stash_in_packed_refs_or_a_reference_transaction_hook_is_refused_by_name() {
    let s = sides("stash_refused", 2);
    git_ok(&s.native, &["pack-refs", "--all"]);
    let entry = entries(&s)[0].clone();
    let before = dump::dump(&s.native, &s.native_root);
    let error = native().drop_stash(&location(&s.native), &entry, &Cancel::new()).unwrap_err();
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
    assert_eq!(before, dump::dump(&s.native, &s.native_root));
    let hooks = git_dir(&s.native).join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    crate::common::write_hook(hooks.join("reference-transaction"), "#!/bin/sh\nexit 0\n").unwrap();
    let s2 = sides("stash_refused_hook", 2);
    let hooks = git_dir(&s2.native).join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    crate::common::write_hook(hooks.join("reference-transaction"), "#!/bin/sh\nexit 0\n").unwrap();
    let entry = entries(&s2)[0].clone();
    let error = native().drop_stash(&location(&s2.native), &entry, &Cancel::new()).unwrap_err();
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
}
