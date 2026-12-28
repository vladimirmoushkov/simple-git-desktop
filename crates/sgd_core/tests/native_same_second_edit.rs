//! An edit that keeps a file's size and its modification time, made within the second of the change time that the index has.
//! Whole seconds do not tell it, and Git, which compares those, takes the file for unchanged and replaces it. Every move of
//! ours that replaces or removes files keeps the edit: it stops, or (a stash) has it saved.
//!
//! The guard reads a file whose change time is not its modification time; for Windows, where these tests do not run,
//! `a_file_whose_modification_time_was_set_back_is_read` in worktree_guard.rs shows it.
#![cfg(unix)]

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use anyhow::Result;

use sgd_core::{Cancel, CherryPickOptions, ConflictSide, Git};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use support::*;

/// The size of every version of `f.txt`.
const EDIT: &str = "edit\n";

struct Move {
    name: &'static str,
    /// Makes the repository ready for the move, and says where the file is that is edited then, and what it holds.
    prepare: fn(&Path) -> (PathBuf, &'static str),
    ours: fn(&Git, &Path) -> Result<()>,
    git: fn(&Path) -> Out,
    /// Whether Git keeps the edit.
    git_keeps: bool,
}

fn commit(d: &Path, time: i64, text: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + time, &["commit", "-q", "-m", text]);
}

/// `main` with f.txt "main", `other` one commit further with "othr".
fn two_branches(d: &Path) -> (PathBuf, &'static str) {
    git_ok(d, &["init", "-q", "--initial-branch=main"]);
    for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
        git_ok(d, &["config", key, value]);
    }
    write(d, "f.txt", "main\n");
    write(d, "g.txt", "g\n");
    commit(d, 0, "one");
    git_ok(d, &["switch", "-q", "-c", "other"]);
    write(d, "f.txt", "othr\n");
    commit(d, 60, "other");
    git_ok(d, &["switch", "-q", "main"]);
    (d.join("f.txt"), "main\n")
}

/// The same, and `main` has a commit of its own.
fn apart(d: &Path) -> (PathBuf, &'static str) {
    let file = two_branches(d);
    write(d, "g.txt", "g of main\n");
    commit(d, 120, "main");
    file
}

/// A merge or cherry-pick that stopped: f.txt was taken from `other`, g.txt is in conflict.
fn stopped(d: &Path, how: &[&str]) -> (PathBuf, &'static str) {
    apart(d);
    git_ok(d, &["switch", "-q", "other"]);
    write(d, "g.txt", "g of other\n");
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 180, &["commit", "-q", "--amend", "-m", "other"]);
    git_ok(d, &["switch", "-q", "main"]);
    assert!(!git_try(d, how).ok(), "fixture: {how:?} stops");
    (d.join("f.txt"), "othr\n")
}

fn stashed(d: &Path) -> (PathBuf, &'static str) {
    let file = two_branches(d);
    write(d, "f.txt", "stsh\n");
    git_ok(d, &["stash", "push", "-q"]);
    file
}

/// The upstream repository with a commit more, beside the clone `d`.
fn behind(d: &Path) -> (PathBuf, &'static str) {
    let up = d.with_extension("up");
    std::fs::create_dir_all(&up).unwrap();
    two_branches(&up);
    git_ok(&up, &["clone", "-q", "-c", "core.autocrlf=false", up.to_str().unwrap(), d.to_str().unwrap()]);
    git_ok(&up, &["merge", "-q", "--ff-only", "other"]);
    (d.join("f.txt"), "main\n")
}

/// A linked worktree beside `d`.
fn linked(d: &Path) -> (PathBuf, &'static str) {
    two_branches(d);
    let place = d.with_extension("linked");
    git_ok(d, &["worktree", "add", "-q", "-b", "third", place.to_str().unwrap()]);
    (place.join("f.txt"), "main\n")
}

