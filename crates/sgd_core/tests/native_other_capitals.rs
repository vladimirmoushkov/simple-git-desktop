//! Every write that edits the index by a path, in a repository with `core.ignorecase` whose index has a folder in two spellings
//! (`D/y` beside `d/X`) or two names that differ only in capitals (`A` beside `a`): next to Git, by the same calls. The
//! side of a conflict has its own tests (`native_conflict_side.rs`).

#[path = "common/mod.rs"]
mod common;
#[path = "common/git_does.rs"]
mod git_does;
#[path = "native_local_writes/support.rs"]
mod support;

use git_does::{Plain, Writes};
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
type Call = fn(&dyn Writes, &RepositoryLocation, &str) -> anyhow::Result<()>;

fn edit(dir: &Path, path: &str) {
    write(dir, path, &LONG.replace('2', "two").replace('8', "eight"));
}

fn stage_all(git: &dyn Writes, at: &RepositoryLocation, path: &str) -> anyhow::Result<()> {
    let mut rows: Vec<Change> = git.rows(at)?.into_iter().filter(|row| row.path == path).collect();
    if rows.iter().any(|row| row.is_unmerged) {
        rows.retain(|row| row.is_unmerged);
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
    git_ok(dir, &["-c", "core.ignorecase=false", "add", "-u"]);
    git_dated_ok(dir, T0 + 10, &["commit", "-q", "-m", "more"]);
    git_ok(dir, &["switch", "-q", "main"]);
}

fn conflict(dir: &Path, path: &str) {
    more(dir, path);
    write(dir, path, &LONG.replace('2', "deux"));
    git_ok(dir, &["-c", "core.ignorecase=false", "add", "-u"]);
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
                git_ok(dir, &["-c", "core.ignorecase=false", "add", "-u"]);
            },
            |git, at, path| {
                let rows: Vec<Change> = git.rows(at)?.into_iter().filter(|row| row.path == path).collect();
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
                git_ok(dir, &["-c", "core.ignorecase=false", "add", "-u"]);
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
                git.undo_commit_with_placement(at, "more", &id).map(|_| ())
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

fn has_one_file_for_two_names() -> bool {
    let probe = Sandbox::new("other_capitals_probe");
    std::fs::write(probe.path("a"), "").unwrap();
    probe.path("A").exists()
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
    // (by name: where the disk ignores capitals, `add .` finds one spelling of the folder)
    for (path, text) in [(state.path, LONG), (state.other, "other\n"), ("z.txt", "z\n")] {
        write(dir, path, text);
        let id = git_ok(dir, &["hash-object", "-w", path]);
        git_ok(dir, &["update-index", "--add", "--cacheinfo", &format!("100644,{},{path}", id.trim())]);
    }
    git_ok(dir, &["update-index", "-q", "--refresh"]);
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
        ("add a submodule", true) => Some("is in the repository as"),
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
    // (one file for both names: the states of a folder in two spellings are there all the same, as one folder)
    let is_one = has_one_file_for_two_names();
    println!("this disk {}", if is_one { "ignores capitals" } else { "tells capitals apart" });
    let mut wrong = Vec::new();
    for state in STATES.iter().filter(|state| !is_one || state.path.contains('/')) {
        for (name, prepare, call) in rows() {
            let [ours, git, exact] = [("ours", "true"), ("git", "true"), ("git", "false")].map(|(who, ignore)| {
                let sb = Sandbox::new("other_capitals");
                let dir = sb.path("repo");
                make(&dir, state, prepare);
                git_ok(&dir, &["config", "core.ignorecase", ignore]);
                let before = look(&dir);
                let git: Box<dyn Writes> = if who == "ours" {
                    Box::new(native_dated(T0 + 100))
                } else {
                    let mut variables = base_variables();
                    variables.extend(dated(T0 + 100));
                    Box::new(Plain::with(variables))
                };
                let done = call(&*git, &location(&dir), state.path).map_err(|error| format!("{error:#}"));
                let after = look(&dir);
                (done, after == before, after)
            });
            let what = format!("{name}, {} beside {}", state.path, state.other);
            let is_right = match (&ours.0, is_refused(name, state)) {
                (Ok(()), None) => git.0.is_ok() && ours.2 == git.2 || !is_one && exact.0.is_ok() && ours.2 == exact.2,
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

/// The rows of Git's status in the form of ours: the two letters and the path.
fn rows_of_git(dir: &Path) -> Vec<String> {
    let text = git_ok(dir, &["status", "--porcelain=v2", "--untracked-files=all"]);
    let row = |line: &str| match line.as_bytes()[0] {
        b'?' => line.to_string(),
        b'u' => format!("u {} {}", &line[2..4], line.splitn(11, ' ').last().unwrap()),
        _ => format!("1 {} {}", &line[2..4], line.splitn(9, ' ').last().unwrap()),
    };
    text.lines().map(row).collect()
}

fn rows_of_ours(status: &RepositoryStatus) -> Vec<String> {
    let row = |row: &Change| match (row.is_untracked, row.is_unmerged) {
        (true, _) => format!("? {}", row.path),
        (_, conflict) => {
            format!("{} {}{} {}", if conflict { 'u' } else { '1' }, row.index_code, row.worktree_code, row.path)
        }
    };
    status.changes.iter().map(row).collect()
}

/// Which stages a path has, by its name and a content for each (0: no conflict).
type Entries<'a> = &'a [(&'a str, &'a [u8])];

/// One row for each path, in Git's words, and no change that is neither listed nor named. The states are made in the index, so
/// that they are there also where the disk has one file for two names; the files of both names are then what the disk makes of them.
/// (There `core.ignorecase` is on: see `stage_all_with_the_setting_wrongly_off_keeps_what_git_keeps`.)
#[test]
fn the_status_beside_other_capitals_has_one_row_for_each_path() {
    let states: [Entries<'_>; 12] = [
        &[("A", &[1, 2, 3]), ("a", &[0])],
        &[("a", &[1, 2, 3]), ("A", &[0])],
        // (no stage: the file is untracked)
        &[("A", &[1, 2, 3]), ("a", &[])],
        &[("a", &[1, 2, 3]), ("A", &[])],
        &[("d/X", &[1, 2, 3]), ("D/x", &[])],
        &[("A", &[1, 2, 3]), ("a", &[1, 2, 3])],
        &[("A", &[1, 2]), ("a", &[1, 3])],
        &[("A", &[2, 3]), ("a", &[1, 2, 3])],
        &[("d/X", &[1, 2, 3]), ("D/x", &[0])],
        &[("d/X", &[1, 2, 3]), ("D/x", &[1, 2, 3])],
        &[("d/X", &[1, 2, 3]), ("D/y", &[0])],
        &[("d/X", &[1, 2, 3]), ("D/y", &[1, 2])],
    ];
    let is_one_disk = has_one_file_for_two_names();
    if is_one_disk {
        common::not_run("the status with core.ignorecase off: wrong for a disk that ignores capitals");
    }
    let mut wrong = Vec::new();
    for entries in states {
        for edits in ["", "edited", "deleted", "staged"] {
            for ignore in if is_one_disk { &["true"][..] } else { &["false", "true"] } {
                let sb = Sandbox::new("other_capitals_status");
                let dir = sb.path("repo");
                std::fs::create_dir_all(&dir).unwrap();
                git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
                for (key, value) in
                    [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.ignorecase", "false")]
                {
                    git_ok(&dir, &["config", key, value]);
                }
                let blob = |text: &str| {
                    std::fs::write(sb.path("text"), text).unwrap();
                    git_ok(&dir, &["hash-object", "-w", sb.path("text").to_str().unwrap()]).trim().to_string()
                };
                // HEAD has "ours" of each path
                for (path, stages) in entries {
                    if stages.contains(&0) || stages.contains(&2) {
                        let entry = format!("100644,{},{path}", blob(&format!("{path} 2\n")));
                        git_ok(&dir, &["update-index", "--add", "--cacheinfo", &entry]);
                    }
                }
                git_dated_ok(&dir, T0, &["commit", "-q", "-m", "head"]);
                git_ok(&dir, &["reset", "-q", "--hard"]);
                let mut lines = String::new();
                for (path, stages) in entries.iter().filter(|(_, stages)| !stages.contains(&0)) {
                    lines += &format!("0 {}\t{path}\n", "0".repeat(40));
                    for stage in *stages {
                        lines += &format!("100644 {} {stage}\t{path}\n", blob(&format!("{path} {stage}\n")));
                    }
                }
                std::fs::write(sb.path("lines"), lines).unwrap();
                let input = std::fs::File::open(sb.path("lines")).unwrap();
                let done =
                    common::command().current_dir(&dir).args(["update-index", "--index-info"]).stdin(input).status();
                assert!(done.unwrap().success());
                let last = entries[1].0;
                if entries[1].1.is_empty() {
                    write(&dir, last, "untracked\n");
                }
                match edits {
                    "staged" if entries[1].1.contains(&0) => {
                        write(&dir, last, "staged\n");
                        git_ok(&dir, &["add", "--", last]);
                    }
                    "edited" => write(&dir, last, "edited by hand\n"),
                    // (HEAD does not have the file of a path without "ours")
                    "deleted" if dir.join(last).exists() => std::fs::remove_file(dir.join(last)).unwrap(),
                    _ => {}
                }
                git_ok(&dir, &["config", "core.ignorecase", ignore]);
                let status = native().status(&location(&dir)).unwrap();
                let (mut ours, mut git) = (rows_of_ours(&status), rows_of_git(&dir));
                ours.sort();
                git.sort();
                // a name without a conflict, beside another that differs only in capitals, is named and not compared; Git
                // reads the one file for both
                let untold: Vec<&str> =
                    entries.iter().filter(|(_, stages)| stages.contains(&0)).map(|(p, _)| *p).collect();
                let is_one = *ignore == "true" && entries[0].0.eq_ignore_ascii_case(entries[1].0);
                let untold = if is_one { untold } else { Vec::new() };
                git.retain(|row| !untold.iter().any(|path| row.ends_with(&format!(" {path}"))));
                let unread: Vec<&str> = status.unread.iter().map(|one| one.path.as_str()).collect();
                if ours != git || unread != untold {
                    wrong.push(format!(
                        "{entries:?} {edits}, ignorecase {ignore}\n  ours {ours:?}\n  Git  {git:?}\n  unread {:?}",
                        status.unread
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The names of files that the index has in several capitals, each of its spellings.
fn in_several_capitals(dir: &Path) -> Vec<String> {
    let names = git_ok(dir, &["ls-files"]);
    let names: Vec<&str> = names.lines().collect();
    let has_another = |name: &&&str| names.iter().any(|other| other != *name && other.eq_ignore_ascii_case(name));
    names.iter().filter(has_another).map(|name| name.to_string()).collect()
}

/// A name that HEAD has in one spelling and the index in another, on a disk that still lists the one of HEAD, as after a merge that
/// is not committed yet and brings the new spelling: both halves of what is staged are shown, "Unstage" of what is shown takes
/// both back, and a commit holds nothing that was not shown. (The disk of `where_capitals_do_not_count` has one file for both
/// names; the state is made in the index, so that the disk keeps its spelling.)
#[test]
fn both_halves_of_a_staged_rename_in_capitals_are_shown() {
    type Names<'a> = &'a [&'a str];
    // (what HEAD and the disk have, what the index has)
    let states: [(Names<'_>, Names<'_>); 4] = [
        (&["Readme"], &["README"]),
        (&["Docs/a"], &["docs/a"]),
        // one file of the folder has the new spelling, or both
        (&["Docs/a", "Docs/b"], &["Docs/b", "docs/a"]),
        (&["Docs/a", "Docs/b"], &["docs/a", "docs/b"]),
    ];
    let shown = |mut rows: Vec<Change>| {
        rows.sort_by(|a, b| a.path.cmp(&b.path));
        let row = |row: &Change| {
            let old = row.old_path.as_deref().unwrap_or("-");
            format!("{}{} {} from {old}", row.index_code, row.worktree_code, row.path)
        };
        rows.iter().map(row).collect::<Vec<_>>()
    };
    let is_staged = |row: &Change| !matches!(row.index_code, '.' | '?' | ' ');
    let plain = Plain::with(Vec::new());
    let mut wrong = Vec::new();
    let mut count = 0;
    for ignore in ["true", "false"] {
        if ignore == "false" && has_one_file_for_two_names() {
            common::not_run("a staged rename in capitals with core.ignorecase off: wrong for this disk");
            continue;
        }
        for (in_head, in_index) in &states {
            // what the index has of it: the same content, another one, one that Git still pairs; and an edit after that
            for staged in ["the same", "another", "alike", "the same, edited"] {
                let what = format!("ignorecase {ignore}: HEAD {in_head:?}, index {in_index:?}, {staged}");
                let make = |name: &str| {
                    let sb = Sandbox::new(name);
                    let dir = sb.path("repo");
                    std::fs::create_dir_all(&dir).unwrap();
                    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
                    for (key, value) in
                        [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.ignorecase", ignore)]
                    {
                        git_ok(&dir, &["config", key, value]);
                    }
                    for path in in_head.iter().chain(&["z.txt"]) {
                        write(&dir, path, &format!("{path}\n{LONG}"));
                    }
                    git_ok(&dir, &["add", "-A"]);
                    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "one"]);
                    for (old, new) in in_head
                        .iter()
                        .map(|old| (*old, *in_index.iter().find(|new| new.eq_ignore_ascii_case(old)).unwrap()))
                    {
                        if old == new {
                            continue;
                        }
                        let content = match staged {
                            "another" => format!("nothing of {old}\n"),
                            "alike" => format!("{old}\n{}", LONG.replace('2', "two")),
                            _ => format!("{old}\n{LONG}"),
                        };
                        std::fs::write(sb.path("text"), content).unwrap();
                        let id = git_ok(&dir, &["hash-object", "-w", sb.path("text").to_str().unwrap()]);
                        let entry = format!("100644,{},{new}", id.trim());
                        let exact = ["-c", "core.ignorecase=false", "update-index"];
                        git_ok(&dir, &[&exact[..], &["--force-remove", old]].concat());
                        git_ok(&dir, &[&exact[..], &["--add", "--cacheinfo", &entry]].concat());
                        if staged == "the same, edited" {
                            write(&dir, old, &format!("{old}\n{}", LONG.replace('8', "eight")));
                        }
                    }
                    (sb, dir)
                };
                for action in ["unstage all", "unstage the first", "commit", "a watch"] {
                    count += 1;
                    let (ours, theirs) = (make("capitals_halves"), make("capitals_halves_git"));
                    let git = native();
                    let run = |git: &dyn Writes, dir: &Path| {
                        let at = location(dir);
                        let rows = git.rows(&at).unwrap();
                        let mut staged: Vec<Change> = rows.iter().filter(|row| is_staged(row)).cloned().collect();
                        staged.sort_by(|a, b| a.path.cmp(&b.path));
                        let done = match action {
                            "unstage all" => git.unstage(&at, &staged),
                            "unstage the first" => git.unstage(&at, &staged[..1]),
                            "commit" => git.commit(&at, "two", None, None, &Cancel::new()),
                            _ => Ok(()),
                        };
                        assert!(done.is_ok(), "{what}, {action}: {done:?}");
                        let state = git_ok(dir, &["ls-files", "-s"]) + &git_ok(dir, &["rev-parse", "HEAD^{tree}"]);
                        // (after one half is taken back, both names are in the index: ours names them and does not compare them)
                        let several = if ignore == "true" { in_several_capitals(dir) } else { Vec::new() };
                        let after = git.rows(&at).unwrap().into_iter().filter(|row| !several.contains(&row.path));
                        (shown(rows), state, shown(after.collect()), several)
                    };
                    let (we, they) = (run(&git, &ours.1), run(&plain, &theirs.1));
                    if we != they {
                        wrong.push(format!("{what}, {action}\n  ours {we:?}\n  Git  {they:?}"));
                    }
                    let unread = git.status(&location(&ours.1)).unwrap().unread;
                    assert_eq!(unread.iter().map(|one| &one.path).collect::<Vec<_>>(), we.3.iter().collect::<Vec<_>>());
                    match action {
                        // nothing is in the commit that was not shown
                        "commit" => {
                            let changed =
                                git_ok(&ours.1, &["show", "--no-renames", "--name-only", "--format=", "HEAD"]);
                            let unshown: Vec<&str> = changed
                                .lines()
                                .filter(|path| !we.0.iter().any(|row| row.split(' ').any(|word| word == *path)))
                                .collect();
                            if !unshown.is_empty() {
                                wrong.push(format!("{what}: committed and not shown: {unshown:?}, shown {:?}", we.0));
                            }
                        }
                        // one of the two spellings is reported, or the folder: the same rows as from a full status
                        "a watch" => {
                            let (dir, at) = (&ours.1, location(&ours.1));
                            let git = native();
                            let all = WatchJournal { since: u64::MAX, now: 0, paths: None };
                            git.status_since(&at, &all).unwrap();
                            let reports = in_head.iter().chain(in_index.iter()).copied().chain(["docs", "Docs"]);
                            // (a watch reports only what the disk has)
                            let reports = reports.filter(|report| dir.join(report).exists());
                            for (n, report) in (0..).zip(reports) {
                                let there = in_head[0];
                                write(dir, there, &format!("{there}\n{LONG}line {n}\n"));
                                let journal =
                                    WatchJournal { since: n, now: n + 1, paths: Some(vec![report.to_string()]) };
                                // (only a report that names the file that was changed has to know of it)
                                let small = |path: &str| match ignore {
                                    "true" => format!("{}/", path.to_ascii_lowercase()),
                                    _ => format!("{path}/"),
                                };
                                let names_it = small(there).starts_with(&small(report));
                                let since = shown(git.status_since(&at, &journal).unwrap().changes);
                                assert_eq!(git.last_route("status"), Some("incremental"), "{what}, {report}");
                                if !names_it {
                                    git.status_since(&at, &WatchJournal { paths: None, ..journal }).unwrap();
                                    continue;
                                }
                                let git_says = shown(plain.rows(&at).unwrap());
                                if since != git_says {
                                    wrong.push(format!(
                                        "{what}, a report of {report}\n  ours {since:?}\n  Git  {git_says:?}"
                                    ));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {count}\n{}", wrong.len(), wrong.join("\n"));
    println!("{count} states");
}

/// What the actions do with a change to the other name, which the status can only name: none of them loses it, and none ends
/// with a status that says nothing of it. (There is no "discard all"; what throws changes away is the abort.)
#[test]
fn no_action_beside_a_conflict_loses_the_change_to_the_other_name() {
    if has_one_file_for_two_names() {
        common::not_run("the actions beside a conflict: this disk has one file for both names");
        return;
    }
    for (conflict, other) in [("A", "a"), ("a", "A"), ("d/X", "D/x")] {
        for edit in ["edited", "deleted", "staged", "staged and edited"] {
            for action in ["stage", "stage and commit", "stash", "abort", "abort by Git"] {
                let what = format!("{other} {edit} beside {conflict}, {action}");
                let sb = Sandbox::new("other_capitals_actions");
                let dir = sb.path("repo");
                std::fs::create_dir_all(&dir).unwrap();
                git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
                for (key, value) in
                    [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.ignorecase", "false")]
                {
                    git_ok(&dir, &["config", key, value]);
                }
                write(&dir, other, "other\n");
                for (n, (branch, text)) in
                    [("main", "base\n"), ("theirs", "theirs\n"), ("main", "ours\n")].iter().enumerate()
                {
                    if n > 0 {
                        git_ok(&dir, &["switch", "-q", if n == 1 { "-c" } else { "--no-guess" }, branch]);
                    }
                    write(&dir, conflict, text);
                    git_ok(&dir, &["add", "-A"]);
                    git_dated_ok(&dir, T0 + n as i64, &["commit", "-q", "-m", text.trim()]);
                }
                assert!(!git_try_env(&dir, &dated(T0 + 5), &["merge", "-q", "theirs"]).ok(), "{what}: a conflict");
                let at_edit = |text| {
                    write(&dir, other, text);
                };
                match edit {
                    "edited" => at_edit("work\n"),
                    "deleted" => std::fs::remove_file(dir.join(other)).unwrap(),
                    _ => {
                        at_edit("staged\n");
                        git_ok(&dir, &["add", "--", other]);
                        if edit != "staged" {
                            at_edit("work\n");
                        }
                    }
                }
                git_ok(&dir, &["config", "core.ignorecase", "true"]);
                let (git, at) = (native_dated(T0 + 100), location(&dir));
                let names_it = |status: &RepositoryStatus| {
                    status.unread.iter().any(|one| one.path == other)
                        || status.changes.iter().any(|row| row.path == other)
                };
                let status = git.status(&at).unwrap();
                assert!(names_it(&status), "{what}: before");
                let state = || {
                    let entry = git_ok(&dir, &["-c", "core.ignorecase=false", "ls-files", "-s", "--", other]);
                    (std::fs::read_to_string(dir.join(other)).ok(), entry)
                };
                let before = state();
                let rows: Vec<Change> = status.changes.iter().filter(|row| row.can_stage()).cloned().collect();
                let outcome = match action {
                    "stage" => git.stage(&at, &rows),
                    "stage and commit" => {
                        write(&dir, conflict, "resolved\n");
                        git.stage(&at, &rows).unwrap();
                        git.commit(&at, "merged", None, None, &Cancel::new())
                    }
                    "stash" => git.stash(&at, None, true, &Cancel::new()).map(drop),
                    "abort" => {
                        let lost = git.count_lost_with_merge(&at);
                        lost.and_then(|lost| {
                            let is_named = format!("{lost:?}").contains(&format!("{other:?}"));
                            let done = git.abort_merge(&at, &lost, None, &Cancel::new()).map(drop);
                            assert!(
                                is_named || state().0 == before.0,
                                "{what}: lost without a word: {lost:?}, {done:?}"
                            );
                            done
                        })
                    }
                    _ => {
                        let done = git_try_env(&dir, &[], &["merge", "--abort"]);
                        println!("{what}: {} {:?} => {:?}", done.text(), before, state());
                        continue;
                    }
                };
                println!("{what}: {:?} {before:?} => {:?}", outcome.map_err(|error| format!("{error:#}")), state());
                if action != "abort" {
                    assert_eq!(state(), before, "{what}");
                    assert!(names_it(&git.status(&at).unwrap()), "{what}: afterwards");
                }
            }
        }
    }
}

/// `core.ignorecase` off on a disk that ignores capitals, a setting that no `git init` makes there: whatever the status says of two
/// names with one file, staging all of it and committing drops no file that Git keeps, and no content.
#[test]
fn stage_all_with_the_setting_wrongly_off_keeps_what_git_keeps() {
    if !has_one_file_for_two_names() {
        common::not_run("stage all with core.ignorecase wrongly off: this disk has two files for two names");
        return;
    }
    let mut wrong = Vec::new();
    for (path, other) in [("A", "a"), ("a", "A"), ("d/X", "D/x"), ("d/X", "D/y"), ("D/x", "d/y")] {
        for edit in ["", "edited", "deleted"] {
            let [ours, git] = ["ours", "git"].map(|who| {
                let sb = Sandbox::new("other_capitals_off");
                let dir = sb.path("repo");
                make(&dir, &State { path, other }, |_, _| {});
                match edit {
                    "edited" => write(&dir, path, "work\n"),
                    "deleted" => std::fs::remove_file(dir.join(path)).unwrap(),
                    _ => {}
                }
                let git = native_dated(T0 + 100);
                let rows = git.status(&location(&dir)).unwrap().changes;
                let said = if who == "ours" {
                    let done = git.stage(&location(&dir), &rows).map_err(|error| format!("{error:#}"));
                    format!("{done:?} {:?}", rows.iter().map(|r| (&r.worktree_code, &r.path)).collect::<Vec<_>>())
                } else {
                    format!("{:?} {}", git_ok(&dir, &["status", "--porcelain"]), git_ok(&dir, &["add", "-A"]))
                };
                (git_ok(&dir, &["ls-files", "-s"]), said)
            });
            println!("{path} beside {other} {edit}: {} | ours {} | Git {}", ours.0 == git.0, ours.1, git.1);
            if ours.0 != git.0 {
                wrong.push(format!("{path} beside {other} {edit}\n{}{}\nGit\n{}{}", ours.0, ours.1, git.0, git.1));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The path that the refusal of a new submodule names is one that works, and `.gitmodules` and the index then have the same
/// path; also where the index has the folder in both spellings.
#[test]
fn a_submodule_beside_other_capitals_goes_where_the_refusal_says() {
    allow_folders();
    for (tracked, typed, named) in [
        (&["D/y"][..], "d/X", Some("D/X")),
        (&["D/y", "d/z"], "d/X", Some("D/X")),
        (&["D/y", "d/z"], "D/X", None),
        (&["A/z", "a/b/c"], "A/B/X", Some("a/b/X")),
        (&["D/y"], "e/X", None),
    ] {
        let sb = Sandbox::new("other_capitals_submodule");
        let (dir, library) = (sb.path("repo"), sb.path("library"));
        for repo in [&dir, &library] {
            std::fs::create_dir_all(repo).unwrap();
            git_ok(repo, &["init", "-q", "--initial-branch=main"]);
            for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.ignorecase", "false")]
            {
                git_ok(repo, &["config", key, value]);
            }
        }
        write(&library, "l.txt", "l\n");
        for path in tracked {
            let id = git_ok(&dir, &["hash-object", "-w", library.join("l.txt").to_str().unwrap()]);
            git_ok(&dir, &["update-index", "--add", "--cacheinfo", &format!("100644,{},{path}", id.trim())]);
        }
        git_ok(&library, &["add", "-A"]);
        for repo in [&dir, &library] {
            git_dated_ok(repo, T0, &["commit", "-q", "-m", "one"]);
        }
        git_ok(&dir, &["config", "core.ignorecase", "true"]);
        let address = library.to_str().unwrap();
        let mut path = typed;
        if let Some(named) = named {
            let error =
                native().add_submodule(&location(&dir), address, typed, None, None, &Cancel::new()).unwrap_err();
            assert!(
                format!("{error:#}").contains(&format!("Use the path '{named}'.")),
                "{tracked:?} {typed}: {error:#}"
            );
            assert!(!dir.join(".gitmodules").exists() && !dir.join(".git/modules").exists(), "{tracked:?} {typed}");
            path = named;
        }
        native().add_submodule(&location(&dir), address, path, None, None, &Cancel::new()).unwrap();
        assert_eq!(git_ok(&dir, &["config", "-f", ".gitmodules", &format!("submodule.{path}.path")]).trim(), path);
        assert!(git_ok(&dir, &["ls-files", "-s"]).lines().any(|line| line.ends_with(&format!(" 0\t{path}"))), "{path}");
    }
}

#[test]
fn where_capitals_do_not_count() {
    common::again_where_capitals_do_not_count(&[]);
}
