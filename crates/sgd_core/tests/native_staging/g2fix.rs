//! The findings of the second review of staging (`review-g2-staging.md`), each against Git's command route.

use crate::compare::*;
use crate::lines::request;
use crate::support::*;
use sgd_core::{DiffKind, LinePick, PickedLine};
use std::path::Path;

fn done(outcome: Outcome) {
    assert_eq!(outcome, Outcome::Done);
}

/// Makes `link` a link to the folder `target` (relative to the link's folder). False where the machine cannot.
pub fn folder_link(target: &str, link: &Path) -> bool {
    #[cfg(windows)]
    let result = std::os::windows::fs::symlink_dir(target.replace('/', "\\"), link);
    #[cfg(not(windows))]
    let result = std::os::unix::fs::symlink(target, link);
    result.is_ok()
}

/// H2: a path with a symbolic link among its folders is refused as Git refuses it, nothing staged.
#[test]
fn a_path_beyond_a_symbolic_link_is_refused() {
    let rig = Rig::based("g2_beyond");
    rig.both(|d| {
        write(d, "d/x", "1\n");
        write(d, "d/y", "2\n");
    });
    rig.commit_all("d", T0 + 700);
    let made = std::cell::Cell::new(true);
    rig.both(|d| {
        write(&d.parent().unwrap().join("outside"), "x", "outside\n");
        std::fs::remove_dir_all(d.join("d")).unwrap();
        if !folder_link("../outside", &d.join("d")) {
            made.set(false);
        }
    });
    if !made.get() {
        evidence("staging", "g2 H2: this machine cannot make a symbolic link to a folder; the case was not run");
        return;
    }
    for (what, paths) in [
        ("a tracked path below the link", vec!["d/x"]),
        ("a new path below the link", vec!["d/new"]),
        ("the link named too", vec!["d", "d/x"]),
    ] {
        match rig.stage(what, &paths) {
            Outcome::Git { code: 128, message } => {
                assert!(message.contains("is beyond a symbolic link"), "{what}: {message}")
            }
            other => panic!("{what}: {other:?}"),
        }
    }
    // the lines of such a file are not read through the link
    let mut pick = LinePick::default();
    pick.added.push(PickedLine { number: 1, text: "outside".to_string() });
    let result = outcome(rig.native.apply_lines(
        &location(&rig.pair.native),
        &request(&rig.pair.native, "d/x", DiffKind::Worktree),
        &pick,
    ));
    match result {
        Outcome::Unsupported(text) => assert!(text.contains("beyond the symbolic link"), "{text}"),
        other => panic!("{other:?}"),
    }
}

/// Windows: a junction is a folder to Git, and staging through it works as before.
#[cfg(windows)]
#[test]
fn a_path_below_a_junction_is_staged_as_git_stages_it() {
    let rig = Rig::based("g2_junction");
    rig.both(|d| {
        write(d, "d/x", "1\n");
    });
    rig.commit_all("d", T0 + 700);
    let made = std::cell::Cell::new(true);
    rig.both(|d| {
        write(&d.parent().unwrap().join("outside"), "x", "outside\n");
        std::fs::remove_dir_all(d.join("d")).unwrap();
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(d.join("d"))
            .arg(d.parent().unwrap().join("outside"))
            .output()
            .is_ok_and(|o| o.status.success());
        if !ok {
            made.set(false);
        }
    });
    if !made.get() {
        return;
    }
    done(rig.stage("a path below a junction", &["d/x"]));
}

fn commit_folder(rig: &Rig, time: i64) {
    rig.both(|d| {
        write(d, "src/app/x.txt", "x\n");
        write(d, "src/app/deep/y.txt", "y\n");
        // neighbours that sort before and after the folder's own name
        write(d, "src/app-b.txt", "b\n");
        write(d, "src/app.js", "js\n");
    });
    rig.commit_all("folder", time);
}

fn remove_folder(d: &Path) {
    std::fs::remove_dir_all(d.join("src/app")).unwrap();
}

