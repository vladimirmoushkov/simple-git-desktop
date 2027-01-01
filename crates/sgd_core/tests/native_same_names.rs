//! Names in one tree that a disk which ignores capitals takes for one (`C.TXT` and `c.txt`), with `core.ignorecase` on:
//! Git keeps an entry for each in the index. An index without one of them has a staged deletion that nobody made. Every
//! action is done by Git in one copy and by the engine in another, and `ls-files --stage` compared. (The clones are in
//! `native_clone_writer`.)

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, CherryPickOptions};
use std::path::{Path, PathBuf};
use support::*;

/// (Names that are one file on the disk have texts of different lengths, or the same text: Git compares times by the second, so of
/// one length in one second it says "modified" or nothing, as the second ends before the index is written or after.)
type Case = (&'static str, &'static [(&'static str, &'static str)]);
const CASES: [Case; 6] = [
    ("two", &[("C.TXT", "five"), ("c.txt", "sixx-longer")]),
    ("three-equal", &[("SAME.txt", "s"), ("Same.txt", "s"), ("same.txt", "s")]),
    ("folders", &[("E/x", "1"), ("e/y", "22"), ("E/X", "333")]),
    ("file-folder", &[("A", "one"), ("a/b.txt", "two")]),
    ("deep", &[("k/l/M.txt", "1"), ("k/l/m.txt", "22"), ("k/L/m.txt", "333")]),
    ("letters", &[("\u{c9}.txt", "upper"), ("\u{e9}.txt", "in lower case")]),
];

/// A repository with one commit that has `files` and some others. Made with `core.ignorecase` off.
fn source(folder: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(folder).unwrap();
    git_ok(folder, &["init", "-q", "--initial-branch=main"]);
    git_ok(folder, &["config", "core.ignorecase", "false"]);
    write(folder, "z.txt", "z\n");
    write(folder, "sub/z.txt", "z\n");
    git_ok(folder, &["add", "."]);
    for (path, text) in files {
        record(folder, path, text);
    }
    git_dated_ok(folder, T0, &["commit", "-q", "-m", "first"]);
}

/// Puts a file in the index only (this disk may not hold it beside another of the same name).
fn record(folder: &Path, path: &str, text: &str) {
    let blob = folder.join(".git/blob");
    std::fs::write(&blob, text).unwrap();
    let id = git_ok(folder, &["hash-object", "-w", ".git/blob"]);
    std::fs::remove_file(&blob).unwrap();
    git_ok(folder, &["update-index", "--add", "--cacheinfo", &format!("100644,{},{path}", id.trim())]);
}

