//! "Delete file…" and "Discard changes…" (`Git::discard`) against Git as the oracle: `git restore` and `git clean` on
//! a copy of the same repository, then the working files, the index and the status compared. The copy in the stash list
//! is then applied with Git over exactly what the discard left, and Undo puts everything back. After that the refusals,
//! each with the proof that nothing changed, and what the person writes while the discard runs.

#[path = "common/mod.rs"]
mod common;
#[path = "native_discard/full_disk.rs"]
mod full_disk;
#[path = "native_discard/more_rows.rs"]
mod more_rows;
#[path = "native_discard/newer_work.rs"]
mod newer_work;
#[path = "native_discard/odd_repositories.rs"]
mod odd_repositories;
#[path = "native_discard/random.rs"]
mod random;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, CannotKeep, Change, DiscardList, DiscardPreview, Discarded, Git, Keep, StashEntry};
use std::collections::BTreeMap;
use std::path::Path;
use support::*;

/// Every file, link and folder of the checkout (not the Git folder), with the bytes, the execute bit and the target.
fn files(dir: &Path) -> BTreeMap<String, String> {
    fn walk(top: &Path, folder: &Path, found: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(top).unwrap().to_string_lossy().replace('\\', "/");
            if name == ".git" {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_symlink() {
                found.insert(name, format!("-> {}", std::fs::read_link(&path).unwrap().display()));
            } else if meta.is_dir() {
                found.insert(format!("{name}/"), "folder".to_string());
                walk(top, &path, found);
            } else {
                #[cfg(unix)]
                let executable = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o100 != 0;
                #[cfg(not(unix))]
                let executable = false;
                found.insert(
                    name,
                    format!(
                        "{:?}{}",
                        String::from_utf8_lossy(&std::fs::read(&path).unwrap()),
                        if executable { " x" } else { "" }
                    ),
                );
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(dir, dir, &mut found);
    found
}

#[derive(Debug, PartialEq, Eq, Clone)]
struct State {
    files: BTreeMap<String, String>,
    index: String,
    status: String,
}

/// (the status by what the files hold: a second that ends between a file and the index is no difference)
fn state(dir: &Path) -> State {
    let old = common::OldIndex::of(dir);
    let status = git_try_env(dir, &old.variables(), &["status", "--porcelain=v2", "--untracked-files=all"]);
    assert!(status.ok(), "{}", status.text());
    State { files: files(dir), index: git_ok(dir, &["ls-files", "-s"]), status: status.stdout }
}

fn stash_list(dir: &Path) -> String {
    git_ok(dir, &["stash", "list", "--format=%H %gs"])
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let meta = std::fs::symlink_metadata(&source).unwrap();
        if meta.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(&source).unwrap(), &target).unwrap();
        } else if meta.is_dir() {
            copy_folder(&source, &target);
        } else {
            std::fs::copy(&source, &target).unwrap();
        }
    }
}

fn lines(from: usize, to: usize) -> String {
    (from..to).map(|at| format!("line {at}\n")).collect()
}

fn fixture(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    write(dir, ".gitignore", "*.log\nign/\n");
    write(dir, "a.txt", "one\ntwo\nthree\n");
    write(dir, "b.txt", "bee\n");
    write(dir, "sub/c.txt", "see\n");
    write(dir, "d/f.txt", "dee eff\n");
    write(dir, "old name.txt", &lines(0, 12));
    write(dir, "run.sh", "#!/bin/sh\n");
    executable(&dir.join("run.sh"), true);
    link(dir, "a.txt", "link");
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first line\n\nsecond paragraph"]);
}

#[cfg(unix)]
fn executable(path: &Path, on: bool) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(if on { 0o755 } else { 0o644 })).unwrap();
}

#[cfg(not(unix))]
fn executable(_path: &Path, _on: bool) {}

fn link(dir: &Path, target: &str, name: &str) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, dir.join(name)).unwrap();
    #[cfg(not(unix))]
    write(dir, name, target);
}

fn remove(dir: &Path, name: &str) {
    std::fs::remove_file(dir.join(name)).unwrap();
}

fn engine() -> Git {
    native_dated(T0 + 600)
}

/// The rows of the list that name one of `paths`.
fn rows(git: &Git, dir: &Path, list: DiscardList, paths: &[&str]) -> Vec<Change> {
    let status = git.status(&location(dir)).unwrap();
    let unchanged = |code: char| code == '.' || code == ' ';
    let found: Vec<Change> = status
        .changes
        .into_iter()
        .filter(|change| paths.contains(&change.path.as_str()))
        .filter(|change| match list {
            DiscardList::Unstaged => change.is_untracked || !unchanged(change.worktree_code),
            DiscardList::Staged => !change.is_untracked && !unchanged(change.index_code),
        })
        .collect();
    assert_eq!(found.len(), paths.len(), "the list has not all of {paths:?}: {found:?}");
    found
}

fn preview(git: &Git, dir: &Path, list: DiscardList, paths: &[&str]) -> anyhow::Result<DiscardPreview> {
    git.discard_preview(&location(dir), &rows(git, dir, list, paths), list)
}

fn keep() -> Keep {
    Keep::AsStash("Discarded: the chosen files".to_string())
}

fn discard(git: &Git, dir: &Path, list: DiscardList, paths: &[&str]) -> anyhow::Result<Discarded> {
    let preview = preview(git, dir, list, paths)?;
    git.discard(&location(dir), &preview, &keep(), None, &Cancel::new())
}

fn entry(git: &Git, dir: &Path) -> StashEntry {
    git.stashes(&location(dir)).unwrap().into_iter().next().expect("a stash")
}

struct Scene {
    name: &'static str,
    setup: fn(&Path),
    list: DiscardList,
    chosen: &'static [&'static str],
    /// Git's commands for the same discard.
    git: &'static [&'static [&'static str]],
    /// What `git stash show` names, the untracked files included.
    shown: &'static [&'static str],
}

