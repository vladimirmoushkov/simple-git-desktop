//! Every write that edits the index by a path, in a repository with `core.ignorecase` whose index has a folder in two spellings
//! (`D/y` beside `d/X`) or two names that differ only in capitals (`A` beside `a`): next to Git, by the same calls. The
//! side of a conflict has its own tests (`native_conflict_side.rs`).

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::*;
use std::path::Path;
use support::*;

const LONG: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";

struct State {
    /// The path that is written, and the one that is there under other capitals.
    path: &'static str,
    other: &'static str,
}

const STATES: [State; 4] = [
    State { path: "d/X", other: "D/y" },
    State { path: "D/x", other: "d/y" },
    State { path: "A", other: "a" },
    State { path: "a", other: "A" },
];

type Prepare = fn(&Path, &str);
type Call = fn(&Git, &RepositoryLocation, &str) -> anyhow::Result<()>;

fn edit(dir: &Path, path: &str) {
    write(dir, path, &LONG.replace('2', "two").replace('8', "eight"));
}

fn stage_all(git: &Git, at: &RepositoryLocation, path: &str) -> anyhow::Result<()> {
    let mut rows: Vec<Change> = git.status(at)?.changes.into_iter().filter(|row| row.path == path).collect();
    if rows.iter().any(|row| row.is_unmerged) {
        rows.retain(|row| row.is_unmerged);
        // (the status can have two rows for it)
        rows.truncate(1);
    }
    anyhow::ensure!(rows.len() == 1, "{} rows for {path}", rows.len());
    git.stage(at, &rows)
}

fn request(at: &RepositoryLocation, kind: DiffKind, path: &str) -> DiffRequest {
    DiffRequest {
        directory: at.worktree_path.clone().unwrap(),
        path: path.to_string(),
        old_path: None,
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

fn one_line() -> LinePick {
    LinePick {
        removed: vec![PickedLine { number: 2, text: "2".into() }],
        added: vec![PickedLine { number: 2, text: "two".into() }],
    }
}

/// `path` changed on the branch `more`, one commit ahead of `main`.
fn more(dir: &Path, path: &str) {
    git_ok(dir, &["switch", "-q", "-c", "more"]);
    edit(dir, path);
    git_ok(dir, &["-c", "core.ignorecase=false", "add", "-A"]);
    git_dated_ok(dir, T0 + 10, &["commit", "-q", "-m", "more"]);
    git_ok(dir, &["switch", "-q", "main"]);
}

fn conflict(dir: &Path, path: &str) {
    more(dir, path);
    write(dir, path, &LONG.replace('2', "deux"));
    git_ok(dir, &["-c", "core.ignorecase=false", "add", "-A"]);
    git_dated_ok(dir, T0 + 20, &["commit", "-q", "-m", "mine"]);
    assert!(!git_dated_try(dir, T0 + 30, &["cherry-pick", "more"]).ok());
    write(dir, path, "resolved\n");
}

fn rows() -> Vec<(&'static str, Prepare, Call)> {
    vec![
        ("stage", edit, stage_all),
        (
            "stage a new file",
            |dir, path| {
                git_ok(dir, &["-c", "core.ignorecase=false", "rm", "-q", "--cached", path]);
                git_dated_ok(dir, T0 + 5, &["commit", "-q", "-m", "without"]);
            },
            stage_all,
        ),
        ("stage a deletion", |dir, path| std::fs::remove_file(dir.join(path)).unwrap(), stage_all),
        ("mark as resolved", conflict, stage_all),
        ("resolve and continue", conflict, |git, at, path| {
            stage_all(git, at, path)?;
            git.continue_cherry_pick(at, None, &Cancel::new()).map(|_| ())
        }),
        (
            "unstage",
            |dir, path| {
                edit(dir, path);
                git_ok(dir, &["-c", "core.ignorecase=false", "add", "-A"]);
            },
            |git, at, path| {
                let rows: Vec<Change> = git.status(at)?.changes.into_iter().filter(|row| row.path == path).collect();
                anyhow::ensure!(rows.len() == 1, "{} rows for {path}", rows.len());
                git.unstage(at, &rows)
            },
        ),
        ("stage a line", edit, |git, at, path| {
            git.apply_lines(at, &request(at, DiffKind::Worktree, path), &one_line())
        }),
        (
            "unstage a line",
            |dir, path| {
                edit(dir, path);
                git_ok(dir, &["-c", "core.ignorecase=false", "add", "-A"]);
            },
            |git, at, path| git.apply_lines(at, &request(at, DiffKind::Index, path), &one_line()),
        ),
        ("stage and commit", edit, |git, at, path| {
            stage_all(git, at, path)?;
            git.commit(at, "a commit", None, None, &Cancel::new())
        }),
        ("stash", edit, |git, at, _| git.stash(at, Some("s"), true, &Cancel::new()).map(|_| ())),
        ("stash and apply", edit, |git, at, _| {
            git.stash(at, Some("s"), true, &Cancel::new())?;
            let stash = git.stashes(at)?.remove(0);
            git.apply_stash(at, &stash, true, &Cancel::new()).map(|_| ())
        }),
        ("pick", more, |git, at, _| {
            let id = git_ok(at.worktree_path.as_ref().unwrap(), &["rev-parse", "more"]).trim().to_string();
            git.cherry_pick(at, &[id], &CherryPickOptions::default(), None, &Cancel::new()).map(|_| ())
        }),
        ("merge", more, |git, at, _| {
            let id = git_ok(at.worktree_path.as_ref().unwrap(), &["rev-parse", "main"]).trim().to_string();
            git.merge_branch(at, "main", &id, "more", None, &Cancel::new())
        }),
        ("switch", more, |git, at, _| git.switch(at, "more", None, &Cancel::new())),
        (
            "undo the commit",
            |dir, path| {
                more(dir, path);
                git_ok(dir, &["switch", "-q", "more"]);
            },
            |git, at, _| {
                let id = git_ok(at.worktree_path.as_ref().unwrap(), &["rev-parse", "more"]).trim().to_string();
                git.undo_commit(at, "more", &id).map(|_| ())
            },
        ),
        (
            "add a submodule",
            |dir, path| {
                allow_folders();
                let library = dir.with_file_name("library");
                std::fs::create_dir(&library).unwrap();
                git_ok(&library, &["init", "-q", "--initial-branch=main"]);
                git_ok(&library, &["config", "user.name", COMMITTER.0]);
                git_ok(&library, &["config", "user.email", COMMITTER.1]);
                write(&library, "l.txt", "l\n");
                git_ok(&library, &["add", "."]);
                git_dated_ok(&library, T0, &["commit", "-q", "-m", "l"]);
                git_ok(dir, &["-c", "core.ignorecase=false", "rm", "-q", path]);
                git_dated_ok(dir, T0 + 5, &["commit", "-q", "-m", "without"]);
            },
            |git, at, path| {
                let library = at.worktree_path.as_ref().unwrap().with_file_name("library");
                git.add_submodule(at, library.to_str().unwrap(), path, None, None, &Cancel::new()).map(|_| ())
            },
        ),
    ]
}

fn make(dir: &Path, state: &State, prepare: Prepare) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    for (key, value) in [
        ("user.name", COMMITTER.0),
        ("user.email", COMMITTER.1),
        ("core.autocrlf", "false"),
        ("core.ignorecase", "false"),
    ] {
        git_ok(dir, &["config", key, value]);
    }
    write(dir, state.path, LONG);
    write(dir, state.other, "other\n");
    write(dir, "z.txt", "z\n");
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
    prepare(dir, state.path);
}

/// The index, the commits and the files.
fn look(dir: &Path) -> String {
    let mut out = git_ok(dir, &["ls-files", "--stage"]);
    out += &git_ok(dir, &["log", "--all", "--format=%T %P %s"])
        .lines()
        .map(|l| format!("{}\n", &l[..8]))
        .collect::<String>();
    let mut open = vec![dir.to_path_buf()];
    let mut files = Vec::new();
    while let Some(folder) = open.pop() {
        for entry in std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()) {
            if entry.ends_with(".git") {
                continue;
            }
            if entry.is_dir() {
                open.push(entry)
            } else {
                files.push(format!(
                    "{}: {:?}\n",
                    entry.strip_prefix(dir).unwrap().display(),
                    std::fs::read_to_string(&entry).unwrap()
                ))
            }
        }
    }
    files.sort();
    out + &files.concat()
}

