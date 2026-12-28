//! The built-in engine writes a repository with SHA-256 object names as Git does. Every scene is made twice; the engine
//! writes in one and Git in the other, and what they leave must be equal: answers, index (entries, flags, extensions),
//! references, reflogs, objects and the files of the Git folder. Each scene runs with SHA-1 names too, and the two
//! formats must say the same (`Fixture::neutral`).
//!
//! The writes are called as the app calls them, through the write guard and the lock of the process.

mod common;
#[path = "common/formats.rs"]
mod formats;
#[path = "common/git_does.rs"]
mod git_does;

use common::{run, run_input};
use formats::{Fixture, Kind, git_at};
use git_does::{Plain, Writes};
use sgd_core::native_write::index_txn::set_before_lock_hook;
use sgd_core::native_write::{lock_held, set_failpoint};
use sgd_core::*;
use std::path::{Path, PathBuf};

const KINDS: [Kind; 2] = [Kind::FilesSha1, Kind::FilesSha256];

fn change(path: &str, index_code: char, worktree_code: char) -> Change {
    Change {
        path: path.to_string(),
        old_path: None,
        index_code,
        worktree_code,
        is_untracked: false,
        is_unmerged: false,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    }
}

fn to_stage(paths: &[&str]) -> Vec<Change> {
    paths.iter().map(|path| change(path, '.', 'M')).collect()
}

fn to_unstage(paths: &[&str]) -> Vec<Change> {
    paths.iter().map(|path| change(path, 'M', '.')).collect()
}

type Outcome = Result<(), String>;

fn told(result: anyhow::Result<()>) -> Outcome {
    result.map_err(|error| format!("{error:#}"))
}

/// What the index file holds behind its entries (the resolved conflicts), and the entries' flags. Not the cache tree:
/// which of its folders are still valid depends on which files Git read again, and a folder that is gone keeps an
/// invalid place in ours. Whether it says the truth is asked with `written_tree`.
fn index_file(git_directory: &Path, id_bytes: usize) -> String {
    let Ok(bytes) = std::fs::read(git_directory.join("index")) else { return "no index".to_string() };
    let number = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    let (version, count) = (number(4), number(8));
    let mut text = format!("version {version}, {count} entries\n");
    let mut at = 12;
    for _ in 0..count {
        let start = at;
        at += 40 + id_bytes;
        let flags = u16::from_be_bytes(bytes[at..at + 2].try_into().unwrap());
        at += 2;
        let mut extended = 0;
        if flags & 0x4000 != 0 {
            extended = u16::from_be_bytes(bytes[at..at + 2].try_into().unwrap());
            at += 2;
        }
        if version == 4 {
            while bytes[at] & 128 != 0 {
                at += 1;
            }
            at += 1;
        }
        let end = at + bytes[at..].iter().position(|byte| *byte == 0).unwrap();
        text.push_str(&format!("{flags:04x} {extended:04x} {}\n", String::from_utf8_lossy(&bytes[at..end])));
        at = if version == 4 { end + 1 } else { start + (end - start + 8) / 8 * 8 };
    }
    while at + 8 <= bytes.len() - id_bytes {
        let size = number(at + 4) as usize;
        let content = &bytes[at + 8..at + 8 + size];
        if &bytes[at..at + 4] != b"TREE" {
            text.push_str(&format!("{}: {}\n", String::from_utf8_lossy(&bytes[at..at + 4]), content.escape_ascii()));
        }
        at += 8 + size;
    }
    assert_eq!(at, bytes.len() - id_bytes, "the index of {} has another shape", git_directory.display());
    text
}

/// The tree Git makes from a copy of the index: it takes each folder the cache tree calls valid as it is.
fn written_tree(checkout: &Path, git_directory: &Path) -> String {
    let copy = git_directory.join("index.copy");
    // (what it writes goes elsewhere: Git writes the tree of an index without a valid cache tree, and not of one with it)
    let objects = git_directory.join("objects.copy");
    std::fs::create_dir_all(&objects).unwrap();
    let store = run(checkout, &["rev-parse", "--path-format=absolute", "--git-path", "objects"]);
    if std::fs::copy(git_directory.join("index"), &copy).is_err() {
        return "no index".to_string();
    }
    let output = common::command()
        .current_dir(checkout)
        .args(["-c", "core.hooksPath=no-hooks", "write-tree"])
        .env("GIT_INDEX_FILE", &copy)
        .env("GIT_OBJECT_DIRECTORY", &objects)
        .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", store.trim_end())
        .output()
        .expect("start git");
    std::fs::remove_file(&copy).unwrap();
    std::fs::remove_dir_all(&objects).unwrap();
    String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned()
}

/// The times of the engine's reflog lines are the clock's, also when `GIT_COMMITTER_DATE` is set. Git puts the logs of
/// all references in the order of those times: here they stand by reference, each in its own order.
fn without_times(logs: &str) -> String {
    let mut text = String::new();
    let mut rest = logs;
    while let Some((before, after)) = rest.split_once("@{") {
        text.push_str(before);
        rest = after.split_once('}').map_or("", |(_, rest)| rest);
    }
    text += rest;
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_by_key(|line| line.split(' ').next().unwrap_or_default().to_string());
    lines.join("\n")
}

/// What Git says when nothing is staged, without what the engine is known to leave out in either format: how far the
/// branch is from its upstream, and that the commit would be the first one.
fn without_the_known_rest(outcome: Outcome) -> Outcome {
    outcome.map_err(|text| {
        let text =
            match (text.find("Your branch is "), text.find("(use \"git push\" to publish your local commits)\n\n")) {
                (Some(start), Some(end)) if start < end => {
                    let rest = text[end..].split_once("\n\n").unwrap().1;
                    format!("{}{rest}", &text[..start])
                }
                _ => text,
            };
        text.replace("\n\nInitial commit\n\n", "\n").replace(
            "nothing to commit (create/copy files and use \"git add\" to track)",
            "nothing to commit, working tree clean",
        )
    })
}

/// The calls of a hook without those for the deletion of AUTO_MERGE, which a commit of Git announces also when there is
/// none (the engine does not, in either format).
fn without_auto_merge(calls: &str) -> String {
    let lines: Vec<&str> = calls.lines().collect();
    let about = |at: usize| lines.get(at).is_some_and(|line| line.ends_with(" AUTO_MERGE"));
    (0..lines.len()).filter(|at| !about(*at) && !about(at + 1)).map(|at| format!("{}\n", lines[at])).collect()
}

/// The variables that give a commit the time of the `step`th Git command (`formats::git_at`).
fn dated(step: u64) -> Vec<(String, String)> {
    let date = format!("{} +0000", 1_600_100_000 + step * 60);
    ["GIT_AUTHOR_DATE", "GIT_COMMITTER_DATE"].map(|name| (name.to_string(), date.clone())).to_vec()
}

fn engine_commit(git: &Git, checkout: &Path, message: &str) -> anyhow::Result<()> {
    git.commit(&git.open(checkout)?, message, None, None, &Cancel::new())
}

/// One scene of a kind, made twice: the engine writes in `ours`, Git in `theirs`.
struct Pair {
    ours: Fixture,
    theirs: Fixture,
    engine: Git,
    git: Plain,
    /// The checkout the writes are in, below the sandbox.
    checkout: &'static str,
    compared: usize,
    wrong: Vec<String>,
    said: Vec<String>,
}

fn root(fixture: &Fixture) -> &Path {
    &fixture.sandbox.root
}

impl Pair {
    fn new(kind: Kind, name: &str) -> Pair {
        Pair {
            ours: formats::make(kind, &format!("{name}_ours")),
            theirs: formats::make(kind, &format!("{name}_theirs")),
            engine: common::native([]),
            git: Plain::with(Vec::new()),
            checkout: "repo",
            compared: 0,
            wrong: Vec::new(),
            said: Vec::new(),
        }
    }

    fn at(&self, fixture: &Fixture) -> PathBuf {
        root(fixture).join(self.checkout)
    }

    /// The same preparation in both.
    fn both(&self, prepare: impl Fn(&Path)) {
        prepare(&self.at(&self.ours));
        prepare(&self.at(&self.theirs));
    }

    fn write(&self, path: &str, text: &str) {
        self.both(|checkout| {
            let file = checkout.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        });
    }

    fn git(&self, step: u64, args: &[&str]) {
        self.both(|checkout| drop(git_at(step, checkout, args)));
    }

    /// Everything the two leave, with the folder of the sandbox taken out.
    fn state(&self, fixture: &Fixture) -> String {
        let checkout = self.at(fixture);
        let place = self.engine.open(&checkout).unwrap();
        let mut text = String::new();
        let bytes = fixture.kind.hex_len() / 2;
        text.push_str(&format!("tree {}\n", written_tree(&checkout, &place.git_directory)));
        text.push_str(&index_file(&place.git_directory, bytes));
        for (name, read) in [
            ("index", formats::index as fn(&Path) -> String),
            ("status", formats::status),
            ("refs", formats::refs),
            ("reflogs", |checkout| without_times(&formats::reflogs(checkout))),
            ("log", formats::log),
        ] {
            text.push_str(&format!("== {name}\n{}\n", read(&checkout)));
        }
        for name in ["COMMIT_EDITMSG", "MERGE_MSG", "MERGE_HEAD"] {
            let content = std::fs::read(place.git_directory.join(name)).unwrap_or_default();
            text.push_str(&format!("{name}: {}\n", content.escape_ascii()));
        }
        let objects = run(&checkout, &["cat-file", "--batch-all-objects", "--batch-check"]);
        // to merge a stash the engine makes a commit of what is staged, which nothing names (with both formats)
        let commits: Vec<&str> = objects
            .lines()
            .filter(|line| line.contains(" commit "))
            .map(|line| line.split(' ').next().unwrap())
            .collect();
        let own = [&["rev-list", "--no-walk", "--author=^git stash <git@stash>"][..], &commits].concat();
        let own = if commits.is_empty() { String::new() } else { run(&checkout, &own) };
        for line in objects.lines().filter(|line| !own.lines().any(|id| line.starts_with(id))) {
            text.push_str(line);
            text.push('\n');
        }
        let mut names: Vec<String> = formats::snapshot(&place.common_directory)
            .into_keys()
            .map(|path| path.strip_prefix(&place.common_directory).unwrap().to_string_lossy().replace('\\', "/"))
            .filter(|name| !name.starts_with("objects"))
            .collect();
        names.sort();
        text.push_str(&names.join("\n"));
        text.replace(&root(fixture).to_string_lossy().replace('\\', "/"), "<root>")
    }

