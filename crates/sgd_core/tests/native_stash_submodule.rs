//! Stashes in a repository with a submodule, against Git: the same repository twice, one side by Git, the other by this
//! engine, and the Git folder (the submodule's own among it), the index, the status, every file, and the submodule's
//! HEAD must be the same. Git never opens a submodule's folder for a stash, so neither do we.

#[path = "common/mod.rs"]
mod common;
#[path = "t5c_support/dump.rs"]
mod dump;
#[path = "common/git_does.rs"]
mod git_does;
#[path = "native_local_writes/support.rs"]
mod support;

use git_does::{Plain, Writes};
use sgd_core::{Cancel, CherryPickOptions, StashEntry};
use std::path::{Path, PathBuf};
use support::*;

fn oracle(time: i64) -> Plain {
    let mut variables = base_variables();
    variables.extend(dated(time));
    Plain::with(variables)
}

/// The two sides, and the submodule's three commits.
struct Sides {
    #[allow(dead_code)] // owns the folders: dropping it deletes them
    sb: Sandbox,
    command: PathBuf,
    native: PathBuf,
    ids: [String; 3],
}

/// A step on one side: its folder, and the submodule's commits.
type Step = fn(&Path, &[String; 3]);

const ALLOW: &str = "protocol.file.allow=always";

fn commit_all(dir: &Path, time: i64, message: &str) {
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, time, &["commit", "-q", "-m", message]);
}

fn identity(dir: &Path) {
    for (key, value) in
        [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false"), ("gc.auto", "0")]
    {
        git_ok(dir, &["config", key, value]);
    }
}

/// `a.txt`, `b.txt` and the submodule `sub`, checked out at the first of its three commits. The branch `other` has one
/// commit more, which adds `c.txt`.
fn sides(name: &str) -> Sides {
    let sb = Sandbox::new(name);
    let library = sb.path("library");
    std::fs::create_dir_all(&library).unwrap();
    git_ok(&library, &["init", "-q", "--initial-branch=main"]);
    identity(&library);
    let ids = [1, 2, 3].map(|number| {
        write(&library, "l.txt", &format!("{number}\n"));
        commit_all(&library, T0 + number, &format!("l{number}"));
        head_id(&library)
    });
    let make = |side: &str| {
        let dir = sb.path(side).join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
        identity(&dir);
        write(&dir, "a.txt", "one\ntwo\n");
        write(&dir, "b.txt", "bee\n");
        let address = library.to_str().unwrap().replace('\\', "/");
        git_ok(&dir, &["-c", ALLOW, "submodule", "--quiet", "add", &address, "sub"]);
        at(&dir, &ids[0]);
        commit_all(&dir, T0 + 10, "first");
        git_ok(&dir, &["switch", "-q", "-c", "other"]);
        write(&dir, "c.txt", "see\n");
        commit_all(&dir, T0 + 20, "second");
        git_ok(&dir, &["switch", "-q", "main"]);
        dir
    };
    let (command, native) = (make("command"), make("native"));
    Sides { sb, command, native, ids }
}

/// The submodule's own checkout, at `id`.
fn at(dir: &Path, id: &str) {
    git_ok(&dir.join("sub"), &["-c", "advice.detachedHead=false", "checkout", "-q", id]);
}

/// Everything of a side that must be Git's.
fn state(dir: &Path) -> String {
    common::cache_tree::assert_right(dir);
    let status = git_ok(dir, &["status", "--porcelain=v2", "--untracked-files=all"]);
    let head = if dir.join("sub/.git").exists() { head_id(&dir.join("sub")) } else { "not checked out".to_string() };
    let folder = std::fs::symlink_metadata(dir.join("sub")).is_ok_and(|meta| meta.is_dir());
    // (the cache tree: libgit2 and Git order it differently, and Git reads either)
    let dump = dump::dump(dir, dir.parent().unwrap());
    // (the size an index entry of a submodule has: Git asks the submodule's HEAD, never this number, and fills it in or
    // not as it goes)
    let without_size = |line: &str| match line.strip_prefix("160000 ").and_then(|rest| rest.split_once(' ')) {
        Some((_, rest)) => format!("160000 - {rest}"),
        None => line.to_string(),
    };
    let dump: Vec<String> = dump.lines().filter(|line| !line.starts_with("ext TREE")).map(without_size).collect();
    format!("{status}\nsub: {head}, a folder: {folder}\n{}", dump.join("\n"))
}

fn assert_same_state(s: &Sides, label: &str) {
    let (git, ours) = (state(&s.command), state(&s.native));
    if git != ours {
        let (g, o): (Vec<&str>, Vec<&str>) = (git.lines().collect(), ours.lines().collect());
        let from = g.iter().zip(&o).position(|(a, b)| a != b).unwrap_or(g.len().min(o.len())).saturating_sub(3);
        let part = |lines: &[&str]| lines[from..(from + 14).min(lines.len())].join("\n");
        panic!("{label}: the sides differ at line {from}\n--- git\n{}\n--- ours\n{}", part(&g), part(&o));
    }
}

fn first(dir: &Path) -> StashEntry {
    native().stashes(&location(dir)).unwrap().remove(0)
}

fn stash(dir: &Path) {
    git_dated_ok(dir, T0 + 300, &["stash", "push", "-q"]);
}

/// Runs every case, and tells all that failed together.
fn all<T>(cases: Vec<(&'static str, T)>, run: impl Fn(&str, T)) {
    let mut failures = Vec::new();
    for (label, case) in cases {
        if let Err(cause) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(label, case))) {
            failures.push(cause.downcast_ref::<String>().cloned().unwrap_or_else(|| format!("{label}: a panic")));
        }
    }
    assert!(failures.is_empty(), "{} cases failed:\n{}", failures.len(), failures.join("\n=====\n"));
}