/// The discard beside Git's, the copy applied with Git and with the engine, and Undo.
fn check(scene: &Scene) {
    let name = scene.name;
    let sb = Sandbox::new(name);
    let dir = sb.path("engine");
    fixture(&dir);
    (scene.setup)(&dir);
    let before = state(&dir);
    let twin = sb.path("git");
    copy_folder(&dir, &twin);
    for command in scene.git {
        git_ok(&twin, command);
    }
    let git = engine();
    let done = discard(&git, &dir, scene.list, scene.chosen).unwrap_or_else(|error| panic!("{name}: {error:#}"));
    let after = state(&dir);
    assert_eq!(after, state(&twin), "{name}: the discard beside Git's");
    assert!(done.notices.is_empty(), "{name}: {:?}", done.notices);
    let list = stash_list(&dir);
    assert!(list.ends_with("On main: Discarded: the chosen files\n"), "{name}: {list}");
    assert!(done.copy.as_ref().is_some_and(|copy| list.starts_with(copy.as_str())), "{name}: {list}");

    let shown = git_ok(
        &dir,
        &["-c", "core.quotepath=false", "stash", "show", "--include-untracked", "--name-only", "--no-renames"],
    );
    let mut shown: Vec<&str> = shown.lines().collect();
    shown.sort_unstable();
    assert_eq!(shown, scene.shown, "{name}: what `git stash show` names");

    // Git applies the copy over exactly what the discard left. It refuses `--index` where the copy has a staged part and
    // something else is staged, with a stash of its own too ("would be overwritten by merge").
    let differs = |arguments: &[&str]| !git_try(&dir, arguments).ok();
    let beside_others =
        differs(&["diff", "--quiet", "stash@{0}^1", "stash@{0}^2"]) && differs(&["diff", "--cached", "--quiet"]);
    let others_stay = |applied: &State| {
        let chosen = |line: &&str| !scene.chosen.iter().any(|path| line.ends_with(&format!("\t{path}")));
        for line in after.index.lines().filter(chosen) {
            assert!(applied.index.lines().any(|other| other == line), "{name}: another file's staged state: {line}");
        }
    };
    for index in [false, true] {
        if index && beside_others {
            continue;
        }
        let trial = sb.path(if index { "apply-index" } else { "apply" });
        copy_folder(&dir, &trial);
        let mut arguments = vec!["stash", "apply"];
        arguments.extend(index.then_some("--index"));
        let said = git_try(&trial, &arguments);
        assert!(said.ok(), "{name}: git {arguments:?}: {}", said.text());
        let applied = state(&trial);
        assert_eq!(applied.files, before.files, "{name}: the files after git {arguments:?}");
        if index {
            assert_eq!(applied, before, "{name}: after git stash apply --index");
        } else {
            others_stay(&applied);
        }
    }
    // and so does the engine's own apply, which keeps the staged state where it can
    let trial = sb.path("own-apply");
    copy_folder(&dir, &trial);
    let own = git.apply_stash(&location(&trial), &entry(&git, &trial), false, &Cancel::new());
    if beside_others {
        // it keeps to `--index` and refuses as that does; it changes nothing (Git's refusal unstages the other files)
        let error = own.err().unwrap_or_else(|| panic!("{name}: the engine's apply went through"));
        assert!(format!("{error:#}").contains("Index was not unstashed"), "{name}: {error:#}");
        assert_eq!(state(&trial), after, "{name}: after the engine's refused apply");
    } else {
        own.unwrap_or_else(|error| panic!("{name}: the engine's apply: {error:#}"));
        assert_eq!(state(&trial), before, "{name}: after the engine's apply");
    }

    let notices = git
        .undo_discard(&location(&dir), &done, None, &Cancel::new())
        .unwrap_or_else(|error| panic!("{name}: undo: {error:#}"));
    assert!(notices.is_empty(), "{name}: {notices:?}");
    assert_eq!(state(&dir), before, "{name}: after Undo");
    assert_eq!(stash_list(&dir), "", "{name}: the copy goes after a full Undo");
}

fn change_a(dir: &Path) {
    write(dir, "a.txt", "one\nTWO\nthree\n");
}

/// A staged change of a line and another one of the same line.
fn staged_and_more(dir: &Path) {
    write(dir, "a.txt", "one\nTWO\nthree\n");
    git_ok(dir, &["add", "a.txt"]);
    write(dir, "a.txt", "one\n2\nthree\n");
}

#[test]
fn a_changed_file_of_the_unstaged_list_goes_back_to_the_index() {
    check(&Scene {
        name: "modified",
        setup: change_a,
        list: DiscardList::Unstaged,
        chosen: &["a.txt"],
        git: &[&["restore", "--worktree", "--", "a.txt"]],
        shown: &["a.txt"],
    });
    check(&Scene {
        name: "deleted",
        setup: |dir| remove(dir, "b.txt"),
        list: DiscardList::Unstaged,
        chosen: &["b.txt"],
        git: &[&["restore", "--worktree", "--", "b.txt"]],
        shown: &["b.txt"],
    });
}

#[cfg(unix)]
#[test]
fn types_bits_and_links_go_back_too() {
    check(&Scene {
        name: "types",
        setup: |dir| {
            remove(dir, "a.txt");
            link(dir, "b.txt", "a.txt");
            remove(dir, "link");
            write(dir, "link", "a file now\n");
        },
        list: DiscardList::Unstaged,
        chosen: &["a.txt", "link"],
        git: &[&["restore", "--worktree", "--", "a.txt", "link"]],
        shown: &["a.txt", "link"],
    });
    check(&Scene {
        name: "bits",
        setup: |dir| {
            executable(&dir.join("b.txt"), true);
            executable(&dir.join("run.sh"), false);
            remove(dir, "link");
            link(dir, "b.txt", "link");
        },
        list: DiscardList::Unstaged,
        chosen: &["b.txt", "run.sh", "link"],
        git: &[&["restore", "--worktree", "--", "b.txt", "run.sh", "link"]],
        shown: &["b.txt", "link", "run.sh"],
    });
}

/// The staged and the further change are on the same line: an ordinary stash, with HEAD as its first parent, would
/// conflict when applied over what the discard leaves (the sheet). The copy applies.
#[test]
fn a_staged_file_changed_again_keeps_its_staged_part_and_the_copy_applies_over_it() {
    check(&Scene {
        name: "mm-unstaged",
        setup: staged_and_more,
        list: DiscardList::Unstaged,
        chosen: &["a.txt"],
        git: &[&["restore", "--worktree", "--", "a.txt"]],
        shown: &["a.txt"],
    });
}

#[test]
fn the_staged_list_takes_the_staged_and_the_further_change() {
    check(&Scene {
        name: "mm-staged",
        setup: staged_and_more,
        list: DiscardList::Staged,
        chosen: &["a.txt"],
        git: &[&["restore", "--staged", "--worktree", "--source=HEAD", "--", "a.txt"]],
        shown: &["a.txt"],
    });
    check(&Scene {
        name: "deleted-staged",
        setup: |dir| {
            git_ok(dir, &["rm", "-q", "b.txt"]);
        },
        list: DiscardList::Staged,
        chosen: &["b.txt"],
        git: &[&["restore", "--staged", "--worktree", "--source=HEAD", "--", "b.txt"]],
        shown: &["b.txt"],
    });
}

#[test]
fn a_staged_new_file_is_deleted_by_either_list_as_git_does() {
    fn added(dir: &Path) {
        write(dir, "new.txt", "new\n");
        git_ok(dir, &["add", "new.txt"]);
    }
    check(&Scene {
        name: "added",
        setup: added,
        list: DiscardList::Staged,
        chosen: &["new.txt"],
        git: &[&["restore", "--staged", "--worktree", "--source=HEAD", "--", "new.txt"]],
        shown: &["new.txt"],
    });
    check(&Scene {
        name: "added-and-changed",
        setup: |dir| {
            added(dir);
            write(dir, "new.txt", "new and more\n");
        },
        list: DiscardList::Unstaged,
        chosen: &["new.txt"],
        git: &[&["restore", "--worktree", "--", "new.txt"]],
        shown: &["new.txt"],
    });
}

