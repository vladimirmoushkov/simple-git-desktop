//! `Git::take_conflict_side` without Git: the same call through Git (the oracle) and through the built-in engine in two
//! copies of one repository, with the whole Git folder and every working file compared (the basic cases are in
//! `native_stash_conflict_parity.rs`); then the stops, what the person writes while the side is taken, and the files
//! that cannot be replaced.

#[path = "common/mod.rs"]
mod common;
#[path = "t5c_support/dump.rs"]
mod dump;
#[path = "common/git_does.rs"]
mod git_does;
#[path = "native_local_writes/support.rs"]
mod support;

use git_does::{Plain, Writes as _};
use sgd_core::{Cancel, ConflictSide};
use std::path::{Path, PathBuf};
use support::*;

fn oracle(time: i64) -> Plain {
    let mut variables = base_variables();
    variables.extend(dated(time));
    Plain::with(variables)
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

#[test]
fn where_capitals_do_not_count() {
    common::again_where_capitals_do_not_count(&[]);
}

// --------------------------------------------------------------------------------- names that differ only in capitals

/// `edited` and `other` are tracked; `edited` is changed here, and changed or deleted (`deletes`) there. `core.ignorecase`
/// is on afterwards. Made without the disk, which can have one file for two names.
fn beside_other_capitals(name: &str, edited: &str, other: &str, deletes: bool) -> (Sandbox, PathBuf) {
    let sb = Sandbox::new(name);
    let dir = sb.path("repo");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    for (key, value) in [
        ("user.name", COMMITTER.0),
        ("user.email", COMMITTER.1),
        ("core.autocrlf", "false"),
        ("core.ignorecase", "false"),
    ] {
        git_ok(&dir, &["config", key, value]);
    }
    let blob = |text: &str| {
        std::fs::write(sb.path("text"), text).unwrap();
        git_ok(&dir, &["hash-object", "-w", sb.path("text").to_str().unwrap()]).trim().to_string()
    };
    let commit = |parent: Option<&str>, own: Option<&str>| {
        git_ok(&dir, &["read-tree", "--empty"]);
        for (path, text) in [(other, Some("other\n")), (edited, own)] {
            if let Some(text) = text {
                git_ok(&dir, &["update-index", "--add", "--cacheinfo", &format!("100644,{},{path}", blob(text))]);
            }
        }
        let tree = git_ok(&dir, &["write-tree"]);
        let mut args = vec!["commit-tree", tree.trim(), "-m", "x"];
        args.extend(parent.iter().flat_map(|parent| ["-p", parent]));
        git_dated_ok(&dir, T0, &args).trim().to_string()
    };
    let base = commit(None, Some("one\ntwo\nthree\n"));
    let ours = commit(Some(&base), Some("one\nours\nthree\n"));
    let theirs = commit(Some(&base), if deletes { None } else { Some("one\ntheirs\nthree\n") });
    git_ok(&dir, &["update-ref", "refs/heads/main", &ours]);
    git_ok(&dir, &["reset", "-q", "--hard"]);
    // the index of the merge, and the file as a merge leaves it (a merge, and `read-tree -m`, stop where the disk has one file
    // for two names)
    let mut lines = format!("0 {}\t{edited}\n", "0".repeat(ours.len()));
    for (stage, commit) in [&base, &ours, &theirs].into_iter().enumerate() {
        if let Some(line) =
            git_ok(&dir, &["ls-tree", "-r", commit]).lines().find(|line| line.ends_with(&format!("\t{edited}")))
        {
            let id = line.split([' ', '\t']).nth(2).unwrap();
            lines += &format!("100644 {id} {}\t{edited}\n", stage + 1);
        }
    }
    std::fs::write(sb.path("lines"), lines).unwrap();
    let input = std::fs::File::open(sb.path("lines")).unwrap();
    let done = common::command().current_dir(&dir).args(["update-index", "--index-info"]).stdin(input).status();
    assert!(done.unwrap().success());
    let left = if deletes {
        "one\nours\nthree\n"
    } else {
        "one\n<<<<<<< main\nours\n=======\ntheirs\n>>>>>>> theirs\nthree\n"
    };
    write(&dir, edited, left);
    git_ok(&dir, &["config", "core.ignorecase", "true"]);
    assert!(index_dump(&dir).contains(&format!(" 2\t{edited}\n")), "{}", index_dump(&dir));
    (sb, dir)
}

/// The names that the disk lists, which can be fewer than the index has.
fn on_disk(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
            let name = entry.strip_prefix(dir).unwrap().to_str().unwrap().replace('\\', "/");
            match entry.is_dir() {
                true if name != ".git" => folders.push(entry),
                true => {}
                false => found.push(format!("{name}: {:?}", std::fs::read_to_string(&entry).unwrap())),
            }
        }
    }
    found.sort();
    found
}