/// H3: a folder that becomes a file takes its old entries with it, when only the new name is ticked.
#[test]
fn a_folder_that_becomes_a_file_drops_its_entries() {
    let rig = Rig::based("g2_dir_to_file");
    commit_folder(&rig, T0 + 800);
    rig.both(|d| {
        remove_folder(d);
        write(d, "src/app", "now a file\n");
    });
    done(rig.stage("only the new file", &["src/app"]));
}

/// A folder that becomes a file inside a folder the ignore rules exclude (`*/`): the file is left out, and Git still
/// stages the deletions of what stood below its name, and says which folder is ignored.
#[test]
fn the_deletions_below_a_folder_that_became_a_file_are_staged_under_an_ignore_rule() {
    let rig = Rig::based("g2_ignored_dir_to_file");
    commit_folder(&rig, T0 + 800);
    rig.both(|d| {
        write(d, ".gitignore", "*/\n");
        remove_folder(d);
        write(d, "src/app", "now a file\n");
    });
    rig.stage("only the file, which the rules leave out", &["src/app"]);
}

/// Unstage names every path that matched nothing, one line each, like `git restore --staged`.
#[test]
fn unstage_names_every_path_that_matched_nothing() {
    let rig = Rig::based("g2_unmatched");
    rig.both(|d| write(d, "kept.txt", "1\n"));
    rig.commit_all("kept", T0 + 900);
    let result = rig.unstage("two unknown names", &["nothere-1.txt", "nothere-2.txt"]);
    match result {
        Outcome::Git { code: 1, message } => {
            assert!(message.contains("nothere-1.txt") && message.contains("nothere-2.txt"), "{message}")
        }
        other => panic!("{other:?}"),
    }
}

/// H3: the same for a link in the folder's place.
#[test]
fn a_folder_that_becomes_a_link_drops_its_entries() {
    let rig = Rig::based("g2_dir_to_link");
    commit_folder(&rig, T0 + 800);
    let made = std::cell::Cell::new(true);
    rig.both(|d| {
        remove_folder(d);
        if !folder_link("../app-b.txt", &d.join("src/app")) {
            made.set(false);
        }
    });
    if !made.get() {
        evidence("staging", "g2 H3: this machine cannot make a symbolic link; the link case was not run");
        return;
    }
    done(rig.stage("only the new link", &["src/app"]));
}

/// H3: a repository where the folder was: Git does not make a pointer of a folder whose files the index tracks (it
/// stages the inner files as plain files); the engine says so and changes nothing.
#[test]
fn a_folder_that_becomes_a_repository_is_refused_by_name() {
    let rig = Rig::based("g2_dir_to_repo");
    commit_folder(&rig, T0 + 800);
    rig.both(|d| {
        remove_folder(d);
        crate::scenarios::nested_repository(d, "src/app", true);
    });
    rig.refused("a repository over tracked files", true, &["src/app"], "a repository and the index also has files");
}

/// M1: with `core.ignorecase`, a folder renamed to another case spelling: the deletions come first, so the new file
/// takes the folder's new spelling, as in Git.
#[test]
fn a_folder_renamed_in_case_gives_its_new_files_the_new_spelling() {
    let rig = Rig::based("g2_case_folder");
    rig.config("core.ignorecase", "true");
    rig.both(|d| write(d, "Lib/old.txt", "old\n"));
    rig.commit_all("Lib", T0 + 900);
    rig.both(|d| {
        std::fs::rename(d.join("Lib"), d.join("tmp-lib")).unwrap();
        std::fs::rename(d.join("tmp-lib"), d.join("lib")).unwrap();
        std::fs::remove_file(d.join("lib/old.txt")).unwrap();
        write(d, "lib/new.txt", "new\n");
    });
    done(rig.stage("stage all of the renamed folder", &["Lib/old.txt", "lib/new.txt"]));
    assert!(
        git_ok(&rig.pair.native, &["ls-files"]).contains("lib/new.txt"),
        "the new file has the folder's new spelling"
    );
}

