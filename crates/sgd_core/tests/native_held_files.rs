//! Windows: a file of a checkout that another program has open while the engine wants to replace or delete it (an editor, a virus
//! scanner). The write says which file, nothing that a person had is gone, no lock and no half-written file stays, and when the
//! file is free the same write does it all. Elsewhere an open file holds nothing up: there the test only looks whether each
//! write has files that could be held, and says "not run".

mod common;
#[path = "common/formats.rs"]
mod formats;
#[path = "common/stands.rs"]
mod stands;
#[path = "common/writes.rs"]
mod writes;

use formats::Kind;
use stands::Looks;
use std::path::{Path, PathBuf};
use writes::{Row, Scene};

/// The write, the file that is held (none: nothing is), and the folder of the scene.
const TASK: &str = "SGD_HELD_TASK";

/// The writes that replace or delete files of a checkout, and have no such row in the program of their own. (An undo and the
/// commit of a continue leave the files as they are.)
const WRITES: &[&str] = &[
    "merge_branch",
    "cherry_pick",
    "skip_cherry_pick",
    "abort_cherry_pick",
    "apply_stash",
    "pull",
    "abort_merge",
    "move_worktree",
    "check_out_recorded_submodules",
    "check_out_latest_submodule",
    "remove_submodule",
];

fn row(name: &str) -> Row {
    let mut row = writes::writes().into_iter().find(|row| row.name == name).unwrap();
    row.before = match name {
        "merge_branch" | "cherry_pick" => |scene| two_files_change(scene, &scene.fixture.repo, "feature/größe", "side"),
        "pull" => |scene| {
            writes::clean(scene);
            formats::git_at(9, &scene.fixture.repo, &["reset", "--quiet", "--hard", "origin/main"]);
            two_files_change(scene, &scene.fixture.sandbox.path(&["origin.git"]), "main", "main");
        },
        _ => row.before,
    };
    row
}

/// One more commit on `branch` of `repo` changes two files that `here` has as they were.
fn two_files_change(scene: &Scene, repo: &Path, branch: &str, here: &str) {
    let entries = |repo: &Path, branch: &str| -> Vec<String> {
        formats::git_at(9, repo, &["ls-tree", "-r", "-z", branch]).split_terminator('\0').map(str::to_string).collect()
    };
    let (theirs, ours) = (entries(repo, branch), entries(&scene.fixture.repo, here));
    let same: Vec<&str> = theirs
        .iter()
        .filter(|entry| entry.starts_with("100644 ") && ours.contains(entry))
        .map(|entry| entry.split_once('\t').unwrap().1)
        .take(2)
        .collect();
    assert_eq!(same.len(), 2, "{theirs:?} {ours:?}");
    let folder = scene.fixture.sandbox.path(&["other"]);
    let name = writes::slashed(&folder);
    formats::git_at(9, repo, &["worktree", "add", "--quiet", &name, branch]);
    for path in same {
        std::fs::write(folder.join(path), "changed by somebody else\n").unwrap();
    }
    formats::git_at(9, &folder, &["commit", "--quiet", "--all", "-m", "two files"]);
    formats::git_at(9, repo, &["worktree", "remove", &name]);
}

fn checkouts(root: &Path) -> Vec<PathBuf> {
    ["repo", "side", "stopped", "moved"].map(|name| root.join(name)).to_vec()
}

/// A copy of the folder `from` in the place of `to`.
fn copy(from: &Path, to: &Path) {
    common::try_delete(to);
    copy_into(from, to);
}

fn copy_into(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let (kind, target) = (entry.file_type().unwrap(), to.join(entry.file_name()));
        match () {
            _ if kind.is_dir() => copy_into(&entry.path(), &target),
            #[cfg(unix)]
            _ if kind.is_symlink() => {
                std::os::unix::fs::symlink(std::fs::read_link(entry.path()).unwrap(), target).unwrap()
            }
            _ => drop(std::fs::copy(entry.path(), target).unwrap()),
        }
    }
}

/// `path` as another program has it that shares it with nobody.
#[cfg(windows)]
fn held(path: &Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
}

#[cfg(not(windows))]
fn held(path: &Path) -> std::fs::File {
    unreachable!("an open file holds nothing up here: {}", path.display())
}