    fn compare(&mut self, what: &str, ours: Outcome, theirs: Outcome) {
        self.compared += 1;
        let plain = |fixture: &Fixture, outcome: &Outcome| {
            format!("{outcome:?}").replace(&root(fixture).to_string_lossy().replace('\\', "/"), "<root>")
        };
        let (said, expected) = (plain(&self.ours, &ours), plain(&self.theirs, &theirs));
        if said != expected {
            self.wrong.push(format!("{what}: the engine says {said}\n   Git says {expected}"));
        }
        let (left, right) = (self.state(&self.ours), self.state(&self.theirs));
        if left != right {
            let lines = |a: &str, b: &str| -> Vec<String> {
                let other: Vec<&str> = b.lines().collect();
                a.lines().filter(|line| !other.contains(line)).take(6).map(String::from).collect()
            };
            self.wrong.push(format!(
                "{what}: the state differs\n   ours {:#?}\n   Git's {:#?}",
                lines(&left, &right),
                lines(&right, &left)
            ));
        }
        formats::verify(&self.at(&self.ours));
        let state = self.ours.neutral(&format!(
            "{}\n{}",
            formats::index(&self.at(&self.ours)),
            formats::status(&self.at(&self.ours))
        ));
        self.said.push(format!("{what}: {}\n{state}", self.ours.neutral(&said)));
    }

    fn stage(&mut self, what: &str, paths: &[&str]) -> Outcome {
        let files = to_stage(paths);
        let ours = self.engine.open(&self.at(&self.ours)).unwrap();
        let ours = told(self.engine.stage_cancellable(&ours, &files, &Cancel::new()));
        let theirs = told(self.git.stage(&self.engine.open(&self.at(&self.theirs)).unwrap(), &files));
        self.compare(&format!("stage {what}"), ours.clone(), theirs);
        ours
    }

    fn unstage(&mut self, what: &str, paths: &[&str]) -> Outcome {
        let files = to_unstage(paths);
        let ours = self.engine.open(&self.at(&self.ours)).unwrap();
        let ours = told(self.engine.unstage_cancellable(&ours, &files, &Cancel::new()));
        let theirs = told(self.git.unstage(&self.engine.open(&self.at(&self.theirs)).unwrap(), &files));
        self.compare(&format!("unstage {what}"), ours.clone(), theirs);
        ours
    }

    fn commit(&mut self, step: u64, what: &str, message: &str) -> Outcome {
        let ours = told(engine_commit(&common::native(dated(step)), &self.at(&self.ours), message));
        let place = self.engine.open(&self.at(&self.theirs)).unwrap();
        let theirs = told(Plain::with(dated(step)).commit(&place, message, None, None, &Cancel::new()));
        if !self.theirs.repo.join(".git").join("logs").exists() && ours.is_err() {
            // Git leaves an empty index where there was none, also when it makes no first commit; the engine none
            let _ = std::fs::remove_file(self.theirs.repo.join(".git").join("index"));
        }
        self.compare(&format!("commit {what}"), ours.clone(), without_the_known_rest(theirs));
        ours
    }

    /// Both must refuse; the words around the hook's are not compared (Git ends with the hook's own output).
    fn commit_that_a_hook_refuses(&mut self, step: u64, hook: &str) -> String {
        let ours = told(engine_commit(&common::native(dated(step)), &self.at(&self.ours), "refused"));
        let place = self.engine.open(&self.at(&self.theirs)).unwrap();
        let theirs = told(Plain::with(dated(step)).commit(&place, "refused", None, None, &Cancel::new()));
        let said = ours.expect_err(hook);
        theirs.expect_err(hook);
        self.compare(&format!("commit refused by {hook}"), Err(String::new()), Err(String::new()));
        said
    }

    fn finish(self, at_least: usize) -> String {
        let kind = self.ours.kind;
        assert!(
            self.wrong.is_empty(),
            "{kind:?}, {} of {} differ:\n{}",
            self.wrong.len(),
            self.compared,
            self.wrong.join("\n")
        );
        assert!(self.compared >= at_least, "{kind:?}: only {} writes were compared", self.compared);
        self.said.join("\n")
    }
}

/// Runs the scene in both formats: each against Git, and then the two against each other.
fn in_both_formats(scene: impl Fn(Kind) -> String) {
    let [sha1, sha256] = KINDS.map(scene);
    if sha1 != sha256 {
        let other: Vec<&str> = sha1.lines().collect();
        let only: Vec<&str> = sha256.lines().filter(|line| !other.contains(line)).take(8).collect();
        panic!("SHA-256 says what SHA-1 does not: {only:#?}");
    }
}

#[test]
fn files_are_staged_and_unstaged_as_git_does() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "stage_files");
        pair.stage("a changed file", &["src/code.txt"]).unwrap();
        pair.stage("a deleted and a new file", &["docs/größe.txt", "new file ü.txt"]).unwrap();
        pair.stage("nothing new", &["src/code.txt"]).unwrap();
        pair.unstage("a changed file", &["src/code.txt"]).unwrap();
        pair.unstage("what is not staged", &["src/code.txt"]).unwrap();
        pair.unstage("a deleted and a new file", &["docs/größe.txt", "new file ü.txt"]).unwrap();
        pair.stage("no such file", &["no such file", "src/code.txt"]).unwrap_err();
        pair.unstage("no such file", &["no such file"]).unwrap_err();

        // more than a few files, in folders, one of them empty and one large
        for number in 0..200 {
            pair.write(&format!("many/{}/{number}.txt", number % 3), &"line\n".repeat(number * 10));
        }
        pair.stage("a folder", &["many"]).unwrap();
        pair.unstage("a part of it", &["many/1"]).unwrap();
        // Git goes on where the engine stopped, and the engine where Git did
        pair.git(100, &["commit", "--quiet", "-m", "the folder"]);
        pair.stage("after a commit", &["many", "src/code.txt"]).unwrap();
        pair.git(101, &["commit", "--quiet", "-m", "the rest"]);
        // so many that they are read by several threads, and restored without a look at each object
        for number in 0..200 {
            pair.write(&format!("many/{}/{number}.txt", number % 3), &format!("changed {number}\n"));
        }
        pair.stage("many files", &["many"]).unwrap();
        pair.unstage("many files", &["many"]).unwrap();
        pair.git(102, &["checkout", "--quiet", "--", "many"]);
        pair.write("many/0/0.txt", "no longer empty\n");
        // (the same size and, on most systems, the same second)
        pair.write("many/0/3.txt", &"LINE\n".repeat(30));
        pair.stage("files of the second they were written in", &["many/0/0.txt", "many/0/3.txt"]).unwrap();
        pair.write("many/0/3.txt", &"Line\n".repeat(30));
        pair.stage("again", &["many/0/3.txt"]).unwrap();
        pair.unstage("everything", &["many"]).unwrap();

        // a folder in the place of a file, and a file in the place of a folder
        pair.both(|checkout| {
            std::fs::remove_file(checkout.join("notes.txt")).unwrap();
            std::fs::remove_dir_all(checkout.join("many")).unwrap();
        });
        pair.write("notes.txt/inside.txt", "inside\n");
        pair.write("many", "a file\n");
        pair.stage("the places changed", &["notes.txt", "many"]).unwrap();
        pair.unstage("the places changed", &["notes.txt", "many"]).unwrap();
        pair.finish(18)
    });
}

#[test]
fn kinds_of_entries_are_staged_as_git_does() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "stage_kinds");
        pair.write(".gitattributes", "*.crlf text eol=crlf\n*.id ident\n");
        pair.write(".gitignore", "*.log\n");
        pair.write("a.crlf", "one\r\ntwo\r\n");
        pair.write("a.id", "$Id: whatever $\n");
        pair.write("a.log", "ignored\n");
        pair.stage("converted files", &[".gitattributes", ".gitignore", "a.crlf", "a.id"]).unwrap();
        pair.stage("an ignored file", &["a.log", "src/code.txt"]).unwrap_err();
        #[cfg(unix)]
        {
            pair.both(|checkout| {
                std::os::unix::fs::symlink("notes.txt", checkout.join("a link")).unwrap();
                common::make_executable(&checkout.join("notes.txt")).unwrap();
            });
            pair.stage("a link and an executable file", &["a link", "notes.txt"]).unwrap();
            pair.unstage("a link and an executable file", &["a link", "notes.txt"]).unwrap();
        }
        pair.write("intended.txt", "intended\n");
        pair.git(100, &["add", "--intent-to-add", "intended.txt"]);
        pair.stage("beside an intended file", &["new file ü.txt"]).unwrap();
        pair.stage("an intended file", &["intended.txt"]).unwrap();
        pair.git(100, &["update-index", "--assume-unchanged", "src/code.txt"]);
        pair.write("src/code.txt", "not looked at\n");
        pair.stage("a file assumed unchanged", &["src/code.txt"]).unwrap();
        pair.git(100, &["update-index", "--no-assume-unchanged", "src/code.txt"]);
        for version in ["4", "2"] {
            pair.git(100, &["update-index", "--index-version", version]);
            pair.write("src/code.txt", &format!("version {version}\n"));
            pair.stage(&format!("index version {version}"), &["src/code.txt"]).unwrap();
            pair.unstage(&format!("index version {version}"), &["src/code.txt"]).unwrap();
        }
        // with the cache tree Git leaves after a commit
        pair.git(101, &["commit", "--quiet", "-m", "kinds"]);
        pair.stage("one file below a cached tree", &["src/code.txt"]).unwrap();

        // the three sides of a conflict are kept for "resolve undo"
        pair.checkout = "stopped";
        pair.unstage("a conflict", &["shared.txt"]).unwrap();
        pair.stage("over the unstaged conflict", &["shared.txt"]).unwrap();
        pair.finish(12)
    });
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "stage_conflict");
        pair.checkout = "stopped";
        pair.write("shared.txt", "resolved\n");
        pair.stage("a conflict", &["shared.txt"]).unwrap();
        pair.git(102, &["cherry-pick", "--continue"]);
        pair.finish(1)
    });
}