#[test]
fn new_files_are_deleted_as_git_clean_deletes_them() {
    check(&Scene {
        name: "untracked",
        setup: |dir| {
            write(dir, "notes.txt", "notes\n");
            write(dir, "new/deep/x.txt", "x\n");
            write(dir, "keep/y.txt", "y\n");
            write(dir, "keep/ignored.log", "stays\n");
            write(dir, "sp ace/n\u{e9}.txt", "a name with other letters\n");
        },
        list: DiscardList::Unstaged,
        chosen: &["keep/y.txt", "new/deep/x.txt", "notes.txt", "sp ace/n\u{e9}.txt"],
        git: &[&["clean", "-f", "-q", "--", "keep/y.txt", "new/deep/x.txt", "notes.txt", "sp ace/n\u{e9}.txt"]],
        shown: &["keep/y.txt", "new/deep/x.txt", "notes.txt", "sp ace/n\u{e9}.txt"],
    });
}

/// A staged new file takes the folders it empties with it, as `git restore` does; an untracked one leaves them
/// (`new_files_are_deleted_as_git_clean_deletes_them`, `git clean`).
#[test]
fn staged_new_files_take_their_emptied_folders() {
    check(&Scene {
        name: "staged-new-folders",
        setup: |dir| {
            write(dir, "new/deep/x.txt", "x\n");
            write(dir, "keep/y.txt", "y\n");
            write(dir, "keep/ignored.log", "stays\n");
            git_ok(dir, &["add", "new/deep/x.txt", "keep/y.txt"]);
        },
        list: DiscardList::Staged,
        chosen: &["keep/y.txt", "new/deep/x.txt"],
        git: &[&["restore", "--staged", "--worktree", "--source=HEAD", "--", "keep/y.txt", "new/deep/x.txt"]],
        shown: &["keep/y.txt", "new/deep/x.txt"],
    });
}

/// One folder with an untracked file and a staged new one: two discards, one from each list, in both orders. The folder
/// stays where Git leaves it, and Undo of the second puts its file back.
#[test]
fn a_folder_of_both_kinds_stays_where_git_leaves_it() {
    let lists = [(DiscardList::Unstaged, "d/e/u"), (DiscardList::Staged, "d/e/s")];
    for order in [[0, 1], [1, 0]] {
        let (sb, dir) = case("both-kinds");
        write(&dir, "d/e/u", "u\n");
        write(&dir, "d/e/s", "s\n");
        git_ok(&dir, &["add", "d/e/s"]);
        let twin = sb.path("twin");
        copy_folder(&dir, &twin);
        let git = engine();
        let mut last = None;
        for at in order {
            let (list, path) = lists[at];
            let before = state(&dir);
            let done = discard(&git, &dir, list, &[path]).unwrap();
            match list {
                DiscardList::Unstaged => git_ok(&twin, &["clean", "-f", "-q", "--", path]),
                DiscardList::Staged => {
                    git_ok(&twin, &["restore", "--staged", "--worktree", "--source=HEAD", "--", path])
                }
            };
            assert_eq!(state(&dir), state(&twin), "{order:?}: after {path}");
            last = Some((before, done));
        }
        let (before, done) = last.expect("two discards");
        git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
        assert_eq!(state(&dir), before, "{order:?}: after Undo");
    }
}

#[test]
fn a_file_taken_out_of_the_index_that_is_still_there() {
    fn same(dir: &Path) {
        git_ok(dir, &["rm", "-q", "--cached", "b.txt"]);
    }
    fn other(dir: &Path) {
        same(dir);
        write(dir, "b.txt", "another bee\n");
    }
    // (`git stash show` compares with HEAD: where the file has its text, only the staged removal differs)
    for (name, setup, shown) in [("cached-same", same as fn(&Path), &[][..]), ("cached-other", other, &["b.txt"][..])] {
        check(&Scene {
            name,
            setup,
            list: DiscardList::Staged,
            chosen: &["b.txt"],
            git: &[&["restore", "--staged", "--worktree", "--source=HEAD", "--", "b.txt"]],
            shown,
        });
    }
}

/// The same file as a new one of the Unstaged list: it is deleted, and the staged deletion stays.
#[test]
fn a_file_taken_out_of_the_index_is_a_new_one_in_the_unstaged_list() {
    check(&Scene {
        name: "cached-new",
        setup: |dir| {
            git_ok(dir, &["rm", "-q", "--cached", "b.txt"]);
            write(dir, "b.txt", "another bee\n");
        },
        list: DiscardList::Unstaged,
        chosen: &["b.txt"],
        git: &[&["clean", "-f", "-q", "--", "b.txt"]],
        shown: &["b.txt"],
    });
}

#[test]
fn a_rename_takes_both_names() {
    fn renamed(dir: &Path) {
        git_ok(dir, &["mv", "old name.txt", "new name.txt"]);
    }
    fn renamed_and_changed(dir: &Path) {
        renamed(dir);
        write(dir, "new name.txt", &lines(0, 13));
    }
    for (name, setup) in [("renamed", renamed as fn(&Path)), ("renamed-changed", renamed_and_changed)] {
        check(&Scene {
            name,
            setup,
            list: DiscardList::Staged,
            chosen: &["new name.txt"],
            git: &[&["restore", "--staged", "--worktree", "--source=HEAD", "--", "new name.txt", "old name.txt"]],
            shown: &["new name.txt", "old name.txt"],
        });
    }
    // from the Unstaged list only the further change goes, and the rename stays staged
    check(&Scene {
        name: "renamed-unstaged",
        setup: renamed_and_changed,
        list: DiscardList::Unstaged,
        chosen: &["new name.txt"],
        git: &[&["restore", "--worktree", "--", "new name.txt"]],
        shown: &["new name.txt"],
    });
}

/// Several files at once, with others that are staged, changed and new: those are not touched, and the copy has none of
/// them.
#[test]
fn the_other_files_stay_as_they_are() {
    fn mixed(dir: &Path) {
        staged_and_more(dir);
        remove(dir, "b.txt");
        write(dir, "sub/c.txt", "staged see\n");
        git_ok(dir, &["add", "sub/c.txt"]);
        write(dir, "sub/c.txt", "and more see\n");
        write(dir, "d/f.txt", "changed, not chosen\n");
        write(dir, "extra.txt", "staged new, not chosen\n");
        git_ok(dir, &["add", "extra.txt"]);
        write(dir, "loose.txt", "new, not chosen\n");
    }
    check(&Scene {
        name: "others-unstaged",
        setup: mixed,
        list: DiscardList::Unstaged,
        chosen: &["a.txt", "b.txt"],
        git: &[&["restore", "--worktree", "--", "a.txt", "b.txt"]],
        shown: &["a.txt", "b.txt"],
    });
    check(&Scene {
        name: "others-staged",
        setup: mixed,
        list: DiscardList::Staged,
        chosen: &["a.txt"],
        git: &[&["restore", "--staged", "--worktree", "--source=HEAD", "--", "a.txt"]],
        shown: &["a.txt"],
    });
}

