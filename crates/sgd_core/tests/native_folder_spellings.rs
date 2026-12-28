//! One folder that the index has in two spellings, `D/y` and `d/X`. Where the disk ignores capitals it is one folder, listed under
//! one of them, and Git writes through it. Here: every move that touches `d/X`, next to Git; and what stays refused because the
//! file could be another one. On Linux the rows run on an ordinary disk and once more in a folder that ignores capitals.

#[path = "common/mod.rs"]
mod common;
#[path = "common/git_does.rs"]
mod git_does;
#[path = "native_local_writes/support.rs"]
mod support;

use git_does::{Plain, Writes};
use sgd_core::*;
use std::path::{Path, PathBuf};
use support::*;

const LONG: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";

#[test]
fn where_capitals_do_not_count() {
    common::again_on_both_disks_that_ignore_capitals(&[]);
}

fn ignores_capitals(sb: &Sandbox) -> bool {
    std::fs::write(sb.path("probe"), "").unwrap();
    sb.path("PROBE").exists()
}

fn init(dir: &Path) {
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
}

/// A commit with just these files, made without the working folder.
fn commit(sb: &Sandbox, dir: &Path, parent: Option<&str>, files: &[(&str, &str)]) -> String {
    git_ok(dir, &["read-tree", "--empty"]);
    for (path, text) in files {
        std::fs::write(sb.path("text"), text).unwrap();
        let id = git_ok(dir, &["hash-object", "-w", sb.path("text").to_str().unwrap()]);
        git_ok(dir, &["update-index", "--add", "--cacheinfo", &format!("100644,{},{path}", id.trim())]);
    }
    let tree = git_ok(dir, &["write-tree"]);
    let mut args = vec!["commit-tree", tree.trim(), "-m", "x"];
    args.extend(parent.iter().flat_map(|parent| ["-p", parent]));
    git_dated_ok(dir, T0, &args).trim().to_string()
}

/// `main` with `ours` checked out, and `more` with `theirs`, both on `base`. `core.ignorecase` is on afterwards.
fn two_branches(sb: &Sandbox, name: &str, [base, ours, theirs]: [&[(&str, &str)]; 3]) -> PathBuf {
    let dir = sb.path(name);
    init(&dir);
    let base = commit(sb, &dir, None, base);
    let main = commit(sb, &dir, Some(&base), ours);
    let more = commit(sb, &dir, Some(&base), theirs);
    git_ok(&dir, &["update-ref", "refs/heads/main", &main]);
    git_ok(&dir, &["update-ref", "refs/heads/more", &more]);
    git_ok(&dir, &["reset", "-q", "--hard"]);
    git_ok(&dir, &["config", "core.ignorecase", "true"]);
    dir
}

/// The files with their contents, by the names that the disk lists. A link is one, and not followed.
fn files(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
            let name = entry.strip_prefix(dir).unwrap().to_str().unwrap().replace('\\', "/");
            let meta = entry.symlink_metadata().unwrap();
            match () {
                () if name == ".git" => {}
                () if meta.file_type().is_symlink() => found.push(format!("{name} is a link")),
                () if meta.is_dir() => folders.push(entry),
                () => found.push(format!("{name}: {:?}", std::fs::read_to_string(&entry).unwrap())),
            }
        }
    }
    found.sort();
    found
}

fn state(dir: &Path) -> String {
    let index = git_ok(dir, &["ls-files", "--stage"]);
    let head = git_ok(dir, &["log", "-1", "--format=%T %s"]) + &std::fs::read_to_string(dir.join(".git/HEAD")).unwrap();
    format!("{index}{head}{}", files(dir).join("\n"))
}

fn git_as_program() -> Plain {
    let mut variables = base_variables();
    variables.extend(dated(T0 + 100));
    Plain::with(variables)
}

type Move = fn(&dyn Writes, &RepositoryLocation) -> anyhow::Result<()>;

fn id_of(at: &RepositoryLocation, name: &str) -> String {
    git_ok(at.worktree_path.as_ref().unwrap(), &["rev-parse", name]).trim().to_string()
}

const MOVES: [(&str, Move); 4] = [
    ("switch", |git, at| git.switch(at, "more", None, &Cancel::new())),
    ("switch there and back", |git, at| {
        git.switch(at, "more", None, &Cancel::new())?;
        git.switch(at, "main", None, &Cancel::new())
    }),
    ("merge", |git, at| git.merge_branch(at, "main", &id_of(at, "main"), "more", None, &Cancel::new())),
    ("pick", |git, at| {
        git.cherry_pick(at, &[id_of(at, "more")], &CherryPickOptions::default(), None, &Cancel::new()).map(|_| ())
    }),
];

/// Each move changes, adds or deletes the file, and the file beside it in the other spelling of the folder keeps its content.
#[test]
fn a_move_goes_through_the_one_folder_as_git_does() {
    let is_one = ignores_capitals(&Sandbox::new("folder_spellings_probe"));
    // of 60: 20 are merges and picks that write the file, 15 make its folder
    assert_eq!(moves_like_git(is_one, Some("true")), if is_one { 40 } else { 25 });
}