/// A submodule that is one commit ahead of what `d` records.
fn submodule(d: &Path) -> (PathBuf, &'static str) {
    let up = d.with_extension("up");
    std::fs::create_dir_all(&up).unwrap();
    two_branches(&up);
    two_branches(d);
    git_ok(d, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", up.to_str().unwrap(), "sub"]);
    commit(d, 200, "submodule");
    git_ok(&d.join("sub"), &["checkout", "-q", "--detach", "origin/other"]);
    (d.join("sub/f.txt"), "othr\n")
}

const MOVES: &[Move] = &[
    Move {
        name: "switch",
        prepare: two_branches,
        ours: |git, d| sgd_core::native_write::switch_branch(git, &location(d), "other", &Cancel::new()),
        git: |d| git_try(d, &["switch", "-q", "other"]),
        git_keeps: false,
    },
    Move {
        name: "fast-forward",
        prepare: two_branches,
        ours: merge,
        git: |d| git_try(d, &["merge", "-q", "other"]),
        git_keeps: false,
    },
    Move {
        name: "merge",
        prepare: apart,
        ours: merge,
        git: |d| git_try(d, &["merge", "-q", "--no-edit", "other"]),
        git_keeps: false,
    },
    Move {
        name: "pull",
        prepare: behind,
        ours: pull,
        git: |d| git_try(d, &["pull", "-q", "--ff-only"]),
        git_keeps: false,
    },
    Move {
        name: "cherry-pick",
        prepare: apart,
        ours: |git, d| {
            let other = branch_id(d, "other").unwrap();
            git.cherry_pick(&location(d), &[other], &CherryPickOptions::default(), None, &Cancel::new()).map(drop)
        },
        git: |d| git_try(d, &["cherry-pick", "other"]),
        git_keeps: false,
    },
    Move {
        name: "abort a merge",
        prepare: |d| stopped(d, &["merge", "-q", "--no-edit", "other"]),
        ours: |git, d| git.abort_merge(&location(d), &["g.txt".to_string()], None, &Cancel::new()).map(drop),
        git: |d| git_try(d, &["merge", "--abort"]),
        git_keeps: false,
    },
    Move {
        name: "abort a cherry-pick",
        prepare: |d| stopped(d, &["cherry-pick", "other"]),
        ours: |git, d| git.abort_cherry_pick(&location(d), None, &Cancel::new()),
        git: |d| git_try(d, &["cherry-pick", "--abort"]),
        git_keeps: false,
    },
    Move {
        name: "stash",
        prepare: |d| {
            let file = two_branches(d);
            write(d, "g.txt", "a change that shows\n");
            file
        },
        ours: |git, d| git.stash(&location(d), None, false, &Cancel::new()).map(drop),
        git: |d| git_try(d, &["stash", "push", "-q"]),
        git_keeps: true, // (it leaves the file alone, and out of the stash)
    },
    Move {
        name: "apply a stash",
        prepare: stashed,
        ours: |git, d| apply_stash(git, d, false),
        git: |d| git_try(d, &["stash", "apply", "-q"]),
        git_keeps: false,
    },
    Move {
        name: "pop a stash",
        prepare: stashed,
        ours: |git, d| apply_stash(git, d, true),
        git: |d| git_try(d, &["stash", "pop", "-q"]),
        git_keeps: false,
    },
    Move {
        name: "remove a worktree",
        prepare: linked,
        ours: |git, d| {
            let worktrees = git.worktrees(&location(d)).unwrap();
            let third = worktrees.iter().find(|worktree| worktree.branch.as_deref() == Some("third")).unwrap();
            git.remove_worktree(&location(d), third)
        },
        git: |d| git_try(d, &["worktree", "remove", d.with_extension("linked").to_str().unwrap()]),
        git_keeps: false,
    },
    Move {
        name: "update a submodule",
        prepare: submodule,
        ours: |git, d| {
            git.check_out_recorded_submodules(&location(d), &["sub".to_string()], None, &Cancel::new()).map(|_| ())
        },
        git: |d| git_try(d, &["submodule", "update", "-q", "--", "sub"]),
        git_keeps: false,
    },
];

fn merge(git: &Git, d: &Path) -> Result<()> {
    sgd_core::native_write::merge_branch(git, &location(d), "main", &head_id(d), "other", None, &Cancel::new())
}

fn pull(git: &Git, d: &Path) -> Result<()> {
    git.pull_with_progress(&location(d), None, &Cancel::new(), None)
}

fn apply_stash(git: &Git, d: &Path, pop: bool) -> Result<()> {
    let stash = git.stashes(&location(d)).unwrap().remove(0);
    git.apply_stash(&location(d), &stash, pop, &Cancel::new()).map(drop)
}

/// The repository, ready, with the edit in the file.
fn edited(
    sandbox: &Sandbox,
    name: &str,
    prepare: impl Fn(&Path) -> (PathBuf, &'static str),
) -> (PathBuf, PathBuf, &'static str) {
    edited_when(sandbox, name, prepare, 50, |staged, edit| staged.0 == edit.0).expect("no edit within one second")
}

/// The same, when the change times (seconds and nanoseconds) of the staged file and of the edit are as `wanted`; None when
/// that did not come in so many attempts.
fn edited_when(
    sandbox: &Sandbox,
    name: &str,
    prepare: impl Fn(&Path) -> (PathBuf, &'static str),
    attempts: u64,
    wanted: fn((i64, i64), (i64, i64)) -> bool,
) -> Option<(PathBuf, PathBuf, &'static str)> {
    let d = sandbox.path(name);
    std::fs::create_dir_all(&d).unwrap();
    let (file, holds) = prepare(&d);
    let folder = file.parent().unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), holds, "fixture: {name}");
    let write_at = |text: &str, old: SystemTime| {
        std::fs::write(&file, text).unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
        let found = std::fs::metadata(&file).unwrap();
        (found.ctime(), found.ctime_nsec())
    };
    for attempt in 0..attempts {
        // (another time in each attempt: Git leaves an entry as it is whose times are of the same second)
        let old = SystemTime::now() - Duration::from_secs(1000 + attempt);
        let staged = write_at(holds, old);
        git_try(folder, &["update-index", "-q", "--refresh"]); // (fails for a file in conflict, after the others)
        if wanted(staged, write_at(EDIT, old)) {
            // as after some seconds: an index of the same second is not trusted anyway
            let index = git_ok(folder, &["rev-parse", "--absolute-git-dir"]);
            let index = std::fs::File::options().write(true).open(Path::new(index.trim()).join("index")).unwrap();
            index.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
            return Some((d, file, holds));
        }
    }
    None
}

/// Every file of the repository and of what lies beside it (a linked worktree), with what it holds: the working files, the
/// index, HEAD, the references and logs, and what a merge or cherry-pick in progress keeps. Left out is what a pull fetched
/// before it came to the files, and the objects (one that nothing names changes nothing).
fn everything(d: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    common::cache_tree::assert_right(d);
    fn add(folder: &Path, top: &Path, found: &mut std::collections::BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
            let name = entry.strip_prefix(top).unwrap().to_str().unwrap().to_string();
            if name.contains("/objects") || name.contains("FETCH_HEAD") || name.contains("refs/remotes/") {
                continue;
            }
            if entry.is_dir() {
                add(&entry, top, found);
            } else {
                let holds = std::fs::read(&entry).unwrap();
                found.insert(name, holds);
            }
        }
    }
    let mut found = Default::default();
    let top = d.parent().unwrap();
    add(d, top, &mut found);
    let linked = d.with_extension("linked");
    if linked.exists() {
        add(&linked, top, &mut found);
    }
    found
}

