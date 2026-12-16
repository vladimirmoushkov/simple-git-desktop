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
fn folder_link(target: &str, link: &Path) -> bool {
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