/// The ordinary repository on a disk that tells capitals apart: two folders, and every move is Git's.
#[test]
fn without_the_setting_the_two_folders_are_like_any_others() {
    if ignores_capitals(&Sandbox::new("folder_spellings_probe")) {
        common::not_run("core.ignorecase off or missing: wrong for a disk that ignores capitals");
        return;
    }
    for setting in [Some("false"), None] {
        assert_eq!(moves_like_git(false, setting), 60, "{setting:?}");
    }
}

/// How many moves were done. Panics where one is neither Git's nor a refusal that is known.
fn moves_like_git(is_one: bool, setting: Option<&str>) -> usize {
    let mut wrong = Vec::new();
    let mut moved = 0;
    for (path, other) in [("d/X", "D/y"), ("D/x", "d/y"), ("a/d/X", "a/D/y"), ("d/a/X", "D/y"), ("DD/e/x", "dd/E/y")] {
        let other = (other, "the other\n");
        let changed = LONG.replace('2', "two");
        let more_files = [other, (path, LONG), ("z.txt", "z\n")];
        let without = [other, ("z.txt", "z\n")];
        let with_change = [other, (path, changed.as_str()), ("z.txt", "z\n")];
        for (kind, before, after) in [
            ("changes", &more_files[..], &with_change[..]),
            ("adds", &without[..], &more_files[..]),
            ("deletes", &more_files[..], &without[..]),
        ] {
            for (name, run) in MOVES {
                let what = format!("{name} {kind} {path} beside {}", other.0);
                let [ours, git] = [&native_dated(T0 + 100) as &dyn Writes, &git_as_program()].map(|git| {
                    let sb = Sandbox::new("folder_spellings");
                    // (main has a commit of its own, so that a merge is one)
                    let own = [before, &[("own.txt", "own\n")]].concat();
                    let dir = two_branches(&sb, "repo", [before, &own, after]);
                    match setting {
                        Some(value) => git_ok(&dir, &["config", "core.ignorecase", value]),
                        None => git_ok(&dir, &["config", "--unset", "core.ignorecase"]),
                    };
                    let start = state(&dir);
                    let done = run(git, &location(&dir)).map_err(|error| format!("{error:#}"));
                    let kept = std::fs::read_to_string(dir.join(other.0)).ok();
                    assert_eq!(kept.as_deref(), Some(other.1), "{what}: {done:?}");
                    let status = git_ok(&dir, &["-c", "core.ignorecase=false", "status", "--porcelain", "-uno"]);
                    (done, state(&dir), start, status)
                });
                let is_right = match &ours.0 {
                    Ok(()) => git.0.is_ok() && ours.1 == git.1 && ours.3 == git.3,
                    Err(_) if setting != Some("true") => false,
                    // (the merge code writes no path that has a folder in two spellings)
                    Err(said) if name == "merge" || name == "pick" => {
                        kind != "deletes" && said.contains("only in capitals") && ours.1 == ours.2
                    }
                    // two folders are possible and the file's own is not there: not made beside the other one. (On the way back it
                    // is the second move that is refused, and the first one is whole.)
                    Err(said) => {
                        !is_one
                            && said.contains("spelled differently")
                            && match name {
                                "switch" => kind == "adds" && ours.1 == ours.2,
                                _ => kind != "changes" && ours.3.is_empty(),
                            }
                    }
                };
                moved += usize::from(ours.0.is_ok());
                if !is_right {
                    wrong.push(format!("{what}\n ours {:?}\n{}\n Git {:?}\n{}", ours.0, ours.1, git.0, git.1));
                }
            }
        }
    }
    println!("{moved} moves done, core.ignorecase {setting:?}");
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
    moved
}

/// What the row changes before the move.
type Before = fn(&Path);