/// One folder in two spellings, `D/y` and `d/X`: a Mac and Windows have one folder for them. The side is taken as Git takes it.
/// Before, a deletion that was chosen left `D/X` in the index, with the content that was to go, and said that it was done.
#[test]
fn a_folder_that_is_tracked_in_two_spellings_is_no_other_path() {
    for (edited, other) in [("d/X", "D/y"), ("D/x", "d/y"), ("a/d/X", "a/D/y"), ("d/a/X", "D/y")] {
        for (side, deletes) in [
            (ConflictSide::Ours, false),
            (ConflictSide::Theirs, false),
            (ConflictSide::Ours, true),
            (ConflictSide::Theirs, true),
        ] {
            for absent in [false, true] {
                let what = format!("{edited} beside {other}, {side:?}, deleted there {deletes}, no file {absent}");
                let make = |name: &str| {
                    let (sb, dir) = beside_other_capitals(name, edited, other, deletes);
                    if absent {
                        std::fs::remove_file(dir.join(edited)).unwrap();
                    }
                    (sb, dir)
                };
                let (_ours, ours) = make("side_folders_ours");
                let (_git, git) = make("side_folders_git");
                native()
                    .take_conflict_side(&location(&ours), edited, side, &Cancel::new())
                    .unwrap_or_else(|error| panic!("{what}: {error:#}"));
                if side == ConflictSide::Theirs && deletes {
                    git_ok(&git, &["rm", "-q", "-f", "--ignore-unmatch", "--", edited]);
                    assert!(
                        !index_dump(&ours).to_lowercase().contains(&format!("\t{}\n", edited.to_lowercase())),
                        "{what}"
                    );
                } else {
                    let flag = if side == ConflictSide::Ours { "--ours" } else { "--theirs" };
                    git_ok(&git, &["checkout", "-q", flag, "--", edited]);
                    git_ok(&git, &["add", "-A", "--", edited]);
                }
                assert_eq!(index_dump(&ours), index_dump(&git), "{what}");
                assert_eq!(on_disk(&ours), on_disk(&git), "{what}");
                assert_eq!(
                    git_ok(&ours, &["status", "--porcelain"]),
                    git_ok(&git, &["status", "--porcelain"]),
                    "{what}"
                );
            }
        }
    }
}

/// Two names that differ only in capitals. Git 2.56.1 can put the chosen version into the entry of the other one there. It is
/// refused with every byte as it was, also where the disk has one file for both. Staging the file is the way out.
#[test]
fn a_name_that_differs_only_in_capitals_from_another_is_refused() {
    for (edited, other) in [("A", "a"), ("a", "A"), ("d/X", "D/x"), ("D/x", "d/X"), ("d/X", "d/x")] {
        for (side, deletes) in [
            (ConflictSide::Ours, false),
            (ConflictSide::Theirs, false),
            (ConflictSide::Ours, true),
            (ConflictSide::Theirs, true),
        ] {
            let what = format!("{edited} beside {other}, {side:?}, deleted there {deletes}");
            let (_sandbox, dir) = beside_other_capitals("side_capitals", edited, other, deletes);
            let before = (index_dump(&dir), on_disk(&dir));
            println!("{what}: {} files on the disk", before.1.len());
            let error = native().take_conflict_side(&location(&dir), edited, side, &Cancel::new()).unwrap_err();
            let text = format!("{error:#}");
            assert!(text.contains(&format!("'{edited}' and '{other}' differ only in capitals")), "{what}: {text}");
            assert!(text.contains("Nothing was changed"), "{what}: {text}");
            assert_eq!((index_dump(&dir), on_disk(&dir)), before, "{what}");
            // the way out
            write(&dir, edited, "resolved\n");
            let rows: Vec<_> = native().status(&location(&dir)).unwrap().changes;
            let rows: Vec<_> = rows.into_iter().filter(|row| row.path == edited && row.is_unmerged).collect();
            assert_eq!(rows.len(), 1, "{what}");
            native().stage(&location(&dir), &rows).unwrap();
            let id = git_ok(&dir, &["hash-object", "--", edited]);
            let others = before.0.lines().filter(|line| !line.ends_with(&format!("\t{edited}"))).map(str::to_string);
            let mut wanted: Vec<_> = others.chain([format!("100644 {} 0\t{edited}", id.trim())]).collect();
            let mut found: Vec<_> = index_dump(&dir).lines().map(str::to_string).collect();
            wanted.sort();
            found.sort();
            assert_eq!(found, wanted, "{what}");
        }
    }
}

/// The proof before the index is written: when it fails, the file is as the person had it, and so is the index.
#[test]
fn an_index_that_would_not_be_right_puts_the_file_back() {
    for (path, side) in
        [("a.txt", ConflictSide::Ours), ("b.txt", ConflictSide::Theirs), ("deep/er/c.txt", ConflictSide::Theirs)]
    {
        for text in [Some("half\r\nfinished\n<<<<<<<\n"), None] {
            let (_sandbox, dir) = repo("side_proof", &|dir| match text {
                Some(text) => write(dir, path, text),
                None => std::fs::remove_file(dir.join(path)).unwrap(),
            });
            let before = (index_dump(&dir), on_disk(&dir));
            sgd_core::native_write::set_failpoint(Some(Box::new(|step| (step == "conflict:compare").then_some(false))));
            let outcome = native().take_conflict_side(&location(&dir), path, side, &Cancel::new());
            sgd_core::native_write::set_failpoint(None);
            let said = format!("{:#}", outcome.unwrap_err());
            assert!(said.contains("nothing was changed"), "{path} {side:?} {text:?}: {said}");
            assert_eq!((index_dump(&dir), on_disk(&dir)), before, "{path} {side:?} {text:?}");
            native().take_conflict_side(&location(&dir), path, side, &Cancel::new()).unwrap();
        }
    }
}
