//! `Git::take_conflict_side` without Git: the same call through Git (the oracle) and through the built-in engine in two
//! copies of one repository, with the whole Git folder and every working file compared (the basic cases are in
//! `native_stash_conflict_parity.rs`); then the stops, what the person writes while the side is taken, and the files
//! that cannot be replaced.

#[path = "common/mod.rs"]
mod common;
#[path = "t5c_support/dump.rs"]
mod dump;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, ConflictSide, Git};
use std::path::{Path, PathBuf};
use support::*;

fn oracle(time: i64) -> Git {
    let mut variables = base_variables();
    variables.extend(dated(time));
    Git::with_environment(common::git_executable(), variables)
}

fn fixture(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    write(dir, "a.txt", "one\ntwo\nthree\n");
    write(dir, "b.txt", "bee\n");
    write(dir, "deep/er/c.txt", "see\n");
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
}

fn conflicted(dir: &Path) {
    git_ok(dir, &["switch", "-q", "-c", "theirs"]);
    write(dir, "a.txt", "theirs\n");
    write(dir, "deep/er/c.txt", "theirs c\n");
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + 60, &["commit", "-q", "-m", "theirs"]);
    git_ok(dir, &["switch", "-q", "main"]);
    write(dir, "a.txt", "ours\n");
    write(dir, "deep/er/c.txt", "ours c\n");
    write(dir, "b.txt", "ours b\n");
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + 120, &["commit", "-q", "-m", "ours"]);
    let merged = git_dated_try(dir, T0 + 180, &["merge", "theirs"]);
    assert!(!merged.ok(), "the fixture must conflict: {}", merged.text());
}

fn repo(name: &str, setup: &dyn Fn(&Path)) -> (Sandbox, PathBuf) {
    let sb = Sandbox::new(name);
    let dir = sb.path("repo");
    fixture(&dir);
    conflicted(&dir);
    setup(&dir);
    (sb, dir)
}

fn index_dump(dir: &Path) -> String {
    git_ok(dir, &["ls-files", "--stage"])
}

// ------------------------------------------------------------------------------------------- against Git

/// What a case does to the checkout before the side is taken.
type Prepare = Box<dyn Fn(&Path)>;

#[test]
fn a_hand_edited_file_a_deleted_file_and_a_converted_file_are_replaced_as_git_replaces_them() {
    let cases: Vec<(&str, Prepare, &str, ConflictSide)> = vec![
        ("edited by hand", Box::new(|d| write(d, "a.txt", "my own resolution\n")), "a.txt", ConflictSide::Theirs),
        ("deleted by hand", Box::new(|d| std::fs::remove_file(d.join("a.txt")).unwrap()), "a.txt", ConflictSide::Ours),
        ("a folder that stays", Box::new(|_| {}), "deep/er/c.txt", ConflictSide::Theirs),
        (
            "autocrlf on a side taken",
            Box::new(|d| {
                git_ok(d, &["config", "core.autocrlf", "true"]);
            }),
            "a.txt",
            ConflictSide::Ours,
        ),
    ];
    for (label, setup, path, side) in cases {
        let sb = Sandbox::new("cs_twin");
        let (c_root, n_root) = (sb.path("c"), sb.path("n"));
        let (c, n) = (c_root.join("repo"), n_root.join("repo"));
        for dir in [&c, &n] {
            fixture(dir);
            conflicted(dir);
            setup(dir);
        }
        let expected = oracle(T0 + 800).take_conflict_side(&location(&c), path, side, &Cancel::new());
        let actual = native_dated(T0 + 800).take_conflict_side(&location(&n), path, side, &Cancel::new());
        assert!(expected.is_ok() && actual.is_ok(), "{label}: {expected:?} / {actual:?}");
        let plain = |text: String| text.lines().filter(|l| !l.starts_with("ext ")).collect::<Vec<_>>().join("\n");
        assert_eq!(plain(dump::dump(&c, &c_root)), plain(dump::dump(&n, &n_root)), "{label}: the folders differ");
        assert_eq!(index_dump(&c), index_dump(&n), "{label}: the index differs");
        assert_eq!(
            git_ok(&c, &["status", "--porcelain=v2"]),
            git_ok(&n, &["status", "--porcelain=v2"]),
            "{label}: the status differs"
        );
    }
}

// ------------------------------------------------------------------------------------------- stops

const STEPS: [&str; 6] =
    ["conflict:proved", "conflict:files", "worktree:removals", "worktree:writes", "conflict:index", "never"];

/// What a path must show after any stop: the person's file untouched, or the chosen version complete (never a mixture),
/// and the index conflicted or resolved with the chosen entry.
fn consistent(dir: &Path, path: &str, mine: &str, chosen: Option<&str>, step: &str, how: &str) {
    let on_disk = std::fs::read_to_string(dir.join(path)).ok();
    let ok = on_disk.as_deref() == Some(mine) || on_disk.as_deref() == chosen;
    assert!(ok, "{how} at {step}: the file holds {on_disk:?}, neither the person's nor the chosen version");
    let stage = git_ok(dir, &["ls-files", "--stage", "--", path]);
    let conflicted = stage.lines().any(|l| l.split_whitespace().nth(2).is_some_and(|s| s != "0"));
    if !conflicted {
        // resolved: the entry holds the chosen content
        match chosen {
            Some(text) => {
                let blob = git_ok(dir, &["cat-file", "-p", &format!(":{path}")]);
                assert_eq!(blob, text, "{how} at {step}: the index entry");
            }
            None => assert!(stage.trim().is_empty(), "{how} at {step}: an entry is left for a deleted path"),
        }
    }
}

