//! How a repository stands before and after a write that did not get to its end, for the tests that stop writes: what a person
//! has in it, what is where, which locks are there. And the other process that such a write runs in.

// (each test program uses a part of it)
#![allow(dead_code)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use crate::common::{self, run_input};

/// This program once more, in a process of its own that runs only `test`, with `variable` set to `task`.
pub fn in_a_process(test: &str, variable: &str, task: &str) -> Output {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(variable, task)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let begun = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if begun.elapsed() > Duration::from_secs(60) {
            child.kill().unwrap();
            panic!("{task}: no answer in a minute: {:?}", child.wait_with_output());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    child.wait_with_output().unwrap()
}

pub fn lines_of(output: &Output, start: &str) -> Vec<String> {
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    // (the test program's own words can stand before the first)
    text.lines().filter_map(|line| line.split_once(start)).map(|(_, rest)| rest.to_string()).collect()
}

pub fn copy(from: &Path, to: &Path) {
    let _ = std::fs::remove_dir_all(to);
    assert!(Command::new("cp").arg("-a").args([from, to]).status().unwrap().success());
}

/// What Git says of a checkout, without a word that stops the test.
pub fn ask(folder: &Path, args: &[&str]) -> String {
    ask_with(common::command().args(args), folder)
}

fn ask_with(git: &mut Command, folder: &Path) -> String {
    let Ok(output) = git.current_dir(folder).output() else {
        return format!("[no folder {}]", folder.display());
    };
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() {
        text.push_str(&format!("[{:?}] {}", output.status.code(), String::from_utf8_lossy(&output.stderr)));
    }
    text
}

/// Files below `folder`, by their path in it; not those in a `.git`.
pub fn files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).into_iter().flatten().flatten() {
            match entry.file_type().unwrap() {
                kind if kind.is_dir() && entry.file_name() != ".git" && !entry.path().join("HEAD").exists() => {
                    open.push(entry.path())
                }
                kind if kind.is_file() && entry.file_name() != ".git" => found.push(entry.path()),
                _ => (),
            }
        }
    }
    found
}

/// What a person has: the commits that names and logs lead to, what is staged, and the contents of the files.
pub fn belongings(repo: &Path, checkouts: &[PathBuf]) -> BTreeSet<String> {
    let mut held = BTreeSet::new();
    let reached = ask(repo, &["rev-list", "--objects", "--no-object-names", "--all", "--reflog", "--indexed-objects"]);
    held.extend(reached.lines().map(String::from));
    let mut paths = String::new();
    for checkout in checkouts.iter().filter(|folder| folder.exists()) {
        held.extend(ask(checkout, &["ls-files", "-s"]).lines().filter_map(|l| l.split(' ').nth(1)).map(String::from));
        held.extend(ask(checkout, &["rev-parse", "HEAD"]).lines().map(String::from));
        for file in files(checkout) {
            paths.push_str(&format!("{}\n", file.display()));
        }
    }
    held.extend(run_input(repo, &paths, &["hash-object", "--no-filters", "--stdin-paths"]).lines().map(String::from));
    // the contents that pointers name
    for file in files(&repo.join(".git/lfs/objects")) {
        held.extend(ask(repo, &["hash-object", "--no-filters", &file.to_string_lossy()]).lines().map(String::from));
    }
    held
}

/// Git's status of a checkout by what its files hold, never by the clock.
///
/// A file whose times and size are those in the index is unchanged for Git, but one that is as new as the index is read. The two
/// answers differ for the content of a Git LFS file, because this Git has no filter `lfs`: it is a change when it is read. So the
/// end of a second between the file and the index made another answer. Git gets a copy of the index here that is older than
/// every file: it reads them all. (And the look leaves the index as it was.)
fn status(checkout: &Path) -> String {
    let index = ask(checkout, &["rev-parse", "--path-format=absolute", "--git-path", "index"]);
    let copy = checkout.with_extension("index");
    if let Ok(bytes) = std::fs::read(index.trim_end()) {
        std::fs::write(&copy, bytes).unwrap();
        let file = std::fs::File::options().write(true).open(&copy).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1)).unwrap();
    }
    let mut git = common::command();
    git.env("GIT_INDEX_FILE", &copy).env("GIT_OPTIONAL_LOCKS", "0");
    let text = ask_with(git.args(["status", "--porcelain=v2", "--branch", "--untracked-files=all"]), checkout);
    let _ = std::fs::remove_file(&copy);
    text
}

/// Which content each file of Git LFS holds. (The status says the same of a pointer and of a content when the entry is the other's.)
fn large_files(checkout: &Path) -> String {
    let names = ask(checkout, &["ls-files", "-z", "--", ":(attr:filter=lfs)"]);
    let holds = |name: &str| match checkout.join(name).exists() {
        true => ask(checkout, &["hash-object", "--no-filters", "--", name]),
        false => "nothing\n".to_string(),
    };
    names.split_terminator('\0').map(|name| format!("{name} holds {}", holds(name))).collect()
}