/// The other spelling could be another file or folder: refused, with every byte as it was.
#[test]
fn a_spelling_that_is_not_certain_is_refused() {
    let sb = Sandbox::new("folder_spellings_probe");
    let is_one = ignores_capitals(&sb);
    println!("this disk {}", if is_one { "ignores capitals" } else { "tells capitals apart" });
    fn rename(dir: &Path, from: &str, to: &str) {
        std::fs::rename(dir.join(from), dir.join("between")).unwrap();
        std::fs::rename(dir.join("between"), dir.join(to)).unwrap();
    }
    // name, the disk it is for (None: any), the files beside d/X, what is done before
    type Row = (&'static str, Option<bool>, &'static [&'static str], Before);
    let rows: [Row; 6] = [
        // (here the advice helps: rename the folder)
        ("the folder has a spelling that nobody tracks", Some(true), &[], |dir| rename(dir, "dd", "DD")),
        ("two spellings are tracked and the folder has a third", Some(true), &["dD/y"], |dir| rename(dir, "dD", "Dd")),
        ("another tracked file is the same file", Some(true), &["dD/x"], |_| {}),
        ("core.ignorecase is off", Some(true), &["dD/y"], |dir| {
            git_ok(dir, &["config", "core.ignorecase", "false"]);
        }),
        ("two folders, and that of the file is gone", Some(false), &["dD/y"], |dir| {
            std::fs::remove_dir_all(dir.join("dd")).unwrap();
        }),
        ("a link is in the place of the folder", None, &["dD/y"], |dir| {
            #[cfg(unix)]
            {
                let outside = dir.with_file_name("outside");
                std::fs::rename(dir.join("dD"), &outside).unwrap();
                let _ = std::fs::remove_dir_all(dir.join("dd"));
                std::os::unix::fs::symlink(&outside, dir.join("dD")).unwrap();
            }
            #[cfg(windows)]
            {
                let outside = dir.with_file_name("outside");
                std::fs::rename(dir.join("dD"), &outside).unwrap();
                let made = std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .args([dir.join("dD"), outside])
                    .output()
                    .unwrap();
                assert!(made.status.success(), "{made:?}");
            }
        }),
    ];
    for (name, disk, beside, before) in rows {
        if disk.is_some_and(|wanted| wanted != is_one) {
            common::not_run(&format!("on this disk: {name}"));
            continue;
        }
        let path = "dd/X";
        let sb = Sandbox::new("folder_spellings_refused");
        let others: Vec<(&str, &str)> = beside.iter().map(|path| (*path, "the other\n")).collect();
        let base = [&others[..], &[(path, "one\n")]].concat();
        let theirs = [&others[..], &[(path, "two\n")]].concat();
        let dir = two_branches(&sb, "repo", [&base, &base, &theirs]);
        before(&dir);
        let outside = || dir.with_file_name("outside").exists().then(|| files(&dir.with_file_name("outside")));
        let start = (state(&dir), outside());
        let error = native_dated(T0 + 100).switch(&location(&dir), "more", None, &Cancel::new()).expect_err(name);
        println!("{name}: {error:#}");
        assert_eq!((state(&dir), outside()), start, "{name}: {error:#}");
    }
}

/// The index has the folder in three spellings. The one that the disk lists is one of them, and it is one folder: as Git does.
#[test]
fn three_spellings_of_the_one_folder_are_one_folder() {
    let beside = [("DD/a", "a\n"), ("Dd/b", "b\n"), ("dD/c", "c\n")];
    let [ours, git] = [&native_dated(T0 + 100) as &dyn Writes, &git_as_program()].map(|git| {
        let sb = Sandbox::new("folder_spellings_three");
        let base = [&beside[..], &[("dd/X", "one\n")]].concat();
        let theirs = [&beside[..], &[("dd/X", "two\n"), ("dd/new", "new\n")]].concat();
        let dir = two_branches(&sb, "repo", [&base, &base, &theirs]);
        git.switch(&location(&dir), "more", None, &Cancel::new()).unwrap();
        for (path, text) in beside {
            assert_eq!(std::fs::read_to_string(dir.join(path)).unwrap(), text);
        }
        state(&dir)
    });
    assert_eq!(ours, git);
}

/// Two real folders on a disk that tells capitals apart, with `core.ignorecase` on: each file goes into its own.
#[test]
fn two_real_folders_stay_two() {
    let sb = Sandbox::new("folder_spellings_two");
    if ignores_capitals(&sb) {
        common::not_run("two real folders: this disk has one folder for both");
        return;
    }
    let dir = two_branches(
        &sb,
        "repo",
        [&[("D/y", "y\n"), ("d/X", "one\n")], &[("D/y", "y\n"), ("d/X", "one\n")], &[("D/y", "y\n"), ("d/X", "two\n")]],
    );
    native_dated(T0 + 100).switch(&location(&dir), "more", None, &Cancel::new()).unwrap();
    assert_eq!(files(&dir), ["D/y: \"y\\n\"", "d/X: \"two\\n\""]);
}

/// What the disk does with a file that is renamed over one in other capitals: the rig for Linux keeps the new name, and this
/// says what the real disks do.
#[test]
fn the_name_after_a_rename_over_another_spelling() {
    let sb = Sandbox::new("folder_spellings_rename");
    if !ignores_capitals(&sb) {
        common::not_run("a rename over another spelling: this disk makes two files");
        return;
    }
    let dir = sb.path("names");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("Topic"), "old").unwrap();
    std::fs::write(dir.join("topic.lock"), "new").unwrap();
    std::fs::rename(dir.join("topic.lock"), dir.join("topic")).unwrap();
    println!("RENAME topic.lock to topic over Topic: the disk lists {:?}", files(&dir));
    std::fs::rename(dir.join("topic"), dir.join("TOPIC")).unwrap();
    println!("RENAME topic to TOPIC: the disk lists {:?}", files(&dir));
    assert_eq!(files(&dir).len(), 1);
}