#[test]
fn before_the_first_commit_files_are_staged_and_unstaged_as_git_does() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "stage_unborn");
        pair.checkout = "empty";
        for fixture in [&mut pair.ours, &mut pair.theirs] {
            fixture.repo = fixture.sandbox.path(&["empty"]);
        }
        pair.both(|checkout| formats::init(kind, checkout, &[]));
        pair.write("a.txt", "a\n");
        pair.write("in/b.txt", "b\n");
        pair.stage("the first files", &["a.txt", "in/b.txt"]).unwrap();
        pair.unstage("one of them", &["in/b.txt"]).unwrap();
        pair.unstage("the other", &["a.txt"]).unwrap();
        pair.stage("again", &["a.txt", "in"]).unwrap();
        pair.git(100, &["commit", "--quiet", "-m", "first"]);
        pair.write("a.txt", "changed\n");
        pair.stage("after the first commit", &["a.txt"]).unwrap();
        pair.finish(5)
    });
}

/// A submodule of the same format is a pointer; one of the other format is Git's error, with nothing staged.
#[test]
fn a_submodule_is_staged_as_git_does() {
    for kind in KINDS {
        let other = if kind.is_sha256() { Kind::FilesSha1 } else { Kind::FilesSha256 };
        let mut pair = Pair::new(kind, "stage_pointer");
        for (name, inner) in [("same", kind), ("other", other)] {
            pair.both(|checkout| {
                let module = checkout.join(name);
                formats::init(inner, &module, &[]);
                std::fs::write(module.join("m.txt"), "m\n").unwrap();
                run(&module, &["add", "m.txt"]);
                git_at(100, &module, &["commit", "--quiet", "-m", "m"]);
            });
        }
        pair.stage("a new submodule", &["same"]).unwrap();
        pair.both(|checkout| {
            drop(git_at(101, &checkout.join("same"), &["commit", "--quiet", "--allow-empty", "-m", "n"]))
        });
        pair.stage("its next commit", &["same"]).unwrap();
        pair.unstage("a new submodule", &["same"]).unwrap();
        let before = formats::snapshot(&pair.ours.repo.join(".git"));
        let files = to_stage(&["src/code.txt", "other"]);
        let place = pair.engine.open(&pair.ours.repo).unwrap();
        let ours = told(pair.engine.stage_cancellable(&place, &files, &Cancel::new())).unwrap_err();
        let theirs =
            told(pair.git.stage(&pair.engine.open(&pair.theirs.repo).unwrap(), &files)).expect_err("Git staged it");
        assert_eq!(ours, theirs, "{kind:?}: a submodule of the other format");
        let mut after = formats::snapshot(&pair.ours.repo.join(".git"));
        after.retain(|path, _| before.contains_key(path) || !path.to_string_lossy().contains("objects"));
        let names = |taken: &std::collections::BTreeMap<PathBuf, _>| taken.keys().cloned().collect::<Vec<_>>();
        assert_eq!(names(&after), names(&before), "{kind:?}: the refusal left something");
        assert_eq!(formats::index(&pair.ours.repo), formats::index(&pair.theirs.repo), "{kind:?}");
        pair.finish(3);
    }
}

/// The hook sees each change of the index, and nothing when there is none.
#[test]
fn the_hook_after_a_change_of_the_index_runs_as_with_git() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "stage_hook");
        pair.both(|checkout| {
            let hook = checkout.join(".git").join("hooks").join("post-index-change");
            std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
            common::write_hook(&hook, "#!/bin/sh\necho \"$@\" >> .git/hook-ran\n").unwrap();
            // (Git writes the index again for a file that is as new as the index)
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
            let file = std::fs::OpenOptions::new().write(true).open(checkout.join("src/code.txt")).unwrap();
            file.set_modified(old).unwrap();
        });
        pair.stage("with a hook", &["src/code.txt"]).unwrap();
        pair.stage("nothing new", &["src/code.txt"]).unwrap();
        pair.unstage("with a hook", &["src/code.txt"]).unwrap();
        let ran = |fixture: &Fixture| std::fs::read_to_string(fixture.repo.join(".git").join("hook-ran")).unwrap();
        assert_eq!(ran(&pair.ours), ran(&pair.theirs));
        assert_eq!(ran(&pair.ours).lines().count(), 2);
        pair.finish(3)
    });
}

/// The lines of the comparison with these texts, by the marker each has there.
fn picked(shown: &[PatchLine], wanted: &[&str]) -> LinePick {
    let mut pick = LinePick::default();
    for text in wanted {
        let line = shown
            .iter()
            .find(|line| {
                matches!(line.kind, PatchLineKind::Added | PatchLineKind::Removed)
                    && line.text.trim_end_matches('\r') == *text
            })
            .unwrap_or_else(|| panic!("{text:?} is not in {shown:#?}"));
        let text = text[1..].to_string();
        if line.kind == PatchLineKind::Added {
            pick.added.push(PickedLine { number: line.new_line.unwrap(), text });
        } else {
            pick.removed.push(PickedLine { number: line.old_line.unwrap(), text });
        }
    }
    pick
}

fn lines_of(place: &RepositoryLocation, kind: DiffKind, path: &str, old_path: Option<&str>) -> DiffRequest {
    DiffRequest {
        directory: place.worktree_path.clone().unwrap(),
        path: path.to_string(),
        old_path: old_path.map(str::to_string),
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

impl Pair {
    /// Stages or unstages the lines `wanted` (`+text`, `-text`) of the comparison each side shows.
    fn lines(&mut self, what: &str, kind: DiffKind, path: &str, wanted: &[&str]) -> Outcome {
        self.lines_of_renamed(what, kind, path, None, wanted)
    }

    fn lines_of_renamed(
        &mut self,
        what: &str,
        kind: DiffKind,
        path: &str,
        old_path: Option<&str>,
        wanted: &[&str],
    ) -> Outcome {
        let ours = {
            let place = self.engine.open(&self.at(&self.ours)).unwrap();
            let request = lines_of(&place, kind, path, old_path);
            let shown = self.engine.patch(&place, &request).unwrap();
            told(self.engine.apply_lines(&place, &request, &picked(&shown, wanted)))
        };
        let theirs = {
            let place = self.engine.open(&self.at(&self.theirs)).unwrap();
            let request = lines_of(&place, kind, path, old_path);
            let shown = common::oracle::patch(&request).unwrap();
            told(self.git.apply_lines(&place, &request, &picked(&shown, wanted)))
        };
        self.compare(&format!("lines, {what}"), ours.clone(), theirs);
        ours
    }
}

#[test]
fn single_lines_are_staged_and_unstaged_as_git_does() {
    use DiffKind::{Index, Untracked, Worktree};
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "lines");
        let text = |changed: &[(usize, &str)]| -> String {
            (1..=60)
                .map(|number| {
                    let new = changed.iter().find(|(at, _)| *at == number);
                    new.map_or_else(|| format!("line {number}\n"), |(_, text)| format!("{text}\n"))
                })
                .collect()
        };
        pair.write("lines.txt", &text(&[]));
        pair.write("gone.txt", "first\nsecond\n");
        pair.write("moved.txt", &text(&[]));
        pair.write("end.txt", "one\ntwo");
        pair.git(100, &["add", "lines.txt", "gone.txt", "moved.txt", "end.txt"]);
        pair.git(100, &["commit", "--quiet", "-m", "files", "--", "lines.txt", "gone.txt", "moved.txt", "end.txt"]);

        pair.write("lines.txt", &text(&[(2, "two"), (3, "three\nand more"), (40, "forty"), (60, "sixty")]));
        pair.lines("part of a hunk", Worktree, "lines.txt", &["-line 2", "+two"]).unwrap();
        pair.lines("an added line alone", Worktree, "lines.txt", &["+and more"]).unwrap();
        pair.lines("two hunks", Worktree, "lines.txt", &["-line 40", "+forty", "-line 60"]).unwrap();
        pair.lines("part of what is staged", Index, "lines.txt", &["+and more", "-line 60"]).unwrap();
        pair.lines("the rest of it", Index, "lines.txt", &["-line 2", "+two", "-line 40", "+forty"]).unwrap();

        // no line break at the end
        pair.write("end.txt", "one\ntwo\nthree");
        pair.lines("after a last line without a break", Worktree, "end.txt", &["+three"]).unwrap();
        pair.lines("it is taken back", Index, "end.txt", &["+three"]).unwrap();

        // a new file gets its entry from its lines, and loses it with them
        pair.write("fresh ü.txt", "a\nb\nc\n");
        pair.lines("a new file in part", Untracked, "fresh ü.txt", &["+b"]).unwrap();
        pair.lines("more of it", Worktree, "fresh ü.txt", &["+a", "+c"]).unwrap();
        pair.lines("a part of the new file", Index, "fresh ü.txt", &["+a"]).unwrap();
        pair.lines("all of the new file", Index, "fresh ü.txt", &["+b", "+c"]).unwrap();

        pair.both(|checkout| std::fs::remove_file(checkout.join("gone.txt")).unwrap());
        pair.lines("a deleted file in part", Worktree, "gone.txt", &["-first"]).unwrap();
        pair.lines("the rest of it", Worktree, "gone.txt", &["-second"]).unwrap();
        pair.git(101, &["rm", "--cached", "--quiet", "--ignore-unmatch", "gone.txt"]);
        pair.lines("a deletion taken back in part", Index, "gone.txt", &["-second"]).unwrap();

        pair.git(102, &["mv", "moved.txt", "to.txt"]);
        pair.write("to.txt", &text(&[(5, "five"), (50, "fifty")]));
        pair.git(102, &["add", "to.txt"]);
        pair.lines_of_renamed("a renamed file", Index, "to.txt", Some("moved.txt"), &["-line 5", "+five"]).unwrap();

        // Git goes on with what is there
        pair.git(103, &["commit", "--quiet", "-m", "what was staged"]);
        pair.lines("after a commit", Worktree, "to.txt", &["-line 5", "+five"]).unwrap();
        pair.finish(16)
    });
}