#[test]
fn a_file_in_the_place_of_a_folder_and_the_reverse() {
    check(&Scene {
        name: "file-for-folder",
        setup: |dir| {
            remove(dir, "d/f.txt");
            std::fs::remove_dir(dir.join("d")).unwrap();
            write(dir, "d", "a file now\n");
        },
        list: DiscardList::Unstaged,
        chosen: &["d", "d/f.txt"],
        git: &[&["clean", "-f", "-q", "--", "d"], &["restore", "--worktree", "--", "d/f.txt"]],
        shown: &["d", "d/f.txt"],
    });
    check(&Scene {
        name: "folder-for-file",
        setup: |dir| {
            remove(dir, "b.txt");
            write(dir, "b.txt/inside", "inside\n");
        },
        list: DiscardList::Unstaged,
        chosen: &["b.txt", "b.txt/inside"],
        git: &[&["clean", "-f", "-q", "--", "b.txt/inside"], &["restore", "--worktree", "--", "b.txt"]],
        shown: &["b.txt", "b.txt/inside"],
    });
    check(&Scene {
        name: "staged-file-for-folder",
        setup: |dir| {
            git_ok(dir, &["rm", "-q", "-r", "d"]);
            write(dir, "d", "a file now\n");
            git_ok(dir, &["add", "d"]);
        },
        list: DiscardList::Staged,
        chosen: &["d", "d/f.txt"],
        git: &[&["restore", "--staged", "--worktree", "--source=HEAD", "--", "d", "d/f.txt"]],
        shown: &["d", "d/f.txt"],
    });
}

/// `git restore` writes the line ends of its conversion, and `git stash apply` gives other bytes back than the file had
/// (the sheet). Undo gives the bytes.
#[test]
fn undo_gives_the_bytes_back_that_a_conversion_would_change() {
    for (name, set, attributes) in [("autocrlf", "true", ""), ("ident", "false", "*.txt ident\n")] {
        let sb = Sandbox::new(name);
        let dir = sb.path("engine");
        fixture(&dir);
        git_ok(&dir, &["config", "core.autocrlf", set]);
        if !attributes.is_empty() {
            write(&dir, ".gitattributes", attributes);
            git_ok(&dir, &["add", ".gitattributes"]);
            git_dated_ok(&dir, T0 + 1, &["commit", "-q", "-m", "attributes"]);
        }
        write(&dir, "a.txt", "one\r\ntwo\nthree $Id: typed by hand $\n");
        let before = state(&dir);
        let twin = sb.path("git");
        copy_folder(&dir, &twin);
        git_ok(&twin, &["restore", "--worktree", "--", "a.txt"]);
        let git = engine();
        let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
        assert_eq!(state(&dir), state(&twin), "{name}: the discard beside Git's");
        git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
        assert_eq!(state(&dir), before, "{name}: after Undo");
    }
}

/// A file with CR LF whose content the copy has with LF is not stored a second time: Undo makes its bytes from the copy,
/// whatever the rules of line ends are by then.
#[test]
fn undo_gives_the_bytes_back_after_the_rules_of_line_ends_changed() {
    let sb = Sandbox::new("discard_rules");
    let dir = sb.path("engine");
    fixture(&dir);
    git_ok(&dir, &["config", "core.autocrlf", "true"]);
    let written = "one\r\nchanged\r\r\n\r\nno end\r";
    write(&dir, "a.txt", written);
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    git_ok(&dir, &["config", "core.autocrlf", "false"]);
    write(&dir, ".gitattributes", "a.txt text eol=crlf\n");
    git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), written.as_bytes());
}

/// A file that another program makes at the name between the last look and the write of the bytes it had is theirs: it
/// stays, and Undo says so.
#[test]
fn a_file_made_while_undo_writes_the_bytes_stays_and_is_named() {
    let (_sb, dir) = case("made-at-the-name");
    git_ok(&dir, &["config", "core.autocrlf", "true"]);
    // (the writer gives this file CR LF, and it had none: Undo writes the bytes it had itself)
    write(&dir, "a.txt", "one\nchanged\n");
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    let reached = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = reached.clone();
    let at = dir.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
        if step == "undo:name" {
            seen.store(true, std::sync::atomic::Ordering::Relaxed);
            write(&at, "a.txt", "another program's\n");
        }
        None
    })));
    let notices = git.undo_discard(&location(&dir), &done, None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let notices = notices.unwrap();
    assert!(reached.load(std::sync::atomic::Ordering::Relaxed), "Undo wrote no bytes of its own");
    assert_eq!(read(&dir, "a.txt"), "another program's\n");
    assert!(notices.iter().any(|notice| notice.starts_with("a.txt changed while")), "{notices:?}");
    let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert!(left.iter().all(|name| !name.to_string_lossy().contains("sgd")), "{left:?}");
}

/// The old file is gone before its name is taken: where that fails, Undo says so, and where the content is.
#[test]
fn an_undo_that_cannot_take_the_name_says_that_the_file_is_gone() {
    let (_sb, dir) = case("name-not-taken");
    git_ok(&dir, &["config", "core.autocrlf", "true"]);
    write(&dir, "a.txt", "one\nchanged\n");
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    sgd_core::native_write::set_failpoint(Some(Box::new(|step| (step == "undo:name").then_some(false))));
    let notices = git.undo_discard(&location(&dir), &done, None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let notices = notices.unwrap();
    assert!(!dir.join("a.txt").exists());
    let said = notices.iter().find(|notice| notice.starts_with("a.txt could not be written as it was"));
    assert!(
        said.is_some_and(|said| said.contains("is gone from the folder") && said.contains("stash list")),
        "{notices:?}"
    );
    assert_eq!(git_ok(&dir, &["show", "stash@{0}:a.txt"]), "one\nchanged\n");
    let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert!(left.iter().all(|name| !name.to_string_lossy().contains("sgd")), "{left:?}");
}

#[cfg(unix)]
#[test]
fn undo_gives_the_permissions_back() {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new("permissions");
    let dir = sb.path("engine");
    fixture(&dir);
    write(&dir, "a.txt", "changed\n");
    std::fs::set_permissions(dir.join("a.txt"), std::fs::Permissions::from_mode(0o600)).unwrap();
    write(&dir, "new.txt", "new\n");
    std::fs::set_permissions(dir.join("new.txt"), std::fs::Permissions::from_mode(0o400)).unwrap();
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt", "new.txt"]).unwrap();
    git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    let mode = |name: &str| std::fs::metadata(dir.join(name)).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode("a.txt"), mode("new.txt")), (0o600, 0o400));
    assert_eq!(read(&dir, "new.txt"), "new\n");
}

/// Refused, and nothing changed: not a file, not the index, not the stash list.
fn refused_with(dir: &Path, list: DiscardList, paths: &[&str], words: &str) {
    let git = engine();
    let before = (state(dir), stash_list(dir));
    let error = match discard(&git, dir, list, paths) {
        Ok(done) => panic!("discarded: {done:?}"),
        Err(error) => format!("{error:#}"),
    };
    assert!(error.contains(words), "{words:?} is not in {error}");
    assert_eq!((state(dir), stash_list(dir)), before, "after: {error}");
    assert!(!dir.join(".git/index.lock").exists());
}