/// What the engine refuses though Git does it, with a part of the words. The files and the index are as they were.
fn is_refused(name: &str, state: &State) -> Option<&'static str> {
    let capitals = "only in capitals";
    match (name, state.path.contains('/')) {
        ("pick" | "stash and apply", true) => Some(capitals),
        ("add a submodule", true) => Some("could not find"),
        ("pick" | "stash" | "stash and apply", false) => Some(capitals),
        ("add a submodule", false) => Some("already exists in the index"),
        // (the status does not list the file: it says that it cannot tell the two apart)
        ("stage" | "stage a deletion" | "stage and commit" | "unstage", false) => Some("0 rows"),
        _ => None,
    }
}

/// The result is Git's, or the one that Git has with `core.ignorecase` off where the setting makes it write into the entry of the
/// other name; or the write is refused and nothing is changed.
#[test]
fn a_write_beside_other_capitals_is_right_or_changes_nothing() {
    let probe = Sandbox::new("other_capitals_probe");
    write(&probe.path(""), "a", "");
    if probe.path("A").exists() {
        println!(
            "SKIPPED: not run, the disk has one file for two names (`native_conflict_side.rs` has cases for that)"
        );
        return;
    }
    let mut wrong = Vec::new();
    for state in &STATES {
        for (name, prepare, call) in rows() {
            let [ours, git, exact] = [("ours", "true"), ("git", "true"), ("git", "false")].map(|(who, ignore)| {
                let sb = Sandbox::new("other_capitals");
                let dir = sb.path("repo");
                make(&dir, state, prepare);
                git_ok(&dir, &["config", "core.ignorecase", ignore]);
                let before = look(&dir);
                let git = if who == "ours" {
                    native_dated(T0 + 100)
                } else {
                    let mut variables = base_variables();
                    variables.extend(dated(T0 + 100));
                    Git::with_environment(common::git_executable(), variables)
                };
                let done = call(&git, &location(&dir), state.path).map_err(|error| format!("{error:#}"));
                let after = look(&dir);
                (done, after == before, after)
            });
            let what = format!("{name}, {} beside {}", state.path, state.other);
            let is_right = match (&ours.0, is_refused(name, state)) {
                (Ok(()), None) => git.0.is_ok() && ours.2 == git.2 || exact.0.is_ok() && ours.2 == exact.2,
                // (the stash itself was made)
                (Err(said), Some(words)) => said.contains(words) && (ours.1 || name == "stash and apply"),
                (Err(_), None) => git.0.is_err() && ours.1,
                (Ok(()), Some(_)) => false,
            };
            if !is_right {
                wrong
                    .push(format!("{what}: {:?}, unchanged {}\n{}Git: {:?}\n{}", ours.0, ours.1, ours.2, git.0, git.2));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