/// With `core.autocrlf` and with attributes the index holds other line ends than the file.
#[test]
fn single_lines_keep_the_line_ends_git_keeps() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "lines_ends");
        pair.write(".gitattributes", "*.crlf text eol=crlf\n*.raw -text\n");
        pair.write("a.crlf", "one\r\ntwo\r\n");
        pair.write("a.raw", "one\r\ntwo\r\n");
        pair.git(100, &["add", ".gitattributes", "a.crlf", "a.raw"]);
        pair.git(100, &["commit", "--quiet", "-m", "line ends", "--", ".gitattributes", "a.crlf", "a.raw"]);
        for path in ["a.crlf", "a.raw"] {
            pair.write(path, "one\r\nmiddle\r\ntwo\r\nlast\r\n");
            pair.lines(path, DiffKind::Worktree, path, &["+middle"]).unwrap();
            pair.lines(path, DiffKind::Index, path, &["+middle"]).unwrap();
        }
        pair.git(101, &["config", "core.autocrlf", "true"]);
        pair.write("new.txt", "one\r\ntwo\r\n");
        pair.lines("a new file", DiffKind::Untracked, "new.txt", &["+two"]).unwrap();
        pair.finish(5)
    });
}

/// The lines that were shown are no longer there, or the file has none: refused in words of the app, and nothing changes.
/// (No command of Git is told what was shown.)
#[test]
fn single_lines_that_are_not_there_are_refused() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "lines_refused");
        pair.write("bytes.bin", "a\0b\n");
        pair.write("both.txt", "base\n");
        pair.git(100, &["add", "bytes.bin", "both.txt"]);
        pair.git(100, &["commit", "--quiet", "-m", "files", "--", "bytes.bin", "both.txt"]);
        pair.write("bytes.bin", "a\0c\n");
        let line = |text: &str| LinePick {
            added: vec![PickedLine { number: 1, text: text.to_string() }],
            ..LinePick::default()
        };
        let changed = "changed since it was shown. Select the lines again.";
        let none = "The file has no changes to stage.";
        for (what, kind, path, words) in [
            ("a file that changed since", DiffKind::Worktree, "src/code.txt", format!("code.txt {changed}")),
            ("a file that is not changed", DiffKind::Worktree, "both.txt", none.to_string()),
            (
                "a binary file",
                DiffKind::Worktree,
                "bytes.bin",
                "bytes.bin is a binary file: it is staged whole.".to_string(),
            ),
            ("nothing staged", DiffKind::Index, "both.txt", none.to_string()),
            ("a new file that is staged by now", DiffKind::Untracked, "both.txt", format!("both.txt {changed}")),
        ] {
            let place = pair.engine.open(&pair.at(&pair.ours)).unwrap();
            let request = lines_of(&place, kind, path, None);
            let ours = told(pair.engine.apply_lines(&place, &request, &line("not there")));
            pair.compare(what, ours, Err(words));
        }
        pair.finish(5)
    });
}

/// Another program's change of the index is kept when it ends before ours has the lock, and is waited for no longer
/// than the lock is there; the stamp tells the app about each.
#[test]
fn a_change_by_git_in_between_is_kept_and_noticed() {
    in_both_formats(|kind| {
        let fixture = formats::make(kind, "stage_between");
        let git = common::native([]);
        let repo = fixture.repo.clone();
        let place = git.open(&repo).unwrap();
        let stamp = git.read_repository_stamp(&place);
        let hooked = repo.clone();
        set_before_lock_hook(Some(Box::new(move || {
            run_input(&hooked, "new file ü.txt\n", &["update-index", "--add", "--stdin"]);
        })));
        let staged = git.stage_cancellable(&place, &to_stage(&["src/code.txt"]), &Cancel::new());
        set_before_lock_hook(None);
        staged.unwrap();
        let listed = run(&repo, &["-c", "core.quotepath=false", "diff", "--cached", "--name-only"]);
        assert_eq!(listed.lines().collect::<Vec<_>>(), ["new file ü.txt", "notes.txt", "src/code.txt"], "{kind:?}");
        let ours = git.read_repository_stamp(&place);
        assert!(ours.compare_to(Some(&stamp)).has(RepositoryChanges::INDEX), "{kind:?}: our own change");
        std::thread::sleep(std::time::Duration::from_millis(12)); // the clock of the file system
        run(&repo, &["add", "docs"]);
        let theirs = git.read_repository_stamp(&place);
        assert!(theirs.compare_to(Some(&ours)).has(RepositoryChanges::INDEX), "{kind:?}: Git's change");

        // a lock another program holds
        std::fs::write(place.git_directory.join("index.lock"), "").unwrap();
        let before = formats::snapshot(&repo);
        let mut said = String::new();
        for unstage in [false, true] {
            let write = if unstage { Git::unstage_cancellable } else { Git::stage_cancellable };
            let error = write(&git, &place, &to_stage(&["src/code.txt"]), &Cancel::new()).unwrap_err();
            assert!(lock_held(&error).is_some(), "{kind:?}: {error:#}");
            assert_eq!(formats::snapshot(&repo), before, "{kind:?}: the refused write changed something");
            said.push_str(&format!("{error:#}\n"));
        }
        fixture.neutral(&said)
    });
}

/// A write that fails or dies at each of its steps leaves the index as it was, whole, and the next one works.
#[test]
fn a_write_that_stops_at_a_step_leaves_a_whole_index() {
    in_both_formats(|kind| {
        let mut said = String::new();
        for unstage in [false, true] {
            for step in ["index:locked", "index:written", "index:install"] {
                for dies in [false, true] {
                    let fixture = formats::make(kind, "stage_stops");
                    let git = common::native([]);
                    let place = git.open(&fixture.repo).unwrap();
                    let (write, path) = if unstage {
                        (Git::unstage_cancellable as Write, "notes.txt")
                    } else {
                        (Git::stage_cancellable as Write, "src/code.txt")
                    };
                    let before = std::fs::read(place.git_directory.join("index")).unwrap();
                    let reached = std::rc::Rc::new(std::cell::Cell::new(0));
                    let seen = reached.clone();
                    set_failpoint(Some(Box::new(move |name| {
                        (name == step).then(|| {
                            seen.set(seen.get() + 1);
                            dies
                        })
                    })));
                    let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        write(&git, &place, &to_stage(&[path]), &Cancel::new())
                    }));
                    set_failpoint(None);
                    assert_eq!(reached.get(), 1, "{kind:?}: {step} was not reached");
                    let what = format!("unstage {unstage}, {step}, dies {dies}");
                    match attempt {
                        Err(_) => assert!(dies, "{kind:?}, {what}: a panic"),
                        Ok(result) => said.push_str(&format!("{what}: {:#}\n", result.expect_err(&what))),
                    }
                    assert!(before == std::fs::read(place.git_directory.join("index")).unwrap(), "{kind:?}, {what}");
                    let lock = place.git_directory.join("index.lock");
                    assert_eq!(lock.exists(), dies, "{kind:?}, {what}: the lock");
                    formats::verify(&fixture.repo);
                    if dies {
                        // as after a Git that died: the lock is named, and gone only when somebody removes it
                        let error = write(&git, &place, &to_stage(&[path]), &Cancel::new()).unwrap_err();
                        assert!(lock_held(&error).is_some(), "{kind:?}, {what}: {error:#}");
                        said.push_str(&fixture.neutral(&format!("{what}, next: {error:#}\n")));
                        std::fs::remove_file(&lock).unwrap();
                    }
                    write(&git, &place, &to_stage(&[path]), &Cancel::new()).unwrap();
                    formats::verify(&fixture.repo);
                    said.push_str(&fixture.neutral(&formats::status(&fixture.repo)));
                }
            }
        }
        said
    });
}

type Write = fn(&Git, &RepositoryLocation, &[Change], &Cancel) -> anyhow::Result<()>;

/// A cancelled write changes nothing.
#[test]
fn a_cancelled_write_changes_nothing() {
    for kind in KINDS {
        let fixture = formats::make(kind, "stage_cancelled");
        let git = common::native([]);
        let place = git.open(&fixture.repo).unwrap();
        let before = formats::snapshot(&fixture.repo);
        for write in [Git::stage_cancellable as Write, Git::unstage_cancellable as Write] {
            let cancel = Cancel::new();
            cancel.cancel();
            assert!(write(&git, &place, &to_stage(&["src/code.txt"]), &cancel).is_err());
            assert_eq!(formats::snapshot(&fixture.repo), before, "{kind:?}");
        }
    }
}