/// M2: a skip-worktree file is missing on purpose; staging its folder, or a missing folder above it, keeps it.
#[test]
fn skip_worktree_files_are_not_staged_as_deletions() {
    let rig = Rig::based("g2_skip_stage");
    rig.both(|d| {
        write(d, "d/x.txt", "x\n");
        write(d, "d/y.txt", "y\n");
        write(d, "d/z/w.txt", "w\n");
    });
    rig.commit_all("d", T0 + 1000);
    rig.both(|d| {
        git_ok(d, &["update-index", "--skip-worktree", "d/x.txt", "d/z/w.txt"]);
        std::fs::remove_file(d.join("d/x.txt")).unwrap();
        write(d, "d/y.txt", "y edited\n");
    });
    done(rig.stage("a folder with a skip-worktree file missing", &["d"]));
    rig.both(|d| std::fs::remove_dir_all(d.join("d")).unwrap());
    let outcome = rig.stage("a missing folder above skip-worktree files", &["d"]);
    evidence("staging", format!("g2 M2: a missing folder with skip-worktree files below it: {outcome:?}"));
}

/// M3: unstaging puts HEAD's entry back and keeps the assume-unchanged and skip-worktree flags.
#[test]
fn unstaging_keeps_the_assume_unchanged_and_skip_worktree_flags() {
    let rig = Rig::based("g2_skip_unstage");
    rig.both(|d| {
        write(d, "d/x.txt", "x\n");
        write(d, "d/y.txt", "y\n");
    });
    rig.commit_all("d", T0 + 1000);
    rig.both(|d| {
        write(d, "d/x.txt", "x2\n");
        write(d, "d/y.txt", "y2\n");
        write(d, "d/new.txt", "n\n");
        git_ok(d, &["add", "d/x.txt", "d/y.txt", "d/new.txt"]);
        git_ok(d, &["update-index", "--skip-worktree", "d/x.txt", "d/new.txt"]);
        git_ok(d, &["update-index", "--assume-unchanged", "d/y.txt"]);
    });
    for (what, paths) in [
        ("a skip-worktree file in HEAD", vec!["d/x.txt"]),
        ("an assume-unchanged file", vec!["d/y.txt"]),
        ("a skip-worktree file HEAD lacks, alone", vec!["d/new.txt"]),
    ] {
        let outcome = rig.unstage(what, &paths);
        evidence("staging", format!("g2 M3: {what}: {outcome:?}"));
    }
}

/// M3, the other half: an entry that already equals HEAD keeps its flags and its stat data (Git's `update_some` leaves it
/// alone), and a skip-worktree entry like that, named alone, "did not match".
#[test]
fn unstaging_an_entry_equal_to_head_leaves_it_alone() {
    let rig = Rig::based("g2_skip_equal");
    rig.both(|d| {
        write(d, "d/x.txt", "x\n");
        write(d, "d/y.txt", "y\n");
        write(d, "z.txt", "z\n");
        write(d, "w.txt", "w\n");
    });
    rig.commit_all("d", T0 + 1000);
    rig.both(|d| {
        git_ok(d, &["update-index", "--skip-worktree", "d/x.txt"]);
        git_ok(d, &["update-index", "--assume-unchanged", "d/y.txt"]);
        write(d, "w.txt", "w2\n");
        git_ok(d, &["add", "w.txt"]);
    });
    let alone = rig.unstage("a skip-worktree entry equal to HEAD, alone", &["d/x.txt"]);
    assert!(matches!(&alone, Outcome::Git { code: 1, message } if message.contains("did not match")), "{alone:?}");
    assert_eq!(rig.unstage("an assume-unchanged entry equal to HEAD", &["d/y.txt"]), Outcome::Done);
    assert_eq!(rig.unstage("a plain entry equal to HEAD", &["z.txt"]), Outcome::Done);
    let mixed = rig.unstage("a skip-worktree entry equal to HEAD and a staged change", &["d/x.txt", "w.txt"]);
    assert!(matches!(&mixed, Outcome::Git { code: 1, .. }), "{mixed:?}");
    assert_eq!(rig.unstage("the folder holding both flags", &["d"]), Outcome::Done);
    let flags = git_ok(&rig.pair.native, &["ls-files", "-v"]);
    assert!(flags.contains("S d/x.txt") && flags.contains("h d/y.txt"), "{flags}");
}