/// How things stand: names, checkouts, what is changed there, what is in progress.
pub fn standing(repo: &Path, checkouts: &[PathBuf]) -> String {
    let mut text = ask(repo, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)"]);
    text += &ask(repo, &["stash", "list", "--format=%gd %gs %T"]);
    text += &ask(repo, &["config", "--local", "--list"]);
    text += &ask(repo, &["worktree", "list", "--porcelain"]);
    for checkout in checkouts.iter().filter(|folder| folder.exists()) {
        text += &status(checkout);
        text += &large_files(checkout);
        for name in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "MERGE_MSG", "sequencer", "sgd-merging", "sgd-switching"] {
            let place = ask(checkout, &["rev-parse", "--path-format=absolute", "--git-path", name]);
            if Path::new(place.trim()).exists() {
                // (two checkouts can have one each)
                text += &format!("{name} of {}\n", checkout.file_name().unwrap().display());
            }
        }
    }
    text
}

/// What the second has otherwise.
pub fn difference(wanted: &str, found: &str) -> String {
    let (a, b): (BTreeSet<&str>, BTreeSet<&str>) = (wanted.lines().collect(), found.lines().collect());
    let missing = a.difference(&b).map(|line| format!("-{line}"));
    missing.chain(b.difference(&a).map(|line| format!("+{line}"))).collect::<Vec<_>>().join(" ; ")
}

pub fn locks(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).into_iter().flatten().flatten() {
            let path = entry.path();
            match entry.file_type().unwrap().is_dir() {
                true => open.push(path),
                false if path.extension().is_some_and(|end| end == "lock") => {
                    found.push(path.strip_prefix(folder).unwrap().display().to_string())
                }
                false => (),
            }
        }
    }
    found.sort();
    found
}

/// The two newest stashes have the same files, staged files and untracked files.
pub fn newest_stash_is_there_twice(repo: &Path) -> bool {
    let trees = |stash: &str| {
        let tree = |part: &str| ask(repo, &["rev-parse", "--verify", "--quiet", &format!("{stash}{part}^{{tree}}")]);
        ["", "^2", "^3"].map(tree)
    };
    let newest = trees("stash@{0}");
    !newest[0].contains("[Some(") && newest == trees("stash@{1}")
}

/// Lock files and half-written files below `folder`.
pub fn leftovers(folder: &Path) -> Vec<String> {
    let mut found = locks(folder);
    let mut open = vec![folder.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
            if entry.file_type().unwrap().is_dir() {
                open.push(path);
            } else if name.contains(".sgd-") || name.starts_with("tmp_") || name.starts_with(".tmp-") {
                found.push(path.strip_prefix(folder).unwrap().display().to_string());
            }
        }
    }
    found
}

/// How things are: what a person has, how it stands, and what should not be there.
pub struct Looks {
    pub holds: BTreeSet<String>,
    pub stands: String,
    pub wrong: Vec<String>,
}

impl Looks {
    /// Of the `checkouts` (the first is the main one) and the other repositories in the folder `root`.
    pub fn at(root: &Path, checkouts: &[PathBuf]) -> Looks {
        let mut wrong = Vec::new();
        for folder in checkouts.iter().chain([&root.join("remote.git"), &root.join("origin.git")]) {
            if folder.exists() {
                let checked = ask(folder, &["fsck", "--connectivity-only", "--no-dangling", "--no-progress"]);
                wrong.extend(checked.lines().map(|line| format!("fsck: {line}")));
            }
        }
        wrong.extend(leftovers(root).into_iter().map(|file| format!("left: {file}")));
        Looks { holds: belongings(&checkouts[0], checkouts), stands: standing(&checkouts[0], checkouts), wrong }
    }

    /// For the process that started this one.
    pub fn print(&self, mark: &str) {
        self.holds.iter().for_each(|line| println!("{mark}HOLDS|{line}"));
        self.stands.lines().for_each(|line| println!("{mark}STANDS|{line}"));
        self.wrong.iter().for_each(|line| println!("{mark}WRONG|{line}"));
    }

    pub fn read(output: &Output, mark: &str) -> Looks {
        let lines = |kind: &str| lines_of(output, &format!("{mark}{kind}|"));
        Looks {
            holds: lines("HOLDS").into_iter().collect(),
            stands: lines("STANDS").iter().map(|line| format!("{line}\n")).collect(),
            wrong: lines("WRONG"),
        }
    }

    /// Where these stand between how it was `before` the write and `after` one that nothing stopped.
    pub fn is(&self, before: &Looks, after: &Looks) -> String {
        match () {
            _ if self.stands == before.stands => "as before".to_string(),
            _ if self.stands == after.stands => "as after".to_string(),
            _ => format!("other: {}", difference(&after.stands, &self.stands)),
        }
    }

    /// What is lost and what is in the way. (What the write itself lets go is not missed, and what was wrong before is not its
    /// doing.)
    pub fn is_wrong(&self, before: &Looks, after: &Looks) -> Vec<String> {
        let kept = before.holds.intersection(&after.holds);
        let lost = kept.filter(|id| !self.holds.contains(*id)).map(|id| format!("lost {id}"));
        let is_known = |line: &&String| before.wrong.contains(line) || after.wrong.contains(line);
        lost.chain(self.wrong.iter().filter(|line| !is_known(line)).cloned()).collect()
    }
}