#[test]
fn commits_are_gits() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "commit_plain");
        pair.commit(100, "of what is staged", "Größe\n\n\nof it  \n# no comment\n").unwrap();
        pair.commit(101, "of nothing", "nothing").unwrap_err();
        pair.stage("the rest", &["src/code.txt", "docs/größe.txt", "new file ü.txt"]).unwrap();
        pair.commit(102, "with a long history", "the rest").unwrap();
        // Git builds on the engine's commit, and the engine on Git's
        pair.write("more.txt", "more\n");
        pair.git(103, &["add", "more.txt"]);
        pair.git(103, &["commit", "--quiet", "--amend", "-m", "amended"]);
        pair.write("deep/er/file.txt", "deep\n");
        pair.stage("a folder", &["deep"]).unwrap();
        pair.commit(104, "on Git's", "on Git's").unwrap();
        pair.commit(105, "of a clean checkout", "clean").unwrap_err();
        for (checkout, name) in [("side", "a linked worktree"), ("detached", "no branch")] {
            pair.checkout = checkout;
            pair.write("linked.txt", "linked\n");
            pair.stage(name, &["linked.txt"]).unwrap();
            pair.commit(106, name, name).unwrap();
        }
        pair.finish(11)
    });
}

#[test]
fn the_first_commit_is_gits() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "commit_first");
        pair.checkout = "empty";
        for fixture in [&mut pair.ours, &mut pair.theirs] {
            fixture.repo = fixture.sandbox.path(&["empty"]);
        }
        pair.both(|checkout| {
            formats::init(kind, checkout, &[]);
        });
        pair.commit(100, "of nothing", "nothing").unwrap_err();
        pair.write("a.txt", "a\n");
        pair.commit(100, "of an untracked file", "untracked").unwrap_err();
        pair.stage("the first file", &["a.txt"]).unwrap();
        pair.commit(101, "the first", "first").unwrap();
        pair.finish(4)
    });
}

/// A merge and a cherry-pick that stopped are finished by a commit: two parents, the picked author, no state left.
#[test]
fn a_commit_ends_a_merge_and_a_cherry_pick_as_gits_does() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "commit_merge");
        pair.checkout = "side";
        pair.both(|checkout| {
            let merged = common::command()
                .current_dir(checkout)
                .args(["merge", "--no-commit", "--no-ff", "main"])
                .output()
                .expect("start git");
            assert_eq!(merged.status.code(), Some(1), "{}", String::from_utf8_lossy(&merged.stdout));
        });
        pair.commit(100, "with a conflict", "too early").unwrap_err();
        pair.write("shared.txt", "both\n");
        pair.stage("the resolved file", &["shared.txt"]).unwrap();
        pair.commit(101, "of a merge", "merged by hand").unwrap();
        let parents = run(&pair.at(&pair.ours), &["rev-list", "--parents", "-1", "HEAD"]);
        assert_eq!(parents.split_whitespace().count(), 3, "{parents}");

        pair.checkout = "stopped";
        pair.write("shared.txt", "picked\n");
        pair.stage("the picked file", &["shared.txt"]).unwrap();
        pair.commit(102, "of a cherry-pick", "picked by hand").unwrap();
        pair.finish(5)
    });
}

/// What each hook of a commit was called with and given, in order.
#[test]
fn the_hooks_of_a_commit_are_called_as_by_git() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "commit_hooks");
        let git = common::git_in_sh();
        let hook = |pair: &Pair, name: &str, text: &str| {
            pair.both(|checkout| {
                let file = checkout.join(".git").join("hooks").join(name);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                common::write_hook(&file, format!("#!/bin/sh\necho \"{name} $*\" >> .git/hooks-ran\n{text}\n"))
                    .unwrap();
            });
        };
        hook(&pair, "pre-commit", &format!("echo hooked > hooked.txt\n{git} add hooked.txt src/code.txt"));
        hook(&pair, "prepare-commit-msg", "echo prepared >> \"$1\"");
        hook(&pair, "commit-msg", "echo 'Checked-by: a hook' >> \"$1\"");
        hook(&pair, "post-commit", &format!("{git} rev-parse HEAD >> .git/hooks-ran"));
        hook(&pair, "reference-transaction", "cat >> .git/hooks-ran");
        let ran = |fixture: &Fixture| {
            let file = fixture.repo.join(".git").join("hooks-ran");
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            let _ = std::fs::remove_file(&file);
            without_auto_merge(&text)
        };
        let mut said = String::new();
        let same = |pair: &Pair, what: &str| {
            let (ours, theirs) = (ran(&pair.ours), ran(&pair.theirs));
            assert_eq!(ours, theirs, "{kind:?}: the hooks of {what}");
            pair.ours.neutral(&ours)
        };
        // (the hooks run before the readers of `compare` see the result)
        pair.commit(100, "whose hook stages files", "hooked").unwrap();
        said.push_str(&same(&pair, "a commit"));
        let listed = run(&pair.ours.repo, &["show", "--format=%B", "--name-only", "HEAD"]);
        for expected in ["prepared", "Checked-by: a hook", "hooked.txt", "notes.txt", "src/code.txt"] {
            assert!(listed.lines().any(|line| line == expected), "{kind:?}: no {expected} in {listed}");
        }

        for (name, text) in [("commit-msg", "exit 1"), ("pre-commit", "echo no; exit 3")] {
            pair.write("again.txt", name);
            pair.stage("for a hook that refuses", &["again.txt"]).unwrap();
            said.push_str(&same(&pair, "a stage"));
            hook(&pair, name, text);
            let refused = pair.commit_that_a_hook_refuses(101, name);
            said.push_str(&same(&pair, "a refused commit"));
            said.push_str(&refused);
        }
        hook(&pair, "pre-commit", "");
        hook(&pair, "commit-msg", "");
        hook(&pair, "reference-transaction", "cat >> .git/hooks-ran\n[ \"$1\" != prepared ]");
        let refused = pair.commit_that_a_hook_refuses(102, "reference-transaction");
        said.push_str(&same(&pair, "a refused update"));
        said + &refused + &pair.finish(6)
    });
}

/// A commit that should be signed and cannot be is not made: never an unsigned commit. (Signed ones: `native_signing.rs`.)
#[test]
fn a_commit_that_should_be_signed_is_never_an_unsigned_one() {
    in_both_formats(|kind| {
        let fixture = formats::make(kind, "commit_signed");
        run(&fixture.repo, &["config", "commit.gpgSign", "true"]);
        run(&fixture.repo, &["config", "gpg.program", "/no/such/gpg"]);
        let before = formats::snapshot(&fixture.sandbox.root);
        let error = engine_commit(&common::native(dated(100)), &fixture.repo, "signed").unwrap_err();
        let said = format!("{error:#}");
        assert!(said.contains("cannot run /no/such/gpg") && said.contains("failed to write commit object"), "{said}");
        assert_eq!(formats::snapshot(&fixture.sandbox.root), before, "{kind:?}: something changed");
        run(&fixture.repo, &["config", "commit.gpgSign", "false"]);
        engine_commit(&common::native(dated(100)), &fixture.repo, "not signed").unwrap();
        format!("{error:#}")
    });
}

/// A commit that fails or dies at each of its steps: the branch is at the old or at the new commit, the index is whole,
/// and the next commit works.
#[test]
fn a_commit_that_stops_at_a_step_can_be_made_again() {
    // (the last two: the branch has moved, so the commit is there)
    const STEPS: [(&str, bool); 9] = [
        ("index:locked", false),
        ("index:written", false),
        ("index:install", false),
        ("commit:message", false),
        ("commit:object", false),
        ("commit:reference", false),
        ("head:locked", false),
        ("commit:state", true),
        ("commit:end", true),
    ];
    in_both_formats(|kind| {
        let mut said = String::new();
        for (step, made) in STEPS {
            for dies in [false, true] {
                if made && !dies {
                    continue; // nothing after the update fails the call
                }
                let what = format!("{step}, dies {dies}");
                let fixture = formats::make(kind, "commit_stops");
                let repo = &fixture.repo;
                let git = common::native(dated(100));
                let place = git.open(repo).unwrap();
                let head = run(repo, &["rev-parse", "HEAD"]);
                let staged = formats::index(repo);
                let reached = std::rc::Rc::new(std::cell::Cell::new(0));
                let seen = reached.clone();
                set_failpoint(Some(Box::new(move |name| {
                    (name == step).then(|| {
                        seen.set(seen.get() + 1);
                        dies
                    })
                })));
                let attempt =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine_commit(&git, repo, "stopped")));
                set_failpoint(None);
                assert_eq!(reached.get(), 1, "{kind:?}: {step} was reached another number of times");
                match attempt {
                    Err(_) => assert!(dies, "{kind:?}, {what}: a panic"),
                    Ok(result) => said.push_str(&format!("{what}: {:#}\n", result.expect_err(&what))),
                }
                assert_eq!(run(repo, &["rev-parse", "HEAD"]) != head, made, "{kind:?}, {what}: the branch");
                assert_eq!(formats::index(repo), staged, "{kind:?}, {what}: the index");
                formats::verify(repo);
                let locks: Vec<PathBuf> =
                    ["index.lock", "HEAD.lock"].iter().map(|name| place.git_directory.join(name)).collect();
                for lock in locks.iter().filter(|lock| lock.exists()) {
                    assert!(dies, "{kind:?}, {what}: {} is left", lock.display());
                    let error = engine_commit(&git, repo, "stopped").unwrap_err();
                    assert!(lock_held(&error).is_some(), "{kind:?}, {what}: {error:#}");
                    said.push_str(&fixture.neutral(&format!("{what}, next: {error:#}\n")));
                    std::fs::remove_file(lock).unwrap();
                }
                let next = engine_commit(&git, repo, "stopped");
                assert_eq!(next.is_err(), made, "{kind:?}, {what}: {next:?}");
                if let Err(error) = next {
                    said.push_str(&fixture.neutral(&format!("{what}, next: {error:#}\n")));
                }
                assert_eq!(run(repo, &["rev-parse", "HEAD~1"]), head, "{kind:?}, {what}: one commit was made");
                formats::verify(repo);
                said.push_str(&fixture.neutral(&formats::status(repo)));
            }
        }
        said
    });
}