fn case(name: &str) -> (Sandbox, std::path::PathBuf) {
    let sb = Sandbox::new(name);
    let dir = sb.path("engine");
    fixture(&dir);
    (sb, dir)
}

/// `git restore` removes these without a word (the sheet).
#[test]
fn what_was_not_chosen_is_never_removed() {
    let (_sb, dir) = case("untracked-in-the-way");
    remove(&dir, "d/f.txt");
    std::fs::remove_dir(dir.join("d")).unwrap();
    write(&dir, "d", "a new file that was not chosen\n");
    refused_with(&dir, DiscardList::Unstaged, &["d/f.txt"], "d is where d/f.txt has to be");

    let (_sb, dir) = case("files-in-the-folder");
    remove(&dir, "b.txt");
    write(&dir, "b.txt/inside", "not chosen\n");
    refused_with(&dir, DiscardList::Unstaged, &["b.txt"], "b.txt/inside is where b.txt has to be");

    let (_sb, dir) = case("ignored-in-the-way");
    remove(&dir, "b.txt");
    write(&dir, "b.txt/kept.log", "ignored\n");
    refused_with(&dir, DiscardList::Unstaged, &["b.txt"], "b.txt/kept.log is where b.txt has to be");

    let (_sb, dir) = case("staged-in-the-way");
    git_ok(&dir, &["rm", "-q", "b.txt"]);
    write(&dir, "b.txt/inside", "staged, not chosen\n");
    git_ok(&dir, &["add", "b.txt/inside"]);
    refused_with(&dir, DiscardList::Staged, &["b.txt"], "b.txt/inside is where b.txt has to be");

    // the old name of a rename that holds a new file
    let (_sb, dir) = case("old-name-taken");
    git_ok(&dir, &["mv", "old name.txt", "new name.txt"]);
    write(&dir, "old name.txt/inside", "not chosen\n");
    refused_with(&dir, DiscardList::Staged, &["new name.txt"], "old name.txt/inside is where old name.txt has to be");
}

#[test]
fn what_git_treats_in_its_own_way_is_refused() {
    let (_sb, dir) = case("intent");
    write(&dir, "new.txt", "new\n");
    git_ok(&dir, &["add", "--intent-to-add", "new.txt"]);
    let git = engine();
    let before = state(&dir);
    let status = git.status(&location(&dir)).unwrap();
    let chosen: Vec<Change> = status.changes.into_iter().filter(|change| change.path == "new.txt").collect();
    if !chosen.is_empty() {
        assert!(git.discard_preview(&location(&dir), &chosen, DiscardList::Unstaged).is_err());
    } else {
        assert!(status.unread.iter().any(|unread| unread.path == "new.txt"));
    }
    assert_eq!(state(&dir), before);

    for (name, flag) in [("assumed", "--assume-unchanged"), ("skipped", "--skip-worktree")] {
        let (_sb, dir) = case(name);
        write(&dir, "a.txt", "changed\n");
        git_ok(&dir, &["add", "a.txt"]);
        git_ok(&dir, &["update-index", flag, "a.txt"]);
        refused_with(&dir, DiscardList::Staged, &["a.txt"], "assume-unchanged or skip-worktree");
    }

    let (_sb, dir) = case("conflict");
    git_ok(&dir, &["switch", "-q", "-c", "other"]);
    write(&dir, "a.txt", "theirs\n");
    git_ok(&dir, &["commit", "-qam", "theirs"]);
    git_ok(&dir, &["switch", "-q", "main"]);
    write(&dir, "a.txt", "ours\n");
    git_ok(&dir, &["commit", "-qam", "ours"]);
    assert!(!git_try(&dir, &["merge", "-q", "other"]).ok());
    write(&dir, "b.txt", "changed during the merge\n");
    refused_with(&dir, DiscardList::Unstaged, &["b.txt"], "Merge in progress");

    let (_sb, dir) = case("own-repository");
    std::fs::create_dir_all(dir.join("inner")).unwrap();
    git_ok(&dir.join("inner"), &["init", "-q"]);
    write(&dir, "inner/file", "of the inner one\n");
    refused_with(&dir, DiscardList::Unstaged, &["inner/"], "a repository of its own");
}

#[test]
fn every_refused_file_is_named_and_none_is_discarded() {
    let (_sb, dir) = case("several-refused");
    for name in ["a.txt", "b.txt", "sub/c.txt"] {
        write(&dir, name, "changed\n");
        git_ok(&dir, &["add", name]);
    }
    git_ok(&dir, &["update-index", "--assume-unchanged", "a.txt"]);
    git_ok(&dir, &["update-index", "--skip-worktree", "b.txt"]);
    let chosen = ["a.txt", "b.txt", "sub/c.txt"];
    refused_with(&dir, DiscardList::Staged, &chosen, "a.txt is marked assume-unchanged or skip-worktree");
    refused_with(&dir, DiscardList::Staged, &chosen, "b.txt is marked assume-unchanged or skip-worktree");

    // two that changed after the question opened
    let (_sb, dir) = case("several-changed");
    change_a(&dir);
    write(&dir, "b.txt", "changed\n");
    write(&dir, "sub/c.txt", "changed\n");
    let git = engine();
    let seen = preview(&git, &dir, DiscardList::Unstaged, &["a.txt", "b.txt", "sub/c.txt"]).unwrap();
    write(&dir, "a.txt", "newer\n");
    write(&dir, "b.txt", "newer too\n");
    let before = (state(&dir), stash_list(&dir));
    let error = git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new()).expect_err("discarded");
    let said = format!("{error:#}");
    assert!(said.contains("a.txt changed since it was read; b.txt changed since it was read"), "{said}");
    assert!(!said.contains("sub/c.txt"), "{said}");
    assert_eq!((state(&dir), stash_list(&dir)), before);
}