/// The edit is in the file, or in the newest stash.
fn is_kept(d: &Path, file: &Path) -> bool {
    std::fs::read_to_string(file).is_ok_and(|text| text == EDIT)
        || git_try(d, &["show", "stash@{0}:f.txt"]).stdout == EDIT
}

#[test]
fn no_move_loses_an_edit_that_whole_seconds_do_not_show() {
    let sandbox = Sandbox::new("same_second_edit");
    let mut wrong = Vec::new();
    for one in MOVES {
        let label = one.name.replace(' ', "-");
        let (d, file, holds) = edited(&sandbox, &format!("ours-{label}"), one.prepare);
        let before = everything(&d);
        let answer = (one.ours)(&native(), &d);
        let said = answer.as_ref().map_or_else(|error| scrub(&format!("{error:#}")), |()| "ok".to_string());
        let ours = is_kept(&d, &file);
        if let Err(error) = &answer {
            let after = everything(&d);
            let names = before.keys().chain(after.keys()).filter(|name| before.get(*name) != after.get(*name));
            let mut changed: std::collections::BTreeSet<&String> = names.collect();
            // Git writes these two also when it refuses for a changed file: where the branch was, and the tree of the merge
            let marks: &[&str] = match one.name {
                "merge" => &["/.git/ORIG_HEAD", "/.git/AUTO_MERGE"],
                "fast-forward" | "pull" => &["/.git/ORIG_HEAD"],
                _ => &[],
            };
            changed.retain(|name| !marks.iter().any(|mark| name.ends_with(mark)));
            if !changed.is_empty() {
                wrong.push(format!("{}: it stopped, and had changed {changed:?}", one.name));
            }
            let text = format!("{error:#}");
            // (a worktree is refused as a whole, in Git's words)
            let says = if one.name == "remove a worktree" { "Nothing was deleted." } else { "f.txt" };
            if !text.contains(says) {
                wrong.push(format!("{}: {says} is not in the message: {text}", one.name));
            }
            // the edit is put aside, and the same move goes through
            std::fs::rename(&file, sandbox.path(&format!("aside-{label}"))).unwrap();
            std::fs::write(&file, holds).unwrap();
            if let Err(error) = (one.ours)(&native(), &d) {
                wrong.push(format!("{}: the second try failed: {error:#}", one.name));
            } else if std::fs::read_to_string(&file).is_ok_and(|text| text == holds) {
                wrong.push(format!("{}: the second try did nothing", one.name));
            }
        }
        let (d, file, _) = edited(&sandbox, &format!("git-{label}"), one.prepare);
        let git = (one.git)(&d);
        let gits = is_kept(&d, &file);
        evidence("same second", format!("{}: ours kept {ours} ({said}), Git kept {gits} (ok {})", one.name, git.ok()));
        if !ours {
            wrong.push(format!("{}: our move lost the edit, and said {said}", one.name));
        }
        if gits != one.git_keeps {
            wrong.push(format!("{}: Git keeps the edit: {gits}\n{}", one.name, git.text()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The clock of file times moves in steps of some milliseconds on Linux: an edit in the same step as the staged file has all
/// its times.
#[test]
fn an_edit_with_every_time_of_the_staged_file_is_kept() {
    let sandbox = Sandbox::new("same_tick_edit");
    let Some((d, file, _)) = edited_when(&sandbox, "repo", two_branches, 400, |staged, edit| staged == edit) else {
        evidence("same tick", "not run: this file system tells every change apart");
        return;
    };
    let answer = sgd_core::native_write::switch_branch(&native(), &location(&d), "other", &Cancel::new());
    assert!(is_kept(&d, &file) && answer.is_err(), "{answer:?}");
    evidence("same tick", "the edit was kept");
}

/// A file that is edited in the second in which the index was written, to the same size and with the time it had, still shows as
/// changed: right after the write, and after each further write of the index in a later second, which has to look at the file. By our
/// status and by Git's, for an index of version 2 and 4, and for one without a checksum (`index.skipHash`).
#[test]
fn an_edit_in_the_second_of_a_write_of_the_index_is_seen_afterwards() {
    type Write = fn(&Git, &Path) -> Result<()>;
    fn change(d: &Path, git: &Git, path: &str) -> Vec<sgd_core::Change> {
        let changes = git.status(&location(d)).unwrap().changes;
        changes.into_iter().filter(|change| change.path == path).collect()
    }
    let writes: [(&str, Write); 4] = [
        ("no other write", |_, _| Ok(())),
        ("a file is staged", |git, d| {
            write(d, "g.txt", "g changed\n");
            git.stage(&location(d), &change(d, git, "g.txt"))
        }),
        ("a file is unstaged", |git, d| git.unstage(&location(d), &change(d, git, "f.txt"))),
        ("a commit", |git, d| git.commit(&location(d), "made", None, None, &Cancel::new()).map(drop)),
    ];
    let sandbox = Sandbox::new("same_second_index");
    for (index, settings) in [
        ("version 2", &[][..]),
        ("version 4", &["update-index", "--index-version", "4"][..]),
        ("no checksum", &["config", "index.skipHash", "true"][..]),
    ] {
        for (what, later) in writes {
            let d = sandbox.path(&format!("{index}-{what}").replace(' ', "-"));
            std::fs::create_dir_all(&d).unwrap();
            let (file, _) = two_branches(&d);
            if !settings.is_empty() {
                git_ok(&d, settings);
            }
            let git = native();
            let is_in_time = (0..50).any(|attempt| {
                // (at the start of a second there is time for all three; the clock of file times is some milliseconds behind, so
                // right at the start the first of them would have the second before)
                let now = SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
                std::thread::sleep(Duration::from_nanos(1_020_000_000 - u64::from(now.subsec_nanos())));
                std::fs::write(&file, format!("st{:02}\n", attempt)).unwrap();
                let staged = std::fs::metadata(&file).unwrap();
                git.stage(&location(&d), &change(&d, &git, "f.txt")).unwrap();
                let written = std::fs::metadata(d.join(".git/index")).unwrap();
                std::fs::write(&file, EDIT).unwrap();
                let open = std::fs::File::options().write(true).open(&file).unwrap();
                open.set_modified(staged.modified().unwrap()).unwrap();
                let edit = std::fs::metadata(&file).unwrap();
                assert_eq!((edit.len(), edit.mtime()), (staged.len(), staged.mtime()));
                [staged.ctime(), written.mtime(), edit.ctime()].iter().all(|second| *second == staged.mtime())
            });
            assert!(is_in_time, "{index}, {what}: never all in one second");
            if what != "no other write" {
                std::thread::sleep(Duration::from_millis(1100));
            }
            later(&git, &d).unwrap_or_else(|error| panic!("{index}, {what}: {error:#}"));
            let ours = change(&d, &git, "f.txt");
            let gits = git_ok(&d, &["status", "--porcelain", "--", "f.txt"]);
            assert_eq!(read(&d, "f.txt"), EDIT);
            assert!(ours.iter().any(|change| change.worktree_code == 'M'), "{index}, {what}: {ours:?}");
            assert_eq!(gits.chars().nth(1), Some('M'), "{index}, {what}: {gits}");
            evidence("the second of the index", format!("{index}, {what}: {}", gits.trim_end()));
        }
    }
}

/// Taking a side gives the file up on purpose, whatever its times are.
#[test]
fn a_side_that_is_taken_replaces_the_file() {
    let sandbox = Sandbox::new("same_second_side");
    for (side, holds) in [(ConflictSide::Ours, "g of main\n"), (ConflictSide::Theirs, "g of other\n")] {
        let d = sandbox.path(&format!("{side:?}"));
        std::fs::create_dir_all(&d).unwrap();
        stopped(&d, &["merge", "-q", "--no-edit", "other"]);
        let file = d.join("g.txt");
        let time = std::fs::metadata(&file).unwrap().modified().unwrap();
        let size = std::fs::metadata(&file).unwrap().len();
        std::fs::write(&file, "x".repeat(size as usize)).unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(time).unwrap();
        native().take_conflict_side(&location(&d), "g.txt", side, &Cancel::new()).unwrap();
        assert_eq!(read(&d, "g.txt"), holds);
        assert_eq!(git_ok(&d, &["ls-files", "--unmerged"]), "", "{side:?}: resolved");
    }
}

/// The removal of a submodule asks our status what would be lost, not the guard.
#[test]
fn the_removal_of_a_submodule_counts_the_edit() {
    let sandbox = Sandbox::new("same_second_submodule");
    let recorded = |d: &Path| {
        submodule(d);
        git_ok(d, &["submodule", "update", "-q", "--", "sub"]);
        (d.join("sub/f.txt"), "main\n")
    };
    let (d, file, _) = edited(&sandbox, "repo", recorded);
    let git = native();
    assert_eq!(git.count_lost_with_submodule(&location(&d), "sub").unwrap(), 1);
    let answer = git.remove_submodule(&location(&d), "sub", &Default::default());
    assert!(answer.is_err() && std::fs::read_to_string(&file).unwrap() == EDIT, "{answer:?}");
}

/// What a switch of 5,000 files costs, ours and Git's in turn: as they were checked out, and after a change of the permissions
/// of each (and back), which makes both read every file.
#[test]
#[ignore = "a measurement"]
fn a_switch_that_reads_every_file_it_replaces() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("same_second_cost");
    let d = sandbox.path("repo");
    std::fs::create_dir_all(&d).unwrap();
    git_ok(&d, &["init", "-q", "--initial-branch=main"]);
    git_ok(&d, &["config", "core.autocrlf", "false"]);
    let files: Vec<String> = (0..5000).map(|n| format!("d{}/f{n}.txt", n % 50)).collect();
    for branch in ["main", "other"] {
        for (n, file) in files.iter().enumerate() {
            write(&d, file, &format!("{branch} {n}\n").repeat(400));
        }
        commit(&d, 0, branch);
        if branch == "main" {
            git_ok(&d, &["switch", "-q", "-c", "other"]);
        }
    }
    const WAYS: [&str; 4] = ["ours, fresh", "Git, fresh", "ours, permissions changed", "Git, permissions changed"];
    let mut took = [const { Vec::new() }; 4];
    for step in 0..88 {
        // (the order moves by one in each round, so that each way goes in both directions)
        let way = (step + step / 4) % 4;
        if way > 1 {
            for file in &files {
                for mode in [0o600, 0o644] {
                    std::fs::set_permissions(d.join(file), std::fs::Permissions::from_mode(mode)).unwrap();
                }
            }
        }
        // (the index is of a later second than the files)
        let entry = std::fs::metadata(d.join(&files[0])).unwrap().modified().unwrap();
        let index = std::fs::File::options().write(true).open(d.join(".git/index")).unwrap();
        index.set_modified(entry + Duration::from_secs(1000)).unwrap();
        let to = if git_ok(&d, &["branch", "--show-current"]).trim() == "main" { "other" } else { "main" };
        let git = native();
        let begun = std::time::Instant::now();
        if way % 2 == 0 {
            sgd_core::native_write::switch_branch(&git, &location(&d), to, &Cancel::new()).unwrap();
        } else {
            git_ok(&d, &["switch", "-q", to]);
        }
        if step >= 8 {
            took[way].push(begun.elapsed().as_secs_f64() * 1000.0);
        }
    }
    for (name, mut times) in WAYS.into_iter().zip(took) {
        times.sort_by(f64::total_cmp);
        evidence(
            "a switch of 5,000 files",
            format!("{name}: {:.0} ms, quartiles {:.0} and {:.0}", times[10], times[5], times[15]),
        );
    }
}