/// Git stages while a commit is about to begin: its file is in the commit. A branch that moved under the commit stops it.
#[test]
fn a_commit_sees_what_git_did_in_between() {
    in_both_formats(|kind| {
        let fixture = formats::make(kind, "commit_between");
        let repo = fixture.repo.clone();
        let git = common::native(dated(100));
        let place = git.open(&repo).unwrap();
        let before = git.read_repository_stamp(&place);
        let hooked = repo.clone();
        set_before_lock_hook(Some(Box::new(move || {
            run_input(&hooked, "new file ü.txt\n", &["update-index", "--add", "--stdin"]);
        })));
        let made = engine_commit(&git, &repo, "with Git's file");
        set_before_lock_hook(None);
        made.unwrap();
        let listed = run(&repo, &["-c", "core.quotepath=false", "show", "--format=", "--name-only", "HEAD"]);
        assert_eq!(listed.lines().collect::<Vec<_>>(), ["new file ü.txt", "notes.txt"], "{kind:?}");
        let changes = git.read_repository_stamp(&place).compare_to(Some(&before));
        assert!(changes.has(RepositoryChanges::REFERENCES) && changes.has(RepositoryChanges::INDEX), "{kind:?}");

        run(&repo, &["add", "src/code.txt"]);
        let hooked = repo.clone();
        set_failpoint(Some(Box::new(move |name| {
            if name == "commit:reference" {
                run(&hooked, &["update-ref", "refs/heads/main", "main~1"]);
            }
            None
        })));
        let moved = engine_commit(&git, &repo, "too late");
        set_failpoint(None);
        let error = moved.expect_err("the branch moved");
        assert_eq!(run(&repo, &["log", "-1", "--format=%s", "HEAD@{1}"]), "with Git's file\n");
        formats::verify(&repo);
        fixture.neutral(&format!("{error:#}\n{}", formats::status(&repo)))
    });
}

impl Pair {
    /// Undoes the last commit of `branch`, which `expected` names in each side's own ids.
    fn undo_from(&mut self, step: u64, what: &str, branch: &str, expected: &str) -> Result<UndoCommitResult, String> {
        self.undone(step, what, branch, expected, None)
    }

    /// The same; `refused`: with these words of the app, before anything is changed. (No command of Git says them.)
    fn undone(
        &mut self,
        step: u64,
        what: &str,
        branch: &str,
        expected: &str,
        refused: Option<&str>,
    ) -> Result<UndoCommitResult, String> {
        let undo = |git: &dyn Writes, checkout: &Path| {
            let place = common::native([]).open(checkout).unwrap();
            let expected = run(checkout, &["rev-parse", "--verify", expected]);
            let done = git.undo_commit_with_placement(&place, branch, expected.trim());
            done.map_err(|error| format!("{error:#}"))
        };
        let ours = undo(&common::native(dated(step)), &self.at(&self.ours));
        if ours.is_ok() {
            // The engine writes the tree of the index to compare it with the commit's (with both formats); Git compares
            // without. Nothing names that tree, so Git's repository is given it too.
            let checkout = self.at(&self.theirs);
            let folder = self.engine.open(&checkout).unwrap().git_directory;
            let copy = folder.join("index.copy");
            std::fs::copy(folder.join("index"), &copy).unwrap();
            // (not with unmerged entries: there is no tree then, in the engine neither)
            let _ = common::command()
                .current_dir(&checkout)
                .arg("write-tree")
                .env("GIT_INDEX_FILE", &copy)
                .output()
                .expect("start git");
            std::fs::remove_file(&copy).unwrap();
        }
        let theirs = match refused {
            Some(words) => Err(words.to_string()),
            None => undo(&Plain::with(dated(step)), &self.at(&self.theirs)),
        };
        assert_eq!(
            self.ours.neutral(&format!("{ours:?}")),
            self.theirs.neutral(&format!("{theirs:?}")),
            "{what}: the message, and where the changes are"
        );
        let orig_head = |fixture: &Fixture| {
            let checkout = self.at(fixture);
            let answer = formats::git_output(&checkout, 0, None, &["rev-parse", "--verify", "ORIG_HEAD"]);
            String::from_utf8_lossy(&[answer.stdout, answer.stderr].concat()).into_owned()
        };
        assert_eq!(orig_head(&self.ours), orig_head(&self.theirs), "{what}: ORIG_HEAD");
        self.compare(&format!("undo {what}"), ours.clone().map(drop), theirs.map(drop));
        ours
    }

    fn undo(&mut self, step: u64, what: &str) -> UndoCommitResult {
        self.undo_from(step, what, "main", "HEAD").unwrap()
    }
}

#[test]
fn a_commit_is_undone_as_by_git() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "undo");
        // `notes.txt` is staged: it stays, and the index is left as it is
        assert!(pair.undo(100, "beside what is staged").staged);
        pair.git(101, &["add", "--all"]);
        pair.git(101, &["commit", "--quiet", "-m", "Größe\n\nTwo lines\nin the body"]);
        let done = pair.undo(102, "with nothing staged");
        assert!(!done.staged && done.message.contains("in the body"), "{done:?}");
        // the engine commits what it undid, and undoes that
        pair.stage("what was undone", &["notes.txt", "src/code.txt"]).unwrap();
        pair.commit(103, "again", "again").unwrap();
        pair.undo(104, "a commit of its own");
        // a file that is new in the commit, with the setting for a part of `git add`
        pair.write("later.txt", "later\n");
        pair.git(105, &["add", "later.txt"]);
        pair.git(105, &["commit", "--quiet", "-m", "a new file"]);
        pair.write("next.txt", "next\n");
        pair.git(105, &["add", "--intent-to-add", "next.txt"]);
        pair.undo(106, "with a file that is only announced");
        // in the references' packed form
        pair.git(107, &["add", "later.txt"]);
        pair.git(107, &["commit", "--quiet", "-m", "packed"]);
        pair.git(107, &["pack-refs", "--all"]);
        pair.undo(108, "a branch that is packed");
        pair.finish(7)
    });
}

#[test]
fn the_first_commit_and_a_merge_are_undone_as_by_git() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "undo_first");
        pair.git(100, &["commit", "--quiet", "-m", "what is staged"]);
        pair.git(100, &["reset", "--quiet", "--hard"]);
        pair.git(101, &["merge", "--quiet", "--no-edit", "-X", "ours", "side"]);
        pair.undo(102, "a merge");
        pair.git(103, &["reset", "--quiet", "--hard"]);
        for packed in [false, true] {
            pair.git(104, &["checkout", "--quiet", "--orphan", if packed { "second" } else { "first" }]);
            pair.git(104, &["commit", "--quiet", "-m", "the first of its branch"]);
            if packed {
                pair.git(104, &["pack-refs", "--all"]);
            }
            let branch = if packed { "second" } else { "first" };
            pair.undo_from(105, "the first commit", branch, "HEAD").unwrap();
            pair.git(106, &["add", "--all"]);
            pair.commit(106, "the first commit again", "again").unwrap();
        }
        pair.finish(5)
    });
}

#[test]
fn an_undo_that_does_not_fit_is_refused() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "undo_refused");
        let words = "The selected branch or HEAD changed, or Git has an operation in progress. Refresh and try again.";
        pair.undone(100, "another branch", "side", "HEAD", Some(words)).unwrap_err();
        pair.undone(100, "a commit that is not the last", "main", "HEAD~1", Some(words)).unwrap_err();
        pair.git(101, &["checkout", "--quiet", "--detach"]);
        pair.undone(102, "without a branch", "main", "HEAD", Some(words)).unwrap_err();
        pair.finish(3)
    });
}

/// The hooks are told the ids in the length of the format, the missing one as zeros of that length.
#[test]
fn the_hooks_of_an_undo_are_called_as_by_git() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "undo_hooks");
        pair.git(100, &["commit", "--quiet", "-m", "one more"]);
        pair.both(|checkout| {
            for name in ["reference-transaction", "post-index-change", "post-checkout", "post-rewrite", "post-commit"] {
                let hook = checkout.join(".git").join("hooks").join(name);
                std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
                let said = format!("#!/bin/sh\n{{ echo \"{name} $*\"; [ {name} = reference-transaction ] && cat; }} >> .git/hook-ran\nexit 0\n");
                common::write_hook(&hook, &said).unwrap();
            }
        });
        pair.undo(101, "with hooks");
        // (the order of the index's hook among the others is Git's own)
        let ran = |fixture: &Fixture| {
            let text = std::fs::read_to_string(fixture.repo.join(".git").join("hook-ran")).unwrap();
            let mut lines: Vec<String> = text.lines().map(String::from).collect();
            lines.sort();
            lines
        };
        assert_eq!(ran(&pair.ours), ran(&pair.theirs), "{kind:?}");
        assert!(ran(&pair.ours).len() > 6, "{kind:?}: {:#?}", ran(&pair.ours));
        pair.finish(1)
    });
}