/// The other process: the write while the file is held, how things are when it is free again, and the same write once more.
#[test]
fn does_one_write_with_a_held_file() {
    let Ok(task) = std::env::var(TASK) else { return };
    let parts: Vec<&str> = task.split('\n').collect();
    let (name, file, root) = (parts[0], parts[1], Path::new(parts[2]));
    let scene = std::mem::ManuallyDrop::new(Scene::there(Kind::FilesSha1, root));
    let call = || match (row(name).call)(&common::native(writes::dated()), &scene) {
        Ok(()) => "done".to_string(),
        Err(error) => format!("error: {error:#}").replace('\n', " / "),
    };
    let holder = (!file.is_empty()).then(|| held(&root.join(file)));
    println!("ANSWER|{}", call());
    drop(holder);
    Looks::at(root, &checkouts(root)).print("FIRST");
    if !file.is_empty() {
        println!("AGAIN|{}", call());
        Looks::at(root, &checkouts(root)).print("SECOND");
    }
}

/// The files of the checkouts with their contents, by their path in `root`.
fn contents(root: &Path) -> Vec<(String, Vec<u8>)> {
    let folders = checkouts(root).into_iter().flat_map(|checkout| stands::files(&checkout));
    let mut found: Vec<(String, Vec<u8>)> = folders
        .map(|path| (writes::slashed(path.strip_prefix(root).unwrap()), std::fs::read(&path).unwrap_or_default()))
        .collect();
    found.sort();
    found
}

/// One line for each file that `name` replaces or deletes; each begins with `!` where something is wrong.
fn with_each_file_held(name: &str) -> Vec<String> {
    let scene = Scene::new(Kind::FilesSha1, "held");
    (row(name).before)(&scene);
    let root = scene.fixture.sandbox.root.clone();
    let kept = common::Sandbox::new("kept");
    let kept = kept.path(&["scene"]);
    copy(&root, &kept);
    let run = |file: &str| {
        let task = format!("{name}\n{file}\n{}", root.display());
        let output = stands::in_a_process("does_one_write_with_a_held_file", TASK, &task);
        let answer = stands::lines_of(&output, "ANSWER|").pop();
        (answer.unwrap_or_else(|| panic!("{name}, {file}: no answer: {output:?}")), output)
    };
    let (before, had) = (Looks::at(&root, &checkouts(&root)), contents(&root));
    let (whole, output) = run("");
    assert_eq!(whole, "done", "{name}: the write itself");
    let (after, left) = (Looks::read(&output, "FIRST"), contents(&root));
    let changed: Vec<&String> = had.iter().filter(|file| !left.contains(file)).map(|(path, _)| path).collect();
    if changed.is_empty() {
        return vec![format!("! {name} changes no file that is there")];
    }
    if !cfg!(windows) {
        return vec![format!("  {name}: not run: an open file holds nothing up here; it would be {changed:?}")];
    }
    let mut report = Vec::new();
    // (of many files some are enough)
    for file in changed.iter().take(4) {
        copy(&kept, &root);
        let (answer, output) = run(file);
        let first = Looks::read(&output, "FIRST");
        let again = stands::lines_of(&output, "AGAIN|").pop().unwrap_or_default();
        let second = Looks::read(&output, "SECOND");
        let mut wrong = first.is_wrong(&before, &after);
        wrong.extend(second.is_wrong(&before, &after));
        let last = file.rsplit('/').next().unwrap();
        if answer == "done" && first.stands != after.stands {
            wrong.push("reported as done, and is not".to_string());
        } else if answer != "done" && !answer.contains(last) && name != "move_worktree" {
            wrong.push("the file is not named".to_string());
        }
        if second.stands != after.stands {
            wrong.push("the next try does not end it".to_string());
        }
        report.push(format!(
            "{} {name} | {file} | {answer} | {} | again: {again} | {} | {wrong:?}",
            if wrong.is_empty() { " " } else { "!" },
            first.is(&before, &after),
            second.is(&before, &after),
        ));
    }
    report
}

#[test]
fn a_file_that_another_program_holds_is_named_and_the_next_try_does_the_rest() {
    if std::env::var(TASK).is_ok() {
        return;
    }
    let mut report = Vec::new();
    for name in WRITES {
        let lines = with_each_file_held(name);
        lines.iter().for_each(|line| println!("HELD{line}"));
        report.extend(lines);
    }
    let wrong: Vec<&String> = report.iter().filter(|line| line.starts_with('!')).collect();
    assert!(wrong.is_empty(), "{} of {}:\n{wrong:#?}", wrong.len(), report.len());
}