/// How an apply must end: as Git's does, or refused by name with nothing changed where Git goes on.
#[derive(Clone, Copy, PartialEq)]
enum Ends {
    AsGit,
    NotYet(&'static str),
}

/// Applies (or pops) the stash on both sides after `before`.
fn apply_both(label: &str, before: Step, ends: Ends) {
    for drop in [false, true] {
        let label = format!("{label}, drop {drop}");
        let s = sides("stash_submodule");
        for dir in [&s.command, &s.native] {
            before(dir, &s.ids);
        }
        assert_same_state(&s, &format!("{label}, before"));
        let untouched = state(&s.native);
        let theirs = oracle(T0 + 700).apply_stash(&location(&s.command), &first(&s.command), drop, &Cancel::new());
        let engine = native_dated(T0 + 700);
        let ours = engine.apply_stash(&location(&s.native), &first(&s.native), drop, &Cancel::new());
        assert!(engine.cli_attempts().is_empty(), "{label}: a Git program was asked for");
        match (ends, theirs, ours) {
            (Ends::AsGit, Ok(theirs), Ok(ours)) => {
                assert_eq!(ours, theirs, "{label}: the result (right: Git's)");
                assert_same_state(&s, &label);
            }
            (Ends::NotYet(words), Ok(_), Err(error)) => {
                let text = format!("{error:#}");
                assert!(text.contains(words) && text.contains("Nothing was changed"), "{label}: {text}");
                assert_eq!(state(&s.native), untouched, "{label}: the refusal changed something");
            }
            (_, theirs, ours) => panic!("{label}: Git gave {theirs:?}, the engine {ours:?}"),
        }
    }
}

#[test]
fn a_stash_that_does_not_touch_the_submodule_is_applied_whatever_state_the_submodule_is_in() {
    fn edited(dir: &Path) {
        write(dir, "a.txt", "one\nTWO\n");
        stash(dir);
    }
    let cases: Vec<(&str, Step)> = vec![
        ("clean", |d, _| edited(d)),
        ("staged state", |d, _| {
            write(d, "b.txt", "BEE\n");
            git_ok(d, &["add", "b.txt"]);
            edited(d);
        }),
        ("edited inside", |d, _| {
            edited(d);
            write(d, "sub/l.txt", "mine\n");
            write(d, "sub/new.txt", "mine\n");
        }),
        ("new commits", |d, ids| {
            edited(d);
            at(d, &ids[1]);
        }),
        ("new commits, staged", |d, ids| {
            edited(d);
            at(d, &ids[1]);
            git_ok(d, &["add", "sub"]);
        }),
        ("new commits, committed", |d, ids| {
            edited(d);
            at(d, &ids[1]);
            git_ok(d, &["add", "sub"]);
            git_dated_ok(d, T0 + 400, &["commit", "-q", "-m", "sub"]);
        }),
        ("not checked out", |d, _| {
            edited(d);
            git_ok(d, &["submodule", "--quiet", "deinit", "--force", "sub"]);
        }),
        ("its folder is gone", |d, _| {
            edited(d);
            std::fs::remove_dir_all(d.join("sub")).unwrap();
        }),
        ("submodule.recurse", |d, _| {
            edited(d);
            git_ok(d, &["config", "submodule.recurse", "true"]);
        }),
        ("an untracked file in the stash", |d, _| {
            write(d, "u.txt", "new\n");
            git_dated_ok(d, T0 + 300, &["stash", "push", "-q", "--include-untracked"]);
        }),
    ];
    all(cases, |label, before| apply_both(label, before, Ends::AsGit));
}

#[test]
fn a_stash_that_moves_the_submodule_changes_the_index_as_git_does_and_never_the_folder() {
    /// A stash with the submodule staged at its second commit, and an edit (Git makes none for the submodule alone).
    fn moved(dir: &Path, ids: &[String; 3]) {
        at(dir, &ids[1]);
        git_ok(dir, &["add", "sub"]);
        write(dir, "a.txt", "one\nTWO\n");
        stash(dir);
    }
    let cases: Vec<(&str, (Step, Ends))> = vec![
        ("at the stashed commit", (|d, ids| moved(d, ids), Ends::AsGit)),
        (
            "at the old commit",
            (
                |d, ids| {
                    moved(d, ids);
                    at(d, &ids[0]);
                },
                Ends::AsGit,
            ),
        ),
        (
            "at another commit, edited",
            (
                |d, ids| {
                    moved(d, ids);
                    at(d, &ids[2]);
                    write(d, "sub/l.txt", "mine\n");
                },
                Ends::AsGit,
            ),
        ),
        (
            "not checked out",
            (
                |d, ids| {
                    moved(d, ids);
                    git_ok(d, &["submodule", "--quiet", "deinit", "--force", "sub"]);
                },
                Ends::AsGit,
            ),
        ),
        (
            "its folder is gone",
            (
                |d, ids| {
                    moved(d, ids);
                    std::fs::remove_dir_all(d.join("sub")).unwrap();
                },
                Ends::AsGit,
            ),
        ),
        (
            "the commit is HEAD's already",
            (
                |d, ids| {
                    moved(d, ids);
                    git_ok(d, &["add", "sub"]);
                    git_dated_ok(d, T0 + 400, &["commit", "-q", "-m", "sub"]);
                },
                Ends::AsGit,
            ),
        ),
        (
            // Git looks into the submodule's history and takes the later commit
            "HEAD has a third commit",
            (
                |d, ids| {
                    moved(d, ids);
                    at(d, &ids[2]);
                    git_ok(d, &["add", "sub"]);
                    git_dated_ok(d, T0 + 400, &["commit", "-q", "-m", "sub"]);
                },
                Ends::NotYet("sub"),
            ),
        ),
    ];
    all(cases, |label, (before, ends)| apply_both(label, before, ends));
}

#[test]
fn a_stash_that_adds_or_removes_the_submodule_ends_as_gits_and_keeps_a_folder_that_holds_something() {
    fn edit(dir: &Path) {
        write(dir, "a.txt", "one\nTWO\n");
        stash(dir);
    }
    let cases: Vec<(&str, (Step, Ends))> = vec![
        (
            "taken out of the index, its folder there",
            (
                |d, _| {
                    git_ok(d, &["rm", "-q", "--cached", "sub"]);
                    edit(d);
                },
                Ends::AsGit,
            ),
        ),
        (
            "removed, its folder empty",
            (
                |d, _| {
                    git_ok(d, &["rm", "-q", "sub"]);
                    edit(d);
                },
                Ends::AsGit,
            ),
        ),
        (
            "its folder was missing, and is there again",
            (
                |d, _| {
                    std::fs::rename(d.join("sub"), d.parent().unwrap().join("aside")).unwrap();
                    edit(d);
                    let _ = std::fs::remove_dir(d.join("sub"));
                    std::fs::rename(d.parent().unwrap().join("aside"), d.join("sub")).unwrap();
                },
                Ends::AsGit,
            ),
        ),
        (
            "another one was added",
            (
                |d, _| {
                    git_ok(d, &["-c", ALLOW, "submodule", "--quiet", "add", &library_of(d), "more"]);
                    edit(d);
                },
                Ends::AsGit,
            ),
        ),
        (
            "another one was added, its folder at another commit",
            (
                |d, ids| {
                    git_ok(d, &["-c", ALLOW, "submodule", "--quiet", "add", &library_of(d), "more"]);
                    edit(d);
                    git_ok(&d.join("more"), &["-c", "advice.detachedHead=false", "checkout", "-q", &ids[0]]);
                },
                Ends::NotYet("more"),
            ),
        ),
    ];
    all(cases, |label, (before, ends)| apply_both(label, before, ends));
}

/// The address of the submodule of `dir`.
fn library_of(dir: &Path) -> String {
    git_ok(dir, &["config", "submodule.sub.url"]).trim().to_string()
}

/// "Stash and cherry-pick" of the app: stash with the untracked files, pick, and later the stash again.
#[test]
fn stash_and_cherry_pick_gives_the_changes_back_beside_a_submodule() {
    let s = sides("stash_submodule_pick");
    let run = |git: &dyn Writes, dir: &Path| {
        let there = location(dir);
        write(dir, "a.txt", "one\nTWO\n");
        write(dir, "u.txt", "new\n");
        let cancel = Cancel::new();
        assert!(git.stash(&there, Some("Before cherry-picking"), true, &cancel).unwrap().created);
        let picked = git_ok(dir, &["rev-parse", "other"]).trim().to_string();
        git.cherry_pick(&there, &[picked], &CherryPickOptions::default(), None, &cancel).unwrap();
        git.apply_stash(&location(dir), &first(dir), true, &cancel).unwrap()
    };
    let theirs = run(&oracle(T0 + 600), &s.command);
    let engine = native_dated(T0 + 600);
    let ours = run(&engine, &s.native);
    assert!(engine.cli_attempts().is_empty(), "a Git program was asked for");
    assert_eq!(ours, theirs);
    assert_same_state(&s, "stash and cherry-pick");
    assert_eq!(read(&s.native, "a.txt"), "one\nTWO\n");
    assert_eq!(read(&s.native, "u.txt"), "new\n");
}

/// Stashes on both sides after `edit`: the same answer, the same stash and the same state, and the folder of the
/// submodule as it was.
#[test]
fn a_stash_is_made_beside_a_submodule_as_git_makes_it_and_its_folder_stays() {
    let edit = |dir: &Path| write(dir, "a.txt", "one\nTWO\n");
    let cases: Vec<(&str, Step)> = vec![
        ("clean", |_, _| {}),
        ("edited inside", |d, _| {
            write(d, "sub/l.txt", "mine\n");
            write(d, "sub/new.txt", "mine\n");
        }),
        ("new commits", |d, ids| at(d, &ids[1])),
        ("new commits, staged", |d, ids| {
            at(d, &ids[1]);
            git_ok(d, &["add", "sub"]);
        }),
        ("staged, and at another commit", |d, ids| {
            at(d, &ids[1]);
            git_ok(d, &["add", "sub"]);
            at(d, &ids[2]);
        }),
        ("not checked out", |d, _| {
            git_ok(d, &["submodule", "--quiet", "deinit", "--force", "sub"]);
        }),
        ("not checked out, another commit staged", |d, ids| {
            git_ok(d, &["submodule", "--quiet", "deinit", "--force", "sub"]);
            git_ok(d, &["update-index", "--cacheinfo", &format!("160000,{},sub", ids[1])]);
        }),
    ];
    all(cases, |label, before| {
        for (untracked, edited) in [(false, true), (true, true), (false, false), (true, false)] {
            let label = format!("{label}, untracked {untracked}, edited {edited}");
            let s = sides("stash_push_submodule");
            for dir in [&s.command, &s.native] {
                before(dir, &s.ids);
                if edited {
                    edit(dir);
                    write(dir, "u.txt", "new\n");
                }
            }
            let engine = native_dated(T0 + 500);
            let push = |git: &dyn Writes, dir: &Path| git.stash(&location(dir), None, untracked, &Cancel::new());
            let theirs = push(&oracle(T0 + 500), &s.command).unwrap_or_else(|error| panic!("{label}: Git: {error:#}"));
            let ours = push(&engine, &s.native).unwrap_or_else(|error| panic!("{label}: {error:#}"));
            assert!(engine.cli_attempts().is_empty(), "{label}: a Git program was asked for");
            assert_eq!(ours, theirs, "{label}: the result (right: Git's)");
            assert_eq!(ours.created, edited, "{label}: a submodule alone is nothing to save");
            assert_same_state(&s, &label);
        }
    });
}

/// `git stash -u` takes the untracked file and leaves the empty folder of the submodule beside it, and so the folder both
/// are in.
#[test]
fn the_folder_of_a_submodule_that_is_not_checked_out_stays_when_untracked_files_beside_it_are_stashed() {
    let s = sides("stash_push_submodule_deep");
    for dir in [&s.command, &s.native] {
        git_ok(dir, &["-c", ALLOW, "submodule", "--quiet", "add", &library_of(dir), "deep/sub"]);
        commit_all(dir, T0 + 30, "a deep one");
        git_ok(dir, &["submodule", "--quiet", "deinit", "--force", "deep/sub"]);
        write(dir, "deep/u.txt", "new\n");
        write(dir, "deep/more/u.txt", "new\n");
    }
    let engine = native_dated(T0 + 500);
    let push = |git: &dyn Writes, dir: &Path| git.stash(&location(dir), None, true, &Cancel::new()).unwrap();
    let theirs = push(&oracle(T0 + 500), &s.command);
    assert_eq!(push(&engine, &s.native), theirs, "the result (right: Git's)");
    for dir in [&s.command, &s.native] {
        assert!(dir.join("deep/sub").is_dir(), "{}: the submodule's folder", dir.display());
        assert!(!dir.join("deep/more").exists() && !dir.join("deep/u.txt").exists(), "{}", dir.display());
    }
    assert_same_state(&s, "a submodule below a folder");
}

#[test]
fn a_submodule_that_was_added_or_removed_is_not_stashed_and_nothing_changes() {
    let cases: Vec<(&str, Step)> = vec![
        ("taken out of the index", |d, _| {
            git_ok(d, &["rm", "-q", "--cached", "sub"]);
        }),
        ("its folder is gone", |d, _| std::fs::remove_dir_all(d.join("sub")).unwrap()),
        ("another one added", |d, _| {
            git_ok(d, &["-c", ALLOW, "submodule", "--quiet", "add", &library_of(d), "more"]);
        }),
    ];
    all(cases, |label, before| {
        let s = sides("stash_push_submodule_kind");
        before(&s.native, &s.ids);
        write(&s.native, "a.txt", "one\nTWO\n");
        let untouched = state(&s.native);
        let error = native_dated(T0 + 500).stash(&location(&s.native), None, false, &Cancel::new()).unwrap_err();
        assert!(format!("{error:#}").contains("submodule"), "{label}: {error:#}");
        assert_eq!(state(&s.native), untouched, "{label}: the refusal changed something");
    });
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