#[test]
fn a_file_or_a_list_that_changed_since_it_was_read_is_left_alone() {
    let git = engine();
    let run = |dir: &Path, preview: &DiscardPreview, words: &str| {
        let before = (state(dir), stash_list(dir));
        let error = git.discard(&location(dir), preview, &keep(), None, &Cancel::new()).expect_err("discarded");
        assert!(format!("{error:#}").contains(words), "{words:?} is not in {error:#}");
        assert_eq!((state(dir), stash_list(dir)), before);
    };
    // another text
    let (_sb, dir) = case("changed-text");
    change_a(&dir);
    let seen = preview(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    write(&dir, "a.txt", "written after the question\n");
    run(&dir, &seen, "a.txt changed since it was read");
    // the same size, and the modification time put back
    let (_sb, dir) = case("changed-behind-the-time");
    change_a(&dir);
    let time = std::fs::metadata(dir.join("a.txt")).unwrap().modified().unwrap();
    let seen = preview(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    write(&dir, "a.txt", "one\nSIX\nthree\n");
    std::fs::File::options().write(true).open(dir.join("a.txt")).unwrap().set_modified(time).unwrap();
    run(&dir, &seen, "a.txt changed since it was read");
    // a file that appears where one was missing
    let (_sb, dir) = case("appeared");
    remove(&dir, "b.txt");
    let seen = preview(&git, &dir, DiscardList::Unstaged, &["b.txt"]).unwrap();
    write(&dir, "b.txt", "back, with other text\n");
    run(&dir, &seen, "b.txt changed since it was read");
    // staged meanwhile
    let (_sb, dir) = case("staged-meanwhile");
    change_a(&dir);
    let seen = preview(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    git_ok(&dir, &["add", "a.txt"]);
    run(&dir, &seen, "a.txt changed since it was read");
    // HEAD moved
    let (_sb, dir) = case("head-moved");
    change_a(&dir);
    let seen = preview(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    git_ok(&dir, &["commit", "-q", "--allow-empty", "-m", "meanwhile"]);
    run(&dir, &seen, "HEAD moved");
    // the list is older than the files: it says modified, and the file is staged now
    let (_sb, dir) = case("old-list");
    change_a(&dir);
    let old = rows(&git, &dir, DiscardList::Unstaged, &["a.txt"]);
    git_ok(&dir, &["add", "a.txt"]);
    write(&dir, "a.txt", "one more\n");
    let error = git.discard_preview(&location(&dir), &old, DiscardList::Unstaged).expect_err("previewed");
    assert!(format!("{error:#}").contains("a.txt changed since it was read"), "{error:#}");
}

/// What appears while the discard runs: after the copy is in the list and before the files are written.
#[test]
fn a_file_written_between_the_copy_and_its_write_stays_and_is_named() {
    let (_sb, dir) = case("written-meanwhile");
    change_a(&dir);
    write(&dir, "b.txt", "changed bee\n");
    write(&dir, "new.txt", "new\n");
    let git = engine();
    let seen = preview(&git, &dir, DiscardList::Unstaged, &["a.txt", "b.txt", "new.txt"]).unwrap();
    let at = dir.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
        if step == "discard:files" {
            write(&at, "a.txt", "written while the discard ran\n");
            write(&at, "new.txt", "also written while the discard ran\n");
        }
        None
    })));
    let done = git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let done = done.unwrap();
    assert_eq!(read(&dir, "a.txt"), "written while the discard ran\n");
    assert_eq!(read(&dir, "new.txt"), "also written while the discard ran\n");
    assert_eq!(read(&dir, "b.txt"), "bee\n");
    assert!(done.notices.iter().any(|notice| notice.starts_with("a.txt changed while")), "{:?}", done.notices);
    assert!(done.notices.iter().any(|notice| notice.starts_with("new.txt changed while")), "{:?}", done.notices);
    assert_eq!(done.left, ["a.txt", "new.txt"]);
    assert_eq!((done.restored.as_slice(), done.deleted.len()), (&["b.txt".to_string()][..], 0));
    // the copy holds what was there when the question was answered
    assert_eq!(git_ok(&dir, &["show", "stash@{0}:a.txt"]), "one\nTWO\nthree\n");
    assert_eq!(git_ok(&dir, &["show", "stash@{0}^3:new.txt"]), "new\n");
}

/// A file written after the question was answered and before it is read for the copy: the copy would hold what the person
/// never saw, so nothing is discarded.
#[test]
fn a_file_written_while_the_copy_is_read_stops_the_discard() {
    let (_sb, dir) = case("written-while-read");
    change_a(&dir);
    let git = engine();
    let seen = preview(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    let at = dir.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
        if step == "discard:read" {
            write(&at, "a.txt", "newer than the question\n");
        }
        None
    })));
    let done = git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let error = done.expect_err("discarded");
    assert!(format!("{error:#}").contains("a.txt changed since it was read"), "{error:#}");
    assert_eq!(read(&dir, "a.txt"), "newer than the question\n");
    assert_eq!(stash_list(&dir), "");
}

/// A hook that says no to the reference stops everything before the first file.
#[test]
fn without_a_copy_nothing_is_discarded() {
    let (_sb, dir) = case("hook-says-no");
    change_a(&dir);
    common::write_hook(dir.join(".git/hooks/reference-transaction"), "#!/bin/sh\nexit 1\n").unwrap();
    refused_with(&dir, DiscardList::Unstaged, &["a.txt"], "reference-transaction");
    // the list is locked
    let (_sb, dir) = case("list-locked");
    change_a(&dir);
    write(&dir, ".git/refs/stash.lock", "");
    refused_with(&dir, DiscardList::Unstaged, &["a.txt"], "stash.lock");
    // and so is the index
    let (_sb, dir) = case("index-locked");
    change_a(&dir);
    write(&dir, ".git/index.lock", "");
    let git = engine();
    let before = (state(&dir), stash_list(&dir));
    let error = discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).expect_err("discarded");
    assert!(format!("{error:#}").contains("index.lock"), "{error:#}");
    assert_eq!((state(&dir), stash_list(&dir)), before);
}

#[test]
fn a_copy_is_left_out_only_where_none_can_be_kept() {
    let git = engine();
    let (_sb, dir) = case("copy-possible");
    change_a(&dir);
    let seen = preview(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    assert_eq!(seen.cannot_keep, None);
    let before = state(&dir);
    let error = git.discard(&location(&dir), &seen, &Keep::Nothing, None, &Cancel::new()).expect_err("discarded");
    assert!(format!("{error:#}").contains("a copy of these files can be kept"), "{error:#}");
    assert_eq!(state(&dir), before);

    // no commit yet
    let sb = Sandbox::new("unborn");
    let dir = sb.path("engine");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    write(&dir, "staged.txt", "staged\n");
    git_ok(&dir, &["add", "staged.txt"]);
    write(&dir, "staged.txt", "and more\n");
    write(&dir, "new.txt", "new\n");
    let twin = sb.path("git");
    copy_folder(&dir, &twin);
    git_ok(&twin, &["restore", "--worktree", "--", "staged.txt"]);
    git_ok(&twin, &["clean", "-f", "-q", "--", "new.txt"]);
    let seen = preview(&git, &dir, DiscardList::Unstaged, &["new.txt", "staged.txt"]).unwrap();
    assert_eq!(seen.cannot_keep, Some(CannotKeep::NoCommit));
    let error = git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new()).expect_err("discarded");
    assert!(format!("{error:#}").contains("initial commit"), "{error:#}");
    let done = git.discard(&location(&dir), &seen, &Keep::Nothing, None, &Cancel::new()).unwrap();
    assert_eq!(done.copy, None);
    assert_eq!(state(&dir), state(&twin));
    let error = git.undo_discard(&location(&dir), &done, None, &Cancel::new()).expect_err("undone");
    assert!(format!("{error:#}").contains("no copy was kept"), "{error:#}");

    // new files of more than 100 MB
    let (_sb, dir) = case("too-large");
    let large = std::fs::File::create(dir.join("large.bin")).unwrap();
    large.set_len(sgd_core::COPY_LIMIT + 1).unwrap();
    drop(large);
    let seen = git
        .discard_preview(
            &location(&dir),
            &rows(&git, &dir, DiscardList::Unstaged, &["large.bin"]),
            DiscardList::Unstaged,
        )
        .unwrap();
    assert_eq!(seen.cannot_keep, Some(CannotKeep::TooLarge));
    let done = git.discard(&location(&dir), &seen, &Keep::Nothing, None, &Cancel::new()).unwrap();
    assert_eq!((done.copy, dir.join("large.bin").exists()), (None, false));
    assert_eq!(stash_list(&dir), "");
}

