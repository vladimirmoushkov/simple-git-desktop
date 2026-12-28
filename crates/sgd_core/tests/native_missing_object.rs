//! Every write of the engine (`common/writes.rs`), in a partial clone in which one object was not downloaded: each object in
//! turn, whether the write needs it or not. What the person is told is held against the files: "Nothing was changed" is said
//! only where it is true, whichever read it was that did not find the object. For the bare words of libgit2 and Git the
//! engine has a list of the writes that say it: it is the list of those that are shown here.

#![cfg(unix)]

mod common;
#[path = "common/formats.rs"]
mod formats;
#[path = "common/stands.rs"]
mod stands;
#[path = "common/writes.rs"]
mod writes;

use common::{Sandbox, command, native, run};
use std::collections::{BTreeMap, BTreeSet};
use std::mem::ManuallyDrop;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// In a process of its own: the scene is prepared for the write of this name, in this folder.
const TASK: &str = "SGD_MISSING_TASK";

/// Each write once, by its shortest name.
fn table() -> Vec<writes::Row> {
    let mut rows = writes::writes();
    let ends = [
        "_noticing",
        "_with_progress",
        "_cancellable",
        "_agreed",
        "_as_seen",
        "_with",
        "_with_cancel",
        "_with_placement",
    ];
    rows.retain(|row| !ends.iter().any(|end| row.name.ends_with(end)));
    rows
}

fn there(root: &Path) -> ManuallyDrop<writes::Scene> {
    ManuallyDrop::new(writes::Scene::there(formats::Kind::FilesSha1, root))
}

#[test]
fn a_scene_is_prepared() {
    let Ok(task) = std::env::var(TASK) else { return };
    let (name, root) = task.split_once('\n').unwrap();
    (table().into_iter().find(|row| row.name == name).unwrap().before)(&there(Path::new(root)));
}

/// All files below `folder`.
fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let (mut found, mut open) = (BTreeMap::new(), vec![folder.to_path_buf()]);
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).unwrap().flatten() {
            let path = entry.path();
            match entry.file_type().unwrap() {
                kind if kind.is_dir() => open.push(path),
                kind if kind.is_symlink() => drop(found.insert(path, b"a link".to_vec())),
                _ => drop(found.insert(path.clone(), std::fs::read(&path).unwrap())),
            }
        }
    }
    found
}

/// What the second has otherwise, for a person: not an object more, nor the two files that Git writes before it looks whether a
/// merge or a pull goes on.
fn changed(before: &BTreeMap<PathBuf, Vec<u8>>, after: &BTreeMap<PathBuf, Vec<u8>>) -> Vec<PathBuf> {
    let paths = before.keys().chain(after.keys()).collect::<BTreeSet<_>>();
    let counts = |path: &Path| {
        let text = path.to_string_lossy();
        !text.contains(".git/objects/") && !path.ends_with("ORIG_HEAD") && !path.ends_with("FETCH_HEAD")
    };
    paths.into_iter().filter(|path| counts(path) && before.get(*path) != after.get(*path)).cloned().collect()
}

/// The writes that make the trees of what is staged, and write into the index that they are made, before they read the commit
/// that HEAD names. Without that commit, and only then, the index is another file with the same entries. (No partial clone lacks
/// it.)
const INDEX_KNOWS_ITS_TREES: [&str; 2] = ["commit", "continue_cherry_pick"];

/// All that an index says of its files: the entries with their marks, and the sides of the conflicts that were resolved.
fn entries(repo: &Path, index: &[u8], file: &Path) -> String {
    std::fs::write(file, index).unwrap();
    let list = |args: &[&str]| {
        let done = command().current_dir(repo).env("GIT_INDEX_FILE", file).arg("ls-files").args(args).output().unwrap();
        assert!(done.status.success() && done.stderr.is_empty(), "{done:?}");
        String::from_utf8_lossy(&done.stdout).into_owned()
    };
    let said = list(&["-t", "-v", "--stage", "--debug"]) + &list(&["--resolve-undo"]);
    std::fs::remove_file(file).unwrap();
    said
}

/// Every object of `repo` in a file of its own.
fn loose_objects(repo: &Path) -> Vec<PathBuf> {
    let (objects, apart) = (repo.join(".git/objects"), repo.join(".git/packs apart"));
    if objects.join("pack").exists() {
        std::fs::rename(objects.join("pack"), &apart).unwrap();
        for entry in std::fs::read_dir(&apart).unwrap().flatten() {
            if entry.path().extension().is_some_and(|ending| ending == "pack") {
                let pack = std::fs::File::open(entry.path()).unwrap();
                let done = command().current_dir(repo).args(["unpack-objects", "-q"]).stdin(pack).output().unwrap();
                assert!(done.status.success(), "{done:?}");
            }
        }
        std::fs::remove_dir_all(&apart).unwrap();
    }
    files(&objects).into_keys().filter(|path| path.parent().unwrap().file_name().unwrap().len() == 2).collect()
}

