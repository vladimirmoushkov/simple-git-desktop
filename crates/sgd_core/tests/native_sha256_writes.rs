//! The built-in engine writes a repository with SHA-256 object names as Git does. Every scene is made twice; the engine
//! writes in one and Git in the other, and what they leave must be equal: answers, index (entries, flags, extensions),
//! references, reflogs, objects and the files of the Git folder. Each scene runs with SHA-1 names too, and the two
//! formats must say the same (`Fixture::neutral`).
//!
//! The writes are called below the write guard, which refuses them until they are on its list.

mod common;
#[path = "common/formats.rs"]
mod formats;

use common::{run, run_input};
use formats::{Fixture, Kind, git_at};
use sgd_core::native_write::index_txn::set_before_lock_hook;
use sgd_core::native_write::{lock_held, set_failpoint, staging};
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
    if std::fs::copy(git_directory.join("index"), &copy).is_err() {
        return "no index".to_string();
    }
    let output = common::command()
        .current_dir(checkout)
        .args(["-c", "core.hooksPath=no-hooks", "write-tree"])
        .env("GIT_INDEX_FILE", &copy)
        .output()
        .expect("start git");
    std::fs::remove_file(&copy).unwrap();
    String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned()
}

/// One scene of a kind, made twice: the engine writes in `ours`, Git in `theirs`.
struct Pair {
    ours: Fixture,
    theirs: Fixture,
    engine: Git,
    git: Git,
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
        let git = common::git();
        Pair {
            ours: formats::make(kind, &format!("{name}_ours")),
            theirs: formats::make(kind, &format!("{name}_theirs")),
            engine: common::native([]),
            git,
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
            ("reflogs", formats::reflogs),
        ] {
            text.push_str(&format!("== {name}\n{}\n", read(&checkout)));
        }
        text.push_str(&run(&checkout, &["cat-file", "--batch-all-objects", "--batch-check"]));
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
        let ours = told(staging::stage(&self.engine, &ours, &files, &Cancel::new()));
        let theirs = told(self.git.stage(&self.git.open(&self.at(&self.theirs)).unwrap(), &files));
        self.compare(&format!("stage {what}"), ours.clone(), theirs);
        ours
    }

    fn unstage(&mut self, what: &str, paths: &[&str]) -> Outcome {
        let files = to_unstage(paths);
        let ours = self.engine.open(&self.at(&self.ours)).unwrap();
        let ours = told(staging::unstage(&self.engine, &ours, &files, &Cancel::new()));
        let theirs = told(self.git.unstage(&self.git.open(&self.at(&self.theirs)).unwrap(), &files));
        self.compare(&format!("unstage {what}"), ours.clone(), theirs);
        ours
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
        let ours = told(staging::stage(&pair.engine, &place, &files, &Cancel::new())).unwrap_err();
        let theirs =
            told(pair.git.stage(&pair.git.open(&pair.theirs.repo).unwrap(), &files)).expect_err("Git staged it");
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
        let staged = staging::stage(&git, &place, &to_stage(&["src/code.txt"]), &Cancel::new());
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
            let write = if unstage { staging::unstage } else { staging::stage };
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
                        (staging::unstage as Write, "notes.txt")
                    } else {
                        (staging::stage as Write, "src/code.txt")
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
                        said.push_str(&format!("{what}, next: {error:#}\n"));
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
        for write in [staging::stage as Write, staging::unstage as Write] {
            let cancel = Cancel::new();
            cancel.cancel();
            assert!(write(&git, &place, &to_stage(&["src/code.txt"]), &cancel).is_err());
            assert_eq!(formats::snapshot(&fixture.repo), before, "{kind:?}");
        }
    }
}