/// An undo that fails or dies at each of its steps loses neither the commit nor what is staged, and can be made again.
#[test]
fn an_undo_that_stops_at_a_step_loses_nothing() {
    in_both_formats(|kind| {
        let mut said = String::new();
        for step in ["index:locked", "undo:orig-head", "undo:branch", "undo:index", "index:written", "index:install"] {
            for dies in [false, true] {
                let what = format!("{step}, dies {dies}");
                let fixture = formats::make(kind, "undo_stops");
                let repo = &fixture.repo;
                git_at(99, repo, &["commit", "--quiet", "-m", "to undo"]);
                let git = common::native(dated(100));
                let place = git.open(repo).unwrap();
                let head = run(repo, &["rev-parse", "HEAD"]);
                let reached = std::rc::Rc::new(std::cell::Cell::new(0));
                let seen = reached.clone();
                set_failpoint(Some(Box::new(move |name| {
                    (name == step).then(|| {
                        seen.set(seen.get() + 1);
                        dies
                    })
                })));
                let undo = || git.undo_commit_with_placement(&place, "main", head.trim());
                let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(undo));
                set_failpoint(None);
                assert_eq!(reached.get(), 1, "{kind:?}: {step} was reached another number of times");
                match attempt {
                    Err(_) => assert!(dies, "{kind:?}, {what}: a panic"),
                    Ok(result) => {
                        said.push_str(&fixture.neutral(&format!("{what}: {:#}\n", result.expect_err(&what))));
                        assert_eq!(run(repo, &["rev-parse", "HEAD"]), head, "{kind:?}, {what}: the branch is back");
                    }
                }
                formats::verify(repo);
                for name in ["index.lock", "HEAD.lock"] {
                    let lock = place.git_directory.join(name);
                    if lock.exists() {
                        assert!(dies, "{kind:?}, {what}: {name} is left");
                        std::fs::remove_file(lock).unwrap();
                    }
                }
                // it died after the branch moved: the commit's changes are what is staged, as the undo leaves them
                let moved = run(repo, &["rev-parse", "HEAD"]) != head;
                assert!(dies || !moved, "{kind:?}, {what}");
                if moved {
                    assert_eq!(run(repo, &["rev-parse", "HEAD@{1}"]), head, "{kind:?}, {what}: the log has the commit");
                } else {
                    undo().unwrap_or_else(|error| panic!("{kind:?}, {what}: again: {error:#}"));
                }
                assert_eq!(run(repo, &["rev-parse", "ORIG_HEAD"]), head, "{kind:?}, {what}");
                formats::verify(repo);
                said.push_str(&fixture.neutral(&format!("{what}: moved {moved}\n{}", formats::status(repo))));
            }
        }
        said
    });
}

impl Pair {
    fn done(
        &mut self,
        step: u64,
        what: &str,
        write: impl Fn(&dyn Writes, &RepositoryLocation) -> anyhow::Result<()>,
    ) -> Outcome {
        let run = |git: &dyn Writes, checkout: &Path| told(write(git, &common::native([]).open(checkout).unwrap()));
        let ours = run(&common::native(dated(step)), &self.at(&self.ours));
        let theirs = run(&Plain::with(dated(step)), &self.at(&self.theirs));
        self.compare(what, ours.clone(), theirs);
        let settings = |checkout: PathBuf| run_in(&checkout, &["config", "--local", "--list"]);
        assert_eq!(settings(self.at(&self.ours)), settings(self.at(&self.theirs)), "{what}: the settings");
        assert_eq!(files_of(&self.at(&self.ours)), files_of(&self.at(&self.theirs)), "{what}: the files");
        ours
    }

    fn switch(&mut self, step: u64, name: &str) -> Outcome {
        self.done(step, &format!("switch to {name}"), |git, place| git.switch(place, name, None, &Cancel::new()))
    }

    fn create(&mut self, step: u64, name: &str) -> Outcome {
        self.done(step, &format!("create {name}"), |git, place| first_line(git.create_branch(place, name)))
    }

    fn delete(&mut self, step: u64, name: &str) -> Outcome {
        self.done(step, &format!("delete {name}"), |git, place| first_line(git.delete_branch(place, name)))
    }
}

fn run_in(checkout: &Path, args: &[&str]) -> String {
    run(checkout, args)
}

/// The error without the advice below it: the engine gives none about Git's own commands, or in other words, with both
/// formats.
fn first_line(result: anyhow::Result<()>) -> anyhow::Result<()> {
    result.map_err(|error| anyhow::anyhow!("{}", error.to_string().lines().next().unwrap().trim_end_matches('.')))
}

/// The files of the working folder, with their bytes.
fn files_of(checkout: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let git = checkout.join(".git");
    let files = formats::snapshot(checkout).into_iter().filter(|(path, _)| !path.starts_with(&git));
    files.map(|(path, (_, bytes))| (path.strip_prefix(checkout).unwrap().to_path_buf(), bytes)).collect()
}

#[test]
fn branches_are_created_switched_and_deleted_as_by_git() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "branches");
        // what is changed and staged goes along
        pair.create(100, "topic/new").unwrap();
        pair.create(100, "topic/new").unwrap_err();
        pair.create(100, "topic").unwrap_err();
        pair.switch(101, "main").unwrap();
        // it differs in a changed file, or is checked out elsewhere, or is not there
        pair.switch(102, "side").unwrap_err();
        pair.switch(102, "no such branch").unwrap_err();
        pair.git(103, &["add", "--all"]);
        pair.git(103, &["commit", "--quiet", "-m", "everything"]);
        for name in ["feature/größe", "topic/new", "main", "main"] {
            pair.switch(104, name).unwrap();
        }
        // with the references packed
        pair.git(105, &["pack-refs", "--all"]);
        pair.switch(106, "feature/größe").unwrap();
        pair.create(107, "from here").unwrap_err();
        pair.create(107, "from-here").unwrap();
        pair.git(107, &["commit", "--quiet", "--allow-empty", "-m", "only here"]);
        pair.delete(108, "topic/new").unwrap_err();
        pair.switch(109, "main").unwrap();
        pair.delete(110, "topic/new").unwrap();
        // not merged, checked out here, checked out elsewhere, not there
        pair.delete(111, "from-here").unwrap_err();
        pair.delete(111, "main").unwrap_err();
        pair.delete(111, "side").unwrap_err();
        pair.delete(111, "topic/new").unwrap_err();
        // from a commit that no branch names
        pair.git(112, &["checkout", "--quiet", "--detach", "HEAD~1"]);
        pair.create(113, "kept").unwrap();
        pair.git(114, &["checkout", "--quiet", "--detach", "feature/größe"]);
        pair.switch(115, "kept").unwrap();
        pair.finish(22)
    });
}

/// `git switch` makes a branch from a remote one of that name, and `--track`s it.
#[test]
fn a_branch_of_a_remote_is_switched_to_as_by_git() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "branches_remote");
        pair.both(|checkout| {
            let tip = run(checkout, &["rev-parse", "feature/größe"]);
            run(checkout, &["update-ref", "refs/remotes/origin/theirs", tip.trim()]);
            run(checkout, &["reset", "--quiet", "--hard"]);
        });
        pair.switch(100, "theirs").unwrap();
        pair.switch(101, "main").unwrap();
        // it is merged into its upstream, not into main
        pair.delete(102, "theirs").unwrap();
        // without a commit yet
        pair.git(103, &["checkout", "--quiet", "--orphan", "empty"]);
        pair.create(104, "still-empty").unwrap();
        pair.switch(105, "main").unwrap();
        pair.finish(5)
    });
}

/// Kinds of files that a switch writes and takes away: folders in the place of files, links, line ends, the executable bit.
#[test]
fn the_files_a_switch_writes_are_gits() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "branches_files");
        pair.git(100, &["reset", "--quiet", "--hard"]);
        pair.both(|checkout| std::fs::remove_file(checkout.join("new file ü.txt")).unwrap());
        pair.git(100, &["switch", "--quiet", "--create", "kinds"]);
        pair.git(100, &["rm", "--quiet", "notes.txt"]);
        pair.write("notes.txt/inside.txt", "a folder where a file was\n");
        pair.write(".gitattributes", "*.crlf text eol=crlf\n*.id ident\n");
        pair.write("ends.crlf", "one\r\ntwo\r\n");
        pair.write("keyword.id", "$Id$\n");
        pair.write("empty.txt", "");
        pair.write("large.txt", &"a long line of text\n".repeat(20_000));
        for number in 0..150 {
            pair.write(&format!("many/{}/{number}.txt", number % 5), &format!("file {number}\n"));
        }
        pair.git(100, &["add", "--all"]);
        pair.git(100, &["update-index", "--chmod=+x", "empty.txt"]);
        #[cfg(unix)]
        pair.both(|checkout| {
            std::os::unix::fs::symlink("src/code.txt", checkout.join("link")).unwrap();
            run(checkout, &["add", "link"]);
        });
        pair.git(101, &["commit", "--quiet", "-m", "kinds"]);
        pair.git(101, &["reset", "--quiet", "--hard"]);
        for name in ["main", "kinds", "main"] {
            pair.switch(102, name).unwrap();
        }
        // a file that is not tracked is in the way
        pair.write("ends.crlf", "mine\n");
        pair.switch(103, "kinds").unwrap_err();
        pair.finish(4)
    });
}