/// L1: a path inside a submodule or another repository.
#[test]
fn paths_inside_a_submodule_or_another_repository() {
    // a committed pointer, a file inside the repository
    let rig = Rig::based("g2_in_submodule");
    rig.both(|d| crate::scenarios::nested_repository(d, "n", true));
    done(rig.stage("the pointer", &["n"]));
    rig.commit_all("pointer", T0 + 1100);
    rig.both(|d| write(&d.join("n"), "f.txt", "inner file\n"));
    let outcome = rig.stage("a file inside the submodule", &["n/f.txt"]);
    evidence("staging", format!("g2 L1: a file inside a submodule: {outcome:?}"));
    assert!(
        matches!(&outcome, Outcome::Git { code: 128, message } if message.contains("is in submodule")),
        "{outcome:?}"
    );
    // another repository the index does not know
    let rig = Rig::based("g2_in_repository");
    rig.both(|d| {
        crate::scenarios::nested_repository(d, "n", true);
        write(&d.join("n"), "f.txt", "inner file\n");
    });
    let outcome = rig.stage("a file inside an untracked repository", &["n/f.txt"]);
    evidence("staging", format!("g2 L1: a file inside another repository: {outcome:?}"));
    // a pointer in the index, nothing checked out, a stray file
    let rig = Rig::based("g2_unpopulated");
    rig.both(|d| {
        let id = git_ok(d, &["rev-parse", "HEAD"]).trim().to_string();
        git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("160000,{id},n")]);
        write(d, "n/z.txt", "stray\n");
    });
    let outcome = rig.stage("a stray file where a submodule is not checked out", &["n/z.txt"]);
    evidence("staging", format!("g2 L1: a stray file in an unpopulated submodule: {outcome:?}"));
    assert!(
        matches!(&outcome, Outcome::Git { code: 128, message } if message.contains("is in submodule")),
        "{outcome:?}"
    );
}

/// L4: with `advice.addIgnoredFile` set to true Git does not add the line that says how to turn the hint off.
#[test]
fn the_ignored_files_hint_follows_the_advice_setting() {
    for setting in [None, Some("true"), Some("false")] {
        let rig = Rig::based("g2_advice");
        rig.both(|d| {
            write(d, ".gitignore", "*.log\n");
            write(d, "x.log", "log\n");
        });
        if let Some(setting) = setting {
            rig.config("advice.addIgnoredFile", setting);
        }
        let outcome = rig.stage(&format!("an ignored file, advice {setting:?}"), &["x.log"]);
        assert!(matches!(outcome, Outcome::Git { code: 1, .. }), "{outcome:?}");
    }
}

/// L3: a Cancel that arrives while `post-index-change` runs does not undo or fail the staging: the index is written.
#[test]
fn a_cancel_during_the_post_index_change_hook_reports_success() {
    let rig = Rig::based("g2_cancel_hook");
    let dir = rig.pair.native.clone();
    crate::common::write_hook(
        dir.join(".git/hooks/post-index-change"),
        "#!/bin/sh\ntouch .git/hook-started\nsleep 3\n",
    )
    .unwrap();
    write(&dir, "n.txt", "new\n");
    let cancel = sgd_core::Cancel::new();
    let watcher = {
        let cancel = cancel.clone();
        let marker = dir.join(".git/hook-started");
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            while !marker.exists() && started.elapsed() < std::time::Duration::from_secs(60) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
            cancel.cancel();
        })
    };
    let result = rig.native.stage_cancellable(&location(&dir), &[plain("n.txt")], &cancel);
    watcher.join().unwrap();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(git_ok(&dir, &["status", "--porcelain", "--", "n.txt"]).trim_end(), "A  n.txt");
}