/// The writes that say it for bare words ("object not found - ..."), which don't tell whether something was written before: each with
/// the name of its kind in the engine's list, `UNCHANGED` in partial_clone.rs.
const SAY_IT: [(&str, &str); 18] = [
    ("abort_cherry_pick", "abort a cherry-pick"),
    ("abort_merge", "abort a merge"),
    ("add_worktree", "add a worktree"),
    ("apply_stash", "apply a stash"),
    ("bring_large_files_for_switch", "switch branches"),
    ("check_switch_before_stash", "switch branches"),
    ("cherry_pick", "cherry-pick"),
    ("commit", "commit"),
    ("continue_cherry_pick", "continue a cherry-pick"),
    ("leave_stopped_switch", "switch branches"),
    ("merge_branch", "merge a branch"),
    ("remove_worktree", "remove a worktree"),
    ("skip_cherry_pick", "skip a commit of a cherry-pick"),
    ("squash_commits", "squash commits"),
    ("stash", "create a stash"),
    ("switch", "switch branches"),
    ("undo_commit", "undo a commit"),
    ("unstage", "unstage files"),
];

#[derive(Default)]
struct Found {
    wrong: Vec<String>,
    /// Those of `SAY_IT` that are seen.
    say_it: BTreeSet<&'static str>,
    /// Those of `INDEX_KNOWS_ITS_TREES` that are seen.
    knows_its_trees: BTreeSet<&'static str>,
}

/// One write with each object missing.
fn with_each_object_missing(row: &writes::Row) -> Found {
    let scene = writes::Scene::new(formats::Kind::FilesSha1, "missing");
    let root = scene.fixture.sandbox.root.clone();
    let prepared = stands::in_a_process("a_scene_is_prepared", TASK, &format!("{}\n{}", row.name, root.display()));
    assert!(prepared.status.success(), "{}: {prepared:?}", row.name);
    let repo = &scene.fixture.repo;
    run(repo, &["config", "remote.origin.promisor", "true"]);
    let objects = loose_objects(repo);
    let head = scene.id("main");
    let kept = Sandbox::new("missing-kept");
    let kept = kept.path(&["scene"]);
    stands::copy(&root, &kept);
    let mut whole = files(&root);
    let mut found = Found::default();
    // what is said without this object, and what is changed then
    let mut without = |object: &Path, is_partial: bool| {
        let apart = root.with_extension("lost");
        std::fs::rename(object, &apart).unwrap();
        let config = repo.join(".git/config");
        let set = std::fs::read_to_string(&config).unwrap();
        if !is_partial {
            std::fs::write(&config, set.replace("promisor = true", "promisor = false")).unwrap();
        }
        let before = files(&root);
        // (what a call asks Git for before it can fail too)
        let ended = catch_unwind(AssertUnwindSafe(|| (row.call)(&native(writes::dated()), &there(&root))));
        let after = files(&root);
        if after == before && is_partial {
            std::fs::rename(&apart, object).unwrap();
        } else {
            std::fs::remove_file(&apart).unwrap();
            stands::copy(&kept, &root);
            whole = files(&root);
        }
        assert!(files(&root) == whole, "{}: the scene is as it was", row.name);
        let said = match ended {
            Err(_) => String::from("panic"),
            Ok(Ok(())) => String::from("done"),
            Ok(Err(error)) => format!("{error:#}"),
        };
        let changed = changed(&before, &after);
        let has_its_entries = changed.len() == 1 && changed[0].ends_with("index") && {
            let of = |files: &BTreeMap<_, Vec<u8>>| entries(repo, &files[&changed[0]], &root.with_extension("index"));
            of(&before) == of(&after)
        };
        (said, changed, has_its_entries)
    };
    for object in &objects {
        let (said, changed, has_its_entries) = without(object, true);
        if !said.to_lowercase().contains("nothing was changed") {
            continue;
        }
        let name = object.strip_prefix(&root).unwrap().to_string_lossy();
        let is_head = name.replace(['/', '\\'], "").ends_with(&head);
        if has_its_entries && is_head && INDEX_KNOWS_ITS_TREES.contains(&row.name) {
            found.knows_its_trees.insert(row.name);
        } else if !changed.is_empty() {
            found.wrong.push(format!("{}, without {name}: {said}\n   and changed is {changed:?}", row.name));
        }
        if said.contains("is a partial clone") {
            // (in a whole clone the words are left as they come)
            let (words, ..) = without(object, false);
            let words = words.strip_prefix("fatal: ").unwrap_or(&words);
            let bare = ["object not found - ", "the git_object of id '", "invalid object "];
            if bare.iter().any(|begin| words.starts_with(begin)) {
                found.say_it.insert(row.name);
            }
        }
    }
    found
}

#[test]
fn nothing_was_changed_is_said_only_where_it_is_true() {
    if std::env::var(TASK).is_ok() {
        return;
    }
    // (the first scene of the process, before there are threads: it sets the environment)
    drop(writes::Scene::new(formats::Kind::FilesSha1, "first"));
    let (rows, next, all) = (table(), AtomicUsize::new(0), Mutex::new(Found::default()));
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                while let Some(row) = rows.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let found = with_each_object_missing(row);
                    let mut all = all.lock().unwrap();
                    all.wrong.extend(found.wrong);
                    all.say_it.extend(found.say_it);
                    all.knows_its_trees.extend(found.knows_its_trees);
                }
            });
        }
    });
    let all = all.into_inner().unwrap();
    assert!(all.wrong.is_empty(), "{}:\n{}", all.wrong.len(), all.wrong.join("\n"));
    assert_eq!(all.say_it, SAY_IT.map(|(row, _)| row).into());
    let listed: BTreeSet<&str> = sgd_core::partial_clone_unchanged_for_tests().into_iter().collect();
    assert_eq!(listed, SAY_IT.map(|(_, kind)| kind).into(), "the engine's list");
    assert_eq!(all.knows_its_trees, INDEX_KNOWS_ITS_TREES.into());
}