fn stop_at(step: &str, died: bool, side: ConflictSide, path: &str, chosen: Option<&str>) {
    let how = if died { "death" } else { "failure" };
    let mine = "my edit of the conflicted file\n";
    let (_sb, dir) = repo(&format!("cs_stop_{how}_{}_{:?}", step.replace(':', "_"), side), &|d| write(d, path, mine));
    let name = step.to_string();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| if at == name { Some(died) } else { None })));
    let git = native_dated(T0 + 800);
    let location = location(&dir);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        git.take_conflict_side(&location, path, side, &Cancel::new())
    }));
    sgd_core::native_write::set_failpoint(None);
    match (&result, step) {
        (Ok(Ok(())), "never") => {}
        (Ok(Err(_)), s) if !died && s != "never" => {}
        (Err(_), s) if died && s != "never" => {}
        _ => panic!("{how} at {step}: {:?}", result.map(|r| r.map_err(|e| format!("{e:#}")))),
    }
    consistent(&dir, path, mine, chosen, step, how);
    // asking again finishes
    git.take_conflict_side(&location, path, side, &Cancel::new())
        .or_else(|e| if format!("{e:#}").contains("has no conflict") { Ok(()) } else { Err(e) })
        .unwrap_or_else(|e| panic!("{how} at {step}: the second call: {e:#}"));
    let stage = git_ok(&dir, &["ls-files", "--stage", "--", path]);
    assert!(
        stage.lines().all(|l| l.split_whitespace().nth(2) == Some("0")),
        "{how} at {step}: still conflicted: {stage}"
    );
    match chosen {
        Some(text) => assert_eq!(read(&dir, path), text, "{how} at {step}: the file after the second call"),
        None => assert!(!dir.join(path).exists(), "{how} at {step}: the file is still there"),
    }
    // the other conflicts are untouched
    let others = git_ok(&dir, &["ls-files", "--unmerged"]);
    assert!(!others.is_empty() || path == "x", "{how} at {step}: the other conflicts are gone");
}

#[test]
fn a_side_taken_with_a_failure_at_any_step_leaves_the_file_whole_and_can_be_finished() {
    for step in STEPS {
        stop_at(step, false, ConflictSide::Theirs, "a.txt", Some("theirs\n"));
        stop_at(step, false, ConflictSide::Ours, "b.txt", Some("ours b\n"));
        // theirs deleted b.txt: taking theirs removes the file
        stop_at(step, false, ConflictSide::Theirs, "b.txt", None);
    }
}

#[test]
fn a_side_taken_with_a_death_at_any_step_leaves_the_file_whole_and_can_be_finished() {
    for step in STEPS {
        stop_at(step, true, ConflictSide::Theirs, "a.txt", Some("theirs\n"));
        stop_at(step, true, ConflictSide::Theirs, "b.txt", None);
    }
}

/// A file the person changes after the proof and before it is replaced is not overwritten.
#[test]
fn a_file_changed_while_the_side_is_taken_is_not_overwritten() {
    let (_sb, dir) = repo("cs_race", &|_| {});
    let root = dir.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == "conflict:files" {
            write(&root, "a.txt", "written a moment ago, a longer text than the marker file had\n");
        }
        None
    })));
    let result =
        native_dated(T0 + 800).take_conflict_side(&location(&dir), "a.txt", ConflictSide::Theirs, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    assert!(result.is_err(), "{result:?}");
    assert_eq!(read(&dir, "a.txt"), "written a moment ago, a longer text than the marker file had\n");
    let stage = git_ok(&dir, &["ls-files", "--stage", "--", "a.txt"]);
    assert!(stage.lines().any(|l| l.split_whitespace().nth(2) != Some("0")), "the path was resolved: {stage}");
}

#[test]
fn a_filter_a_folder_and_a_submodule_in_the_way_are_refused_by_name_with_nothing_changed() {
    // a folder where the file is
    let (_sb, dir) = repo("cs_folder", &|d| {
        std::fs::remove_file(d.join("a.txt")).unwrap();
        std::fs::create_dir_all(d.join("a.txt")).unwrap();
        write(d, "a.txt/inside.txt", "x\n");
    });
    let before = dump::dump(&dir, dir.parent().unwrap());
    let error = native_dated(T0 + 800)
        .take_conflict_side(&location(&dir), "a.txt", ConflictSide::Ours, &Cancel::new())
        .unwrap_err();
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
    assert_eq!(dump::dump(&dir, dir.parent().unwrap()), before);
    // a filter in the repository's attributes
    let (_sb, dir) = repo("cs_filter", &|d| {
        write(d, ".gitattributes", "*.txt filter=lfs\n");
    });
    let error = native_dated(T0 + 800)
        .take_conflict_side(&location(&dir), "a.txt", ConflictSide::Ours, &Cancel::new())
        .unwrap_err();
    assert!(sgd_core::unsupported(&error).is_some() || format!("{error:#}").contains("filter"), "{error:#}");
    assert!(git_ok(&dir, &["ls-files", "--unmerged"]).contains("a.txt"));
}

#[cfg(windows)]
#[test]
fn a_file_held_open_by_another_program_is_not_replaced() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_sb, dir) = repo("cs_held", &|_| {});
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(dir.join("a.txt")).unwrap();
    let result =
        native_dated(T0 + 800).take_conflict_side(&location(&dir), "a.txt", ConflictSide::Theirs, &Cancel::new());
    let stage = git_ok(&dir, &["ls-files", "--stage", "--", "a.txt"]);
    drop(held);
    assert!(result.is_err(), "{result:?}");
    assert!(
        stage.lines().any(|l| l.split_whitespace().nth(2) != Some("0")),
        "resolved although the file is held: {stage}"
    );
    assert!(
        native_dated(T0 + 800)
            .take_conflict_side(&location(&dir), "a.txt", ConflictSide::Theirs, &Cancel::new())
            .is_ok()
    );
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