#[test]
fn undo_never_writes_over_something_newer() {
    let git = engine();
    let run = |dir: &Path, done: &Discarded, words: &str| {
        let before = (state(dir), stash_list(dir));
        let error = git.undo_discard(&location(dir), done, None, &Cancel::new()).expect_err("undone");
        assert!(format!("{error:#}").contains(words), "{words:?} is not in {error:#}");
        assert_eq!((state(dir), stash_list(dir)), before);
    };
    let discarded = |name: &str| {
        let (sb, dir) = case(name);
        change_a(&dir);
        write(&dir, "new.txt", "new\n");
        let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt", "new.txt"]).unwrap();
        (sb, dir, done)
    };
    let (_sb, dir, done) = discarded("undo-written");
    write(&dir, "a.txt", "newer work\n");
    run(&dir, &done, "a.txt changed after the discard");

    let (_sb, dir, done) = discarded("undo-new-again");
    write(&dir, "new.txt", "another new file\n");
    run(&dir, &done, "new.txt changed after the discard");

    let (_sb, dir, done) = discarded("undo-staged");
    write(&dir, "a.txt", "staged later\n");
    git_ok(&dir, &["add", "a.txt"]);
    write(&dir, "a.txt", "one\ntwo\nthree\n");
    run(&dir, &done, "a.txt changed after the discard");

    let (_sb, dir, done) = discarded("undo-head");
    git_ok(&dir, &["commit", "-q", "--allow-empty", "-m", "later"]);
    run(&dir, &done, "HEAD changed after the discard");

    // a new file of another name where a folder is needed
    let (_sb, dir) = case("undo-in-the-way");
    write(&dir, "new/x.txt", "x\n");
    let done = discard(&git, &dir, DiscardList::Unstaged, &["new/x.txt"]).unwrap();
    // (the folder stayed, empty)
    std::fs::remove_dir(dir.join("new")).unwrap();
    write(&dir, "new", "a file where the folder was\n");
    run(&dir, &done, "new is where new/x.txt has to be");
}

/// With many files, which are compared by several threads: those that changed are named in the order of the records.
#[test]
fn undo_names_the_newer_files_of_many_in_their_order() {
    let (_sb, dir) = case("undo-many");
    let names: Vec<String> = (0..700).map(|file| format!("many-{file:03}.txt")).collect();
    for name in &names {
        write(&dir, name, &format!("{name}\n"));
    }
    git_ok(&dir, &["add", "."]);
    git_ok(&dir, &["commit", "-q", "-m", "many"]);
    for name in &names {
        write(&dir, name, "changed\n");
    }
    let git = engine();
    let all: Vec<&str> = names.iter().map(String::as_str).collect();
    let done = discard(&git, &dir, DiscardList::Unstaged, &all).unwrap();
    for file in [650, 7, 61] {
        write(&dir, &names[file], "newer work\n");
    }
    let before = (state(&dir), stash_list(&dir));
    let error = git.undo_discard(&location(&dir), &done, None, &Cancel::new()).expect_err("undone");
    let said = "many-007.txt, many-061.txt, many-650.txt changed after the discard";
    assert!(format!("{error:#}").contains(said), "{error:#}");
    assert_eq!((state(&dir), stash_list(&dir)), before);
}

/// A folder that becomes a link after the files were looked at: nothing is written through it.
#[cfg(unix)]
#[test]
fn a_folder_that_becomes_a_link_while_undo_runs_is_not_written_through() {
    let (_sb, dir) = case("undo-link-later");
    write(&dir, "sub/x.txt", "x\n");
    git_ok(&dir, &["add", "sub"]);
    git_ok(&dir, &["commit", "-q", "-m", "sub"]);
    write(&dir, "sub/x.txt", "changed\n");
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["sub/x.txt"]).unwrap();
    let before = stash_list(&dir);
    let at = dir.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
        if step == "undo:looked" {
            std::fs::rename(at.join("sub"), at.join("elsewhere")).unwrap();
            std::os::unix::fs::symlink("elsewhere", at.join("sub")).unwrap();
        }
        None
    })));
    let undone = git.undo_discard(&location(&dir), &done, None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let error = undone.expect_err("undone");
    println!("EVIDENCE|said {error:#}");
    assert!(format!("{error:#}").contains("sub/x.txt changed after the discard"), "{error:#}");
    assert_eq!(read(&dir, "elsewhere/x.txt"), "x\n");
    assert_eq!(stash_list(&dir), before);
}

/// What another program writes over a file right after Undo wrote it stays, and shows as changed: the index has the times
/// of the file that Undo wrote.
#[test]
fn what_is_written_over_a_file_of_an_undo_shows_as_changed() {
    let (_sb, dir) = case("undo-then-written");
    change_a(&dir);
    git_ok(&dir, &["add", "a.txt"]);
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Staged, &["a.txt"]).unwrap();
    let at = dir.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
        if step == "undo:written" {
            write(&at, "a.txt", "one\nSIX\nthree\n");
        }
        None
    })));
    let undone = git.undo_discard(&location(&dir), &done, None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    undone.unwrap();
    assert_eq!(read(&dir, "a.txt"), "one\nSIX\nthree\n");
    assert_eq!(git_ok(&dir, &["status", "--porcelain", "a.txt"]), "MM a.txt\n");
}

/// A file that another program writes while Undo runs, with the same length and the modification time put back, is still
/// noticed: before the look is repeated (Undo refuses), and before the file is written over (it stays).
#[test]
fn a_file_saved_with_its_time_put_back_while_undo_runs_stays() {
    for at_step in ["undo:read", "undo:files"] {
        let (_sb, dir) = case(&format!("undo-behind-the-time-{}", &at_step[5..]));
        change_a(&dir);
        let git = engine();
        let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
        // (old enough that the times count as sure)
        std::thread::sleep(std::time::Duration::from_millis(2_100));
        let at = dir.clone();
        sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
            if step == at_step {
                let time = std::fs::metadata(at.join("a.txt")).unwrap().modified().unwrap();
                write(&at, "a.txt", "one\ntwo\nTHREE\n");
                std::fs::File::options().write(true).open(at.join("a.txt")).unwrap().set_modified(time).unwrap();
            }
            None
        })));
        let undone = git.undo_discard(&location(&dir), &done, None, &Cancel::new());
        sgd_core::native_write::set_failpoint(None);
        match at_step {
            "undo:read" => {
                let error = undone.expect_err(at_step);
                assert!(format!("{error:#}").contains("a.txt changed after the discard"), "{error:#}");
            }
            _ => {
                let notices = undone.expect(at_step);
                assert!(notices.iter().any(|notice| notice.starts_with("a.txt changed while")), "{notices:?}");
            }
        }
        assert_eq!(read(&dir, "a.txt"), "one\ntwo\nTHREE\n", "{at_step}");
    }
}