/// The hooks are told the ids in the length of the format, the missing one as zeros of that length.
#[test]
fn the_hooks_of_a_switch_are_called_as_by_git() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "branches_hooks");
        pair.git(100, &["reset", "--quiet", "--hard"]);
        pair.both(|checkout| {
            for name in ["reference-transaction", "post-index-change", "post-checkout"] {
                let hook = checkout.join(".git").join("hooks").join(name);
                std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
                let said = format!(
                    "#!/bin/sh\n{{ echo \"{name} $*\"; [ {name} = reference-transaction ] && cat; }} >> .git/hook-ran\nexit 0\n"
                );
                common::write_hook(&hook, &said).unwrap();
            }
        });
        pair.create(101, "hooked").unwrap();
        pair.switch(102, "feature/größe").unwrap();
        pair.delete(103, "hooked").unwrap_err();
        pair.switch(104, "main").unwrap();
        pair.delete(105, "hooked").unwrap();
        // (Git also announces that it takes AUTO_MERGE away, which is not there; and at a switch it announces the reference
        // after the files and the index are written, the engine before: docs/ARCHITECTURE.md, "A switch asks")
        let ran = |fixture: &Fixture| {
            let text = std::fs::read_to_string(fixture.repo.join(".git").join("hook-ran")).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            let auto_merge = |at: usize| lines.get(at).is_some_and(|line| line.ends_with(" AUTO_MERGE"));
            let kept = (0..lines.len()).filter(|&at| {
                !auto_merge(at) && !(lines[at].starts_with("reference-transaction ") && auto_merge(at + 1))
            });
            let mut kept: Vec<String> = kept.map(|at| lines[at].to_string()).collect();
            assert!(kept.len() > 20, "{kind:?}: {kept:#?}");
            kept.sort();
            kept
        };
        assert_eq!(ran(&pair.ours), ran(&pair.theirs), "{kind:?}");
        pair.finish(5)
    });
}

/// Each of the three that fails at one of its steps leaves the repository whole, and can be made again.
#[test]
fn a_branch_write_that_stops_at_a_step_can_be_made_again() {
    type Call = fn(&Git, &RepositoryLocation) -> anyhow::Result<()>;
    let create: Call = |git, place| git.create_branch(place, "made");
    let switch: Call = |git, place| git.switch(place, "feature/größe", None, &Cancel::new());
    let delete: Call = |git, place| git.delete_branch(place, "old");
    in_both_formats(|kind| {
        let mut said = String::new();
        for (write, steps) in [
            (create, &["create:ref", "create:head"][..]),
            (switch, &["index:locked", "index:written", "index:install", "switch:head"]),
            (delete, &["delete:config", "delete:ref"]),
        ] {
            for step in steps {
                let fixture = formats::make(kind, "branches_stop");
                let repo = &fixture.repo;
                git_at(99, repo, &["reset", "--quiet", "--hard"]);
                git_at(99, repo, &["branch", "old", "main~1"]);
                git_at(99, repo, &["config", "branch.old.description", "an old one"]);
                let git = common::native(dated(100));
                let place = git.open(repo).unwrap();
                let before = (formats::refs(repo), formats::index(repo), files_of(repo));
                let reached = std::rc::Rc::new(std::cell::Cell::new(0));
                let seen = reached.clone();
                let stop = step.to_string();
                set_failpoint(Some(Box::new(move |name| {
                    (name == stop).then(|| {
                        seen.set(seen.get() + 1);
                        false
                    })
                })));
                let attempt = write(&git, &place);
                set_failpoint(None);
                assert!(reached.get() > 0, "{kind:?}: {step} was not reached");
                match attempt {
                    Err(error) => said.push_str(&fixture.neutral(&format!("{step}: {error:#}\n"))),
                    Ok(()) => said.push_str(&format!("{step}: done\n")),
                }
                formats::verify(repo);
                let after = (formats::refs(repo), formats::index(repo), files_of(repo));
                said.push_str(&format!(
                    "{step}: as before: {}, {}, {}\n",
                    before.0 == after.0,
                    before.1 == after.1,
                    before.2 == after.2
                ));
                for lock in ["index.lock", "HEAD.lock", "config.lock"] {
                    assert!(!place.git_directory.join(lock).exists(), "{kind:?}, {step}: {lock} is left");
                }
                let again = write(&git, &place).map_err(|error| fixture.neutral(&format!("{error:#}")));
                said.push_str(&format!("{step}, again: {again:?}\n{}", fixture.neutral(&formats::status(repo))));
                formats::verify(repo);
            }
        }
        said
    });
}

impl Pair {
    fn stash(&mut self, step: u64, message: Option<&str>, untracked: bool) -> Outcome {
        let what = format!("stash {message:?}, untracked {untracked}");
        self.done(step, &what, |git, place| git.stash(place, message, untracked, &Cancel::new()).map(drop))
    }

    fn apply_stash(&mut self, step: u64, index: usize, delete: bool) -> Outcome {
        self.done(step, &format!("apply stash {index}, delete {delete}"), |git, place| {
            let entry = git.stashes(place)?.remove(index);
            git.apply_stash(place, &entry, delete, &Cancel::new()).map(drop)
        })
    }

    fn drop_stash(&mut self, step: u64, index: usize) -> Outcome {
        self.done(step, &format!("drop stash {index}"), |git, place| {
            let entry = git.stashes(place)?.remove(index);
            git.drop_stash(place, &entry, &Cancel::new())
        })
    }
}

#[test]
fn stashes_are_made_applied_and_dropped_as_by_git() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "stashes");
        // staged, changed, deleted and new files are there, and two stashes
        pair.stash(100, Some("größer"), false).unwrap();
        pair.stash(101, None, true).unwrap();
        pair.stash(102, Some("nothing"), true).unwrap();
        pair.apply_stash(103, 1, false).unwrap();
        // what is there now is in the way of the same again
        pair.apply_stash(104, 1, false).unwrap_err();
        pair.git(105, &["reset", "--quiet", "--hard"]);
        pair.apply_stash(106, 0, true).unwrap();
        pair.git(107, &["add", "--all"]);
        pair.git(107, &["commit", "--quiet", "-m", "what came back"]);
        pair.drop_stash(108, 1).unwrap();
        pair.drop_stash(110, 0).unwrap();
        pair.drop_stash(111, 0).unwrap();
        // the last one is gone, and its reference with it
        pair.write("src/code.txt", "changed again\n");
        pair.stash(112, None, false).unwrap();
        pair.apply_stash(113, 0, true).unwrap();
        let said = pair.finish(11);
        // one that is packed is refused, with both formats
        let fixture = formats::make(kind, "stashes_packed");
        git_at(100, &fixture.repo, &["pack-refs", "--all"]);
        let git = common::native(dated(101));
        let place = git.open(&fixture.repo).unwrap();
        let entry = git.stashes(&place).unwrap().remove(0);
        let before = (formats::refs(&fixture.repo), formats::reflogs(&fixture.repo));
        let error = git.drop_stash(&place, &entry, &Cancel::new()).unwrap_err();
        assert!(sgd_core::unsupported(&error).is_some_and(|why| why.requirement.contains("packed-refs")), "{error:#}");
        assert_eq!((formats::refs(&fixture.repo), formats::reflogs(&fixture.repo)), before, "{kind:?}");
        said
    });
}

/// Where the file has changed since, the stash is merged into it. Git writes a conflict into the files; the engine refuses
/// one by its name, changes nothing and keeps the stash, with both formats.
#[test]
fn a_stash_is_merged_as_by_git_with_a_conflict_too() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "stashes_merged");
        pair.git(100, &["reset", "--quiet", "--hard"]);
        let text = |second: &str, last: &str| -> String {
            (1..=20)
                .map(|number| match number {
                    2 => format!("{second}\n"),
                    19 => format!("{last}\n"),
                    _ => format!("line {number}\n"),
                })
                .collect()
        };
        pair.write("merged.txt", &text("two", "nineteen"));
        pair.git(100, &["add", "merged.txt"]);
        pair.git(100, &["commit", "--quiet", "-m", "base"]);
        pair.write("merged.txt", &text("stashed", "nineteen"));
        pair.stash(101, Some("to merge"), false).unwrap();
        pair.write("merged.txt", &text("two", "committed"));
        pair.git(102, &["commit", "--quiet", "--all", "-m", "elsewhere"]);
        pair.apply_stash(103, 0, false).unwrap();
        pair.git(104, &["reset", "--quiet", "--hard"]);
        pair.write("merged.txt", &text("against it", "committed"));
        pair.git(105, &["commit", "--quiet", "--all", "-m", "at the same place"]);
        // the conflict is written into the files, and the stash stays, for a pop too
        let stashes = git_at(105, &pair.ours.repo, &["stash", "list"]);
        for (step, delete) in [(106, false), (108, true)] {
            pair.apply_stash(step, 0, delete).unwrap();
            for repo in [&pair.ours.repo, &pair.theirs.repo] {
                assert_eq!(git_at(step, repo, &["ls-files", "--unmerged"]).lines().count(), 3, "{kind:?}");
                assert_eq!(git_at(step, repo, &["stash", "list"]), stashes, "{kind:?}");
            }
            assert_eq!(files_of(&pair.ours.repo), files_of(&pair.theirs.repo), "{kind:?}");
            pair.git(step + 1, &["reset", "--quiet", "--hard"]);
        }
        pair.finish(4)
    });
}

/// The stash that `merge --autostash` keeps is a commit in no list; what brings it back is `git stash apply <commit>`.
#[test]
fn the_stash_of_a_merge_comes_back_as_by_git() {
    in_both_formats(|kind| {
        let mut pair = Pair::new(kind, "autostash");
        let ids: Vec<String> = [&pair.ours, &pair.theirs]
            .map(|fixture| {
                let id = git_at(100, &fixture.repo, &["stash", "create"]);
                git_at(101, &fixture.repo, &["reset", "--quiet", "--hard"]);
                id.trim().to_string()
            })
            .to_vec();
        assert_eq!(ids[0], ids[1], "{kind:?}");
        let git = common::native(dated(102));
        let place = git.open(&pair.ours.repo).unwrap();
        let ours = told(sgd_core::native_write::apply_autostash(&git, &place, &ids[0]).map(drop));
        git_at(102, &pair.theirs.repo, &["stash", "apply", "--quiet", &ids[1]]);
        pair.compare("the stash of a merge", ours, Ok(()));
        assert_eq!(files_of(&pair.ours.repo), files_of(&pair.theirs.repo), "{kind:?}");
        pair.finish(1)
    });
}
