//! Names in one tree that a disk which ignores capitals takes for one (`C.TXT` and `c.txt`), with `core.ignorecase` on:
//! Git keeps an entry for each in the index. An index without one of them has a staged deletion that nobody made. Every
//! action is done by Git in one copy and by the engine in another, and `ls-files --stage` compared. (The clones are in
//! `native_clone_writer`.)

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use std::path::Path;
use support::*;

type Case = (&'static str, &'static [(&'static str, &'static str)]);
const CASES: [Case; 6] = [
    ("two", &[("C.TXT", "five"), ("c.txt", "sixx-longer")]),
    ("three-equal", &[("SAME.txt", "s"), ("Same.txt", "s"), ("same.txt", "s")]),
    ("folders", &[("E/x", "1"), ("e/y", "22"), ("E/X", "3")]),
    ("file-folder", &[("A", "one"), ("a/b.txt", "two")]),
    ("deep", &[("k/l/M.txt", "1"), ("k/l/m.txt", "2"), ("k/L/m.txt", "3")]),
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
    std::fs::write(&environment().global, "[protocol \"file\"]\n\tallow = always\n[core]\n\tignorecase = true\n")
        .unwrap();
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
    std::fs::write(&environment().global, "").unwrap();
}