/// A file whose stored content has CRs that staging takes out: staging makes another object of the unchanged file, and
/// its content decides.
#[test]
fn undo_takes_a_file_that_staging_makes_another_object_of() {
    let (_sb, dir) = case("undo-crlf-stored");
    write(&dir, "crlf.txt", "one\r\ntwo\r\n");
    git_ok(&dir, &["-c", "core.autocrlf=false", "add", "crlf.txt"]);
    git_ok(&dir, &["commit", "-q", "-m", "crlf"]);
    write(&dir, ".gitattributes", "*.txt text\n");
    git_ok(&dir, &["add", ".gitattributes"]);
    git_ok(&dir, &["commit", "-q", "-m", "rules"]);
    write(&dir, "crlf.txt", "one\r\nTWO\r\n");
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["crlf.txt"]).unwrap();
    git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert_eq!(read(&dir, "crlf.txt"), "one\r\nTWO\r\n");
}

/// `post-checkout` once for the whole call, after the files, with HEAD twice and 0, and not when only new files go; a
/// failing one is a notice and the files stay discarded.
#[test]
fn the_hooks_run_as_with_git_restore() {
    let log_hooks = |dir: &Path| {
        for name in ["post-checkout", "post-index-change", "reference-transaction"] {
            let text = format!("#!/bin/sh\necho \"{name} $*\" >> .git/hooks.log\ncat >> /dev/null\n");
            common::write_hook(dir.join(".git/hooks").join(name), text).unwrap();
        }
    };
    let checkouts = |dir: &Path| {
        read(dir, ".git/hooks.log")
            .lines()
            .filter(|line| line.starts_with("post-checkout"))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let git = engine();
    let (_sb, dir) = case("hooks");
    let twin = dir.parent().unwrap().join("git");
    change_a(&dir);
    remove(&dir, "b.txt");
    write(&dir, "new.txt", "new\n");
    copy_folder(&dir, &twin);
    log_hooks(&dir);
    log_hooks(&twin);
    git_ok(&twin, &["restore", "--worktree", "--", "a.txt", "b.txt"]);
    discard(&git, &dir, DiscardList::Unstaged, &["a.txt", "b.txt", "new.txt"]).unwrap();
    assert_eq!(checkouts(&dir), checkouts(&twin));
    assert_eq!(checkouts(&dir).len(), 1);
    assert!(read(&dir, ".git/hooks.log").contains("reference-transaction committed"));

    let (_sb, dir) = case("hooks-new-only");
    write(&dir, "new.txt", "new\n");
    log_hooks(&dir);
    discard(&git, &dir, DiscardList::Unstaged, &["new.txt"]).unwrap();
    assert_eq!(checkouts(&dir), Vec::<String>::new());

    let (_sb, dir) = case("hook-fails");
    change_a(&dir);
    common::write_hook(dir.join(".git/hooks/post-checkout"), "#!/bin/sh\necho no >&2\nexit 3\n").unwrap();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    assert!(done.notices.iter().any(|notice| notice.contains("post-checkout hook failed")), "{:?}", done.notices);
    assert_eq!(read(&dir, "a.txt"), "one\ntwo\nthree\n");
}

/// The app's stash list works with an entry whose first parent is the extra commit: its files and their comparison,
/// pop and drop, a push after it, and Git's `stash branch`.
#[test]
fn the_stash_list_takes_the_entry_with_the_extra_first_parent() {
    let git = engine();
    let (sb, dir) = case("list");
    staged_and_more(&dir);
    let before = state(&dir);
    discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    let copy = entry(&git, &dir);
    let base = git_ok(&dir, &["log", "-1", "--format=%s|%an|%cn|%P", "stash@{0}^1"]);
    let head = git_ok(&dir, &["rev-parse", "HEAD"]);
    assert_eq!(base, format!("Staged when a.txt was discarded|{}|{}|{head}", AUTHOR.0, COMMITTER.0));
    assert!(!git_ok(&dir, &["cat-file", "commit", "stash@{0}^1"]).contains("gpgsig"));
    let listed = git.stash_changes(&location(&dir), &copy).unwrap();
    assert_eq!(listed.iter().map(|file| (file.path.as_str(), file.code)).collect::<Vec<_>>(), [("a.txt", 'M')]);
    let request = Git::stash_diff_request(&location(&dir), &copy, &listed[0]);
    assert_eq!(request.parent.as_deref(), Some(git_ok(&dir, &["rev-parse", "stash@{0}^1"]).trim()));

    let branch = sb.path("branch");
    copy_folder(&dir, &branch);
    git_ok(&branch, &["stash", "branch", "from-the-copy"]);
    assert_eq!(files(&branch), before.files);
    assert_eq!(stash_list(&branch), "");

    let drop = sb.path("drop");
    copy_folder(&dir, &drop);
    git.drop_stash(&location(&drop), &entry(&git, &drop), &Cancel::new()).unwrap();
    assert_eq!(stash_list(&drop), "");

    let pop = sb.path("pop");
    copy_folder(&dir, &pop);
    git.apply_stash(&location(&pop), &entry(&git, &pop), true, &Cancel::new()).unwrap();
    assert_eq!((state(&pop), stash_list(&pop)), (before.clone(), String::new()));

    let after = sb.path("push-after");
    copy_folder(&dir, &after);
    write(&after, "b.txt", "later\n");
    let pushed = git.stash(&location(&after), Some("later"), true, &Cancel::new()).unwrap();
    assert!(pushed.created);
    assert_eq!(git.stashes(&location(&after)).unwrap().len(), 2);
}

#[test]
fn a_linked_worktree_and_a_detached_head() {
    let (sb, dir) = case("linked-main");
    let linked = sb.path("linked");
    git_ok(&dir, &["worktree", "add", "-q", "--detach", &linked.to_string_lossy()]);
    change_a(&linked);
    let before = state(&linked);
    let twin = sb.path("twin-linked");
    git_ok(&dir, &["worktree", "add", "-q", "--detach", &twin.to_string_lossy()]);
    change_a(&twin);
    git_ok(&twin, &["restore", "--worktree", "--", "a.txt"]);
    let git = engine();
    let done = discard(&git, &linked, DiscardList::Unstaged, &["a.txt"]).unwrap();
    assert_eq!(state(&linked), state(&twin));
    assert!(stash_list(&linked).ends_with("On (no branch): Discarded: the chosen files\n"), "{}", stash_list(&linked));
    git.undo_discard(&location(&linked), &done, None, &Cancel::new()).unwrap();
    assert_eq!(state(&linked), before);
}

/// The same with SHA-256 object names.
#[test]
fn with_sha256_names() {
    common::these_with_sha256_names(
        &["list_takes", "keeps_its_staged_part", "takes_both_names", "new_files_are_deleted"],
        &[],
    );
}