fn slashed(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

/// The index, the files and the status of a checkout.
fn state(folder: &Path) -> [String; 3] {
    [
        git_ok(folder, &["ls-files", "--stage"]),
        worktree_files(folder),
        git_ok(folder, &["status", "--porcelain=v2", "--untracked-files=all"]),
    ]
}

#[test]
fn a_new_worktree_keeps_every_name() {
    for (name, files) in CASES {
        let sandbox = Sandbox::new(&format!("same_worktree_{name}"));
        let [theirs, ours] = ["git", "native"].map(|engine| {
            let (repository, tree) = (sandbox.path(engine), sandbox.path(&format!("{engine}-tree")));
            source(&repository, files);
            git_ok(&repository, &["config", "core.ignorecase", "true"]);
            if engine == "git" {
                git_ok(&repository, &["worktree", "add", "-q", "-b", "new", &slashed(&tree), "main"]);
            } else {
                native()
                    .add_worktree(&location(&repository), &tree, "new", Some("main"), None, &Cancel::new())
                    .unwrap_or_else(|error| panic!("{name}: {error:#}"));
            }
            assert_eq!(lock_files(&repository), Vec::<String>::new(), "{name} {engine}");
            state(&tree)
        });
        assert_eq!(theirs[0].lines().count(), files.len() + 2, "{name}: {}", theirs[0]);
        assert_eq!(ours, theirs, "{name} (right: Git's)");
    }
}

#[test]
fn a_new_submodule_keeps_every_name() {
    set_global("[protocol \"file\"]\n\tallow = always\n[core]\n\tignorecase = true\n");
    for (name, files) in CASES {
        let sandbox = Sandbox::new(&format!("same_submodule_{name}"));
        let far = sandbox.path("far");
        source(&far, files);
        let [theirs, ours] = ["git", "native"].map(|engine| {
            let sup = sandbox.path(engine);
            source(&sup, &[]);
            git_ok(&sup, &["config", "core.ignorecase", "true"]);
            if engine == "git" {
                git_ok(&sup, &["submodule", "--quiet", "add", &slashed(&far), "libs"]);
            } else {
                native()
                    .add_submodule(&location(&sup), &slashed(&far), "libs", None, None, &Cancel::new())
                    .unwrap_or_else(|error| panic!("{name}: {error:#}"));
            }
            state(&sup.join("libs"))
        });
        assert_eq!(theirs[0].lines().count(), files.len() + 2, "{name}: {}", theirs[0]);
        assert_eq!(ours, theirs, "{name} (right: Git's)");
    }
    set_global("");
}

/// A clone made by Git, with `core.ignorecase` on, of a repository with every name of `PAIRS` twice. `side` changes one
/// of a pair, `far` another file; `main` has a commit after both.
fn cloned(sandbox: &Sandbox, name: &str) -> PathBuf {
    let origin = sandbox.path("origin");
    if !origin.exists() {
        source(&origin, &PAIRS);
        for (branch, path) in [("side", "c.txt"), ("far", "z.txt"), ("main", "sub/z.txt")] {
            if branch != "main" {
                git_ok(&origin, &["checkout", "-q", "-f", "-b", branch, "main"]);
            } else {
                git_ok(&origin, &["checkout", "-q", "-f", "main"]);
            }
            record(&origin, path, &format!("of {branch}\n"));
            git_dated_ok(&origin, T0 + 10, &["commit", "-q", "-m", branch]);
        }
    }
    let to = sandbox.path(name);
    git_ok(&sandbox.root, &["clone", "-q", "-c", "core.ignorecase=true", &slashed(&origin), &slashed(&to)]);
    for branch in ["side", "far"] {
        git_ok(&to, &["branch", "-q", branch, &format!("origin/{branch}")]);
    }
    to
}

const PAIRS: [(&str, &str); 6] =
    [("C.TXT", "five\n"), ("c.txt", "sixx-longer\n"), ("SAME", "s"), ("same", "s"), ("E/x", "1"), ("e/y", "22")];

/// `git <args>` or the engine's method, in `at`.
type Native = fn(&sgd_core::Git, &Path) -> anyhow::Result<()>;
/// A name, the files changed first, the commands and the call.
type Action = (&'static str, &'static [&'static str], &'static [&'static [&'static str]], Native);

/// (Made by hand: the status does not compare names that are one name on this disk, and says so.)
fn changes(_: &Path, paths: &[&str]) -> Vec<sgd_core::Change> {
    let change = |path: &&str| sgd_core::Change {
        path: path.to_string(),
        old_path: None,
        index_code: '.',
        worktree_code: 'M',
        is_untracked: false,
        is_unmerged: false,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    };
    paths.iter().map(change).collect()
}

fn pick(git: &sgd_core::Git, at: &Path, branch: &str) -> anyhow::Result<()> {
    let commit = branch_id(at, branch).unwrap();
    let options = CherryPickOptions { record_origin: false, ..CherryPickOptions::default() };
    git.cherry_pick(&location(at), &[commit], &options, None, &Cancel::new()).map(drop)
}

fn merge(git: &sgd_core::Git, at: &Path, branch: &str) -> anyhow::Result<()> {
    git.merge_branch(&location(at), "main", &head_id(at), branch, None, &Cancel::new()).map(drop)
}

fn stash(git: &sgd_core::Git, at: &Path) -> anyhow::Result<()> {
    git.stash(&location(at), Some("kept"), false, &Cancel::new()).map(drop)
}

fn pop(git: &sgd_core::Git, at: &Path) -> anyhow::Result<()> {
    let stashes = git.stashes(&location(at))?;
    git.apply_stash(&location(at), &stashes[0], true, &Cancel::new()).map(drop)
}

fn switch(git: &sgd_core::Git, at: &Path, branch: &str) -> anyhow::Result<()> {
    sgd_core::native_write::switch_branch(git, &location(at), branch, &Cancel::new())
}

#[test]
fn every_action_in_a_clone_of_gits_keeps_every_name() {
    // what is changed first, Git's commands, the engine's calls
    let actions: Vec<Action> = vec![
        ("stage another file", &["z.txt"], &[&["add", "z.txt"]], |g, at| {
            g.stage(&location(at), &changes(at, &["z.txt"]))
        }),
        ("stage one of the names", &["c.txt"], &[&["add", "c.txt"]], |g, at| {
            g.stage(&location(at), &changes(at, &["c.txt"]))
        }),
        ("unstage", &["z.txt"], &[&["add", "z.txt"], &["restore", "--staged", "z.txt"]], |g, at| {
            git_ok(at, &["add", "z.txt"]);
            g.unstage(&location(at), &changes(at, &["z.txt"]))
        }),
        ("commit", &["z.txt"], &[&["add", "z.txt"], &["commit", "-q", "-m", "next"]], |g, at| {
            git_ok(at, &["add", "z.txt"]);
            g.commit(&location(at), "next", None, None, &Cancel::new())
        }),
        ("switch", &[], &[&["switch", "-q", "far"]], |g, at| switch(g, at, "far")),
        ("switch, one of the names changed", &[], &[&["switch", "-q", "side"]], |g, at| switch(g, at, "side")),
        ("switch and back", &[], &[&["switch", "-q", "side"], &["switch", "-q", "main"]], |g, at| {
            switch(g, at, "side")?;
            switch(g, at, "main")
        }),
        ("merge", &[], &[&["merge", "-q", "--no-edit", "far"]], |g, at| merge(g, at, "far")),
        ("merge, one of the names changed", &[], &[&["merge", "-q", "--no-edit", "side"]], |g, at| {
            merge(g, at, "side")
        }),
        ("cherry-pick", &[], &[&["cherry-pick", "far"]], |g, at| pick(g, at, "far")),
        ("cherry-pick, one of the names changed", &[], &[&["cherry-pick", "side"]], |g, at| pick(g, at, "side")),
        ("stash", &["z.txt"], &[&["stash", "push", "-q"]], stash),
        ("stash, one of the names changed", &["c.txt"], &[&["stash", "push", "-q"]], stash),
        ("stash and pop", &["z.txt"], &[&["stash", "push", "-q"], &["stash", "pop", "-q"]], |g, at| {
            stash(g, at)?;
            pop(g, at)
        }),
        (
            "stash and pop, one of the names",
            &["c.txt"],
            &[&["stash", "push", "-q"], &["stash", "pop", "-q"]],
            |g, at| {
                stash(g, at)?;
                pop(g, at)
            },
        ),
        ("undo the commit", &[], &[&["reset", "-q", "HEAD~1"]], |g, at| {
            g.undo_commit(&location(at), "main", &head_id(at)).map(drop)
        }),
    ];
    let sandbox = Sandbox::new("same_actions");
    let mut wrong = Vec::new();
    for (number, (name, changed, commands, call)) in actions.into_iter().enumerate() {
        let [theirs, ours] = ["git", "native"].map(|engine| {
            let at = cloned(&sandbox, &format!("{engine}{number}"));
            for path in changed {
                write(&at, path, "changed by hand\n");
            }
            at
        });
        let mut pop_refused = false;
        for command in commands {
            let done = git_dated_try(&theirs, T0 + 100, command);
            // Where the two names are one file, Git's own pop can find the other one changed and refuse.
            pop_refused = !done.ok()
                && cfg!(any(windows, target_os = "macos"))
                && command[..2] == ["stash", "pop"]
                && done.stderr.contains("would be overwritten by merge");
            assert!(done.ok() || pop_refused, "{name}: git {command:?}: {}", done.text());
        }
        if pop_refused {
            // The engine's pop of a stash Git made has to refuse as well and leave what Git leaves.
            let at = cloned(&sandbox, &format!("pop{number}"));
            for path in changed {
                write(&at, path, "changed by hand\n");
            }
            git_dated_ok(&at, T0 + 100, &["stash", "push", "-q"]);
            let error = pop(&native_dated(T0 + 100), &at).expect_err(name);
            println!("{name}: Git refuses the pop, and so does the engine: {error:#}");
            assert_eq!(state(&at), state(&theirs), "{name} (right: Git's)");
            assert_eq!(git_ok(&at, &["stash", "list"]).lines().count(), 1, "{name}");
            assert_eq!(git_ok(&theirs, &["stash", "list"]).lines().count(), 1, "{name}");
        }
        let before = state(&ours);
        let answer = call(&native_dated(T0 + 100), &ours);
        let (mine, right) = (state(&ours), state(&theirs));
        match answer {
            Ok(()) if mine == right => println!("{name}: as Git"),
            Ok(()) => wrong.push(format!("{name}:\n{}\n{}\nGit:\n{}\n{}", mine[0], mine[2], right[0], right[2])),
            Err(error) if mine == before => {
                // merge and cherry-pick when one of the names is changed, and every stash
                let error = format!("{error:#}");
                println!("{name}: refused, nothing changed: {error}");
                assert!(name.contains("one of the names") || name.starts_with("stash"), "{name}: {error}");
                if name.starts_with("stash") {
                    for part in ["'C.TXT' and 'c.txt'", "Nothing was changed", "commit your changes instead"] {
                        assert!(error.contains(part), "{error}");
                    }
                }
            }
            Err(error) => wrong.push(format!("{name}: refused, but changed: {error:#}\n{}\n{}", mine[0], mine[2])),
        }
        assert!(right[0].lines().count() >= PAIRS.len() + 2, "{name}: Git itself lost a name:\n{}", right[0]);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// On a disk that tells capitals apart, Git's `add C.TXT` puts that file's content into the entry `c.txt`, which it finds
/// first. The engine puts it into the entry that was asked for. Neither loses an entry.
#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn a_file_is_staged_under_the_name_that_was_asked_for() {
    let sandbox = Sandbox::new("same_stage");
    let ours = cloned(&sandbox, "native");
    let before = git_ok(&ours, &["ls-files", "--stage"]);
    write(&ours, "C.TXT", "changed by hand\n");
    native().stage(&location(&ours), &changes(&ours, &["C.TXT"])).unwrap();
    let after = git_ok(&ours, &["ls-files", "--stage"]);
    let id = git_ok(&ours, &["hash-object", "C.TXT"]);
    let differ: Vec<&str> = after.lines().filter(|line| !before.contains(line)).collect();
    assert_eq!(differ, [format!("100644 {} 0\tC.TXT", id.trim())]);
    assert_eq!(after.lines().count(), before.lines().count());
}
