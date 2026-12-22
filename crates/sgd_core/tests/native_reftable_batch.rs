//! `Repository::reftable_apply` and the reads next to it, called directly and compared with what Git does in a twin of the
//! same repository (third_party/libgit2-sys/README.md, patch 9). The engine does not use them yet.

mod common;

use common::{Sandbox, run, run_input, run_with};
use git2::{
    ErrorCode, ObjectFormat, Oid, RefChange, RefEdit, RefExpect, RefValue, ReftableApplied, ReftableLogLine,
    ReftableOptions, ReftableRefused, Repository, reftable_read, reftable_read_log,
};
use std::path::{Path, PathBuf};

const TIME: i64 = 1_700_000_000;
const IDENTITY: [(&str, &str); 4] = [
    ("GIT_COMMITTER_NAME", "Ada Example"),
    ("GIT_COMMITTER_EMAIL", "ada@example.com"),
    ("GIT_COMMITTER_DATE", "1700000000 +0530"),
    ("GIT_AUTHOR_DATE", "1700000000 +0530"),
];

/// A repository made by Git: three commits on `main`, and `new`, a fourth that no reference has yet.
struct Start {
    folder: PathBuf,
    old: String,
    new: String,
    format: ObjectFormat,
}

fn git(folder: &Path, args: &[&str]) -> String {
    run_with(&IDENTITY, folder, args)
}

fn start(sandbox: &Sandbox, name: &str, format: ObjectFormat) -> Start {
    common::require_git_at_least(2, 48);
    let folder = sandbox.path(&[name]);
    std::fs::create_dir_all(&folder).unwrap();
    let object_format = format!("--object-format={}", format.str());
    run(&folder, &["init", "--quiet", "--initial-branch=main", "--ref-format=reftable", &object_format]);
    for i in 1..=3 {
        git(&folder, &["commit", "--quiet", "--allow-empty", "-m", &format!("commit {i}")]);
    }
    let old = run(&folder, &["rev-parse", "HEAD"]).trim().to_string();
    let new = git(&folder, &["commit-tree", "-p", "HEAD", "-m", "the next", "HEAD^{tree}"]).trim().to_string();
    Start { folder, old, new, format }
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_folder(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

impl Start {
    fn id(&self, hex: &str) -> Oid {
        Oid::from_str_ext(hex, self.format).unwrap()
    }

    fn zero(&self) -> Oid {
        match self.format {
            ObjectFormat::Sha1 => Oid::ZERO_SHA1,
            _ => Oid::ZERO_SHA256,
        }
    }

    fn line(&self, old: Oid, new: Oid, message: &str) -> ReftableLogLine {
        ReftableLogLine {
            key: None,
            old,
            new,
            name: b"Ada Example".to_vec(),
            email: b"ada@example.com".to_vec(),
            message: message.as_bytes().to_vec(),
            time: TIME,
            offset: 330,
        }
    }

    /// Git's way and ours, each in its own copy of this repository; then everything both say must be the same.
    fn twins(&self, with_git: impl Fn(&Path), with_batch: impl Fn(&Start, &Repository)) -> (PathBuf, PathBuf) {
        let parent = self.folder.parent().unwrap();
        let name = self.folder.file_name().unwrap().to_str().unwrap();
        let (git_side, our_side) = (parent.join(format!("{name}-git")), parent.join(format!("{name}-ours")));
        copy_folder(&self.folder, &git_side);
        copy_folder(&self.folder, &our_side);
        with_git(&git_side);
        with_batch(self, &Repository::open(&our_side).unwrap());
        assert_eq!(everything(&our_side, self.format), everything(&git_side, self.format), "ours, then Git's");
        // and Git can go on with both
        for side in [&git_side, &our_side] {
            for i in 0..6 {
                git(side, &["commit", "--quiet", "--allow-empty", "-m", &format!("later {i}")]);
            }
            run(side, &["pack-refs"]);
            run(side, &["refs", "verify", "--strict"]);
            run(side, &["fsck", "--strict", "--no-dangling"]);
        }
        assert_eq!(everything(&our_side, self.format), everything(&git_side, self.format), "after more commits");
        (git_side, our_side)
    }
}

/// HEAD, every reference with what a tag points at, and every line of every log: as Git shows them, and as the store has
/// them (keys and old ids, which Git does not print).
fn everything(checkout: &Path, format: ObjectFormat) -> String {
    let mut all = run(checkout, &["rev-parse", "--symbolic-full-name", "HEAD"]);
    all += &run(checkout, &["for-each-ref", "--format=%(refname) %(objectname) %(*objectname) %(symref)"]);
    let shared = checkout.join(run(checkout, &["rev-parse", "--git-common-dir"]).trim());
    let own = checkout.join(run(checkout, &["rev-parse", "--git-dir"]).trim());
    for name in run(checkout, &["reflog", "list"]).lines() {
        all += &format!("log of {name}\n");
        all += &run(checkout, &["log", "-g", "--date=raw", "--format=%H %gd %gn <%ge> %gs", name]);
        let store = if name.starts_with("refs/") { &shared } else { &own };
        for line in reftable_read_log(store, format, name.as_bytes()).unwrap() {
            all += &format!(
                "{:?} {} {} {} {} {:?}\n",
                line.key,
                line.old,
                line.new,
                line.time,
                line.offset,
                String::from_utf8_lossy(&line.message)
            );
        }
    }
    all
}

/// The files of a store with their content.
fn files(store: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = std::fs::read_dir(store)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| (e.file_name().into_string().unwrap(), std::fs::read(e.path()).unwrap()))
        .collect();
    files.sort();
    files
}

/// The files of the store are what they were; says which are not.
#[track_caller]
fn same_files(store: &Path, before: &[(String, Vec<u8>)]) {
    let after = files(store);
    let without = |these: &[(String, Vec<u8>)], those: &[(String, Vec<u8>)]| {
        let other: Vec<_> = these.iter().filter(|file| !those.contains(file)).collect();
        other.iter().map(|(name, bytes)| format!("{name} ({} bytes)", bytes.len())).collect::<Vec<_>>()
    };
    let (gone, new) = (without(before, &after), without(&after, before));
    assert!(gone.is_empty() && new.is_empty(), "{}: before {gone:?}, now {new:?}", store.display());
}

#[track_caller]
fn done(result: Result<ReftableApplied, ReftableRefused>) {
    assert_eq!(result.expect("the batch is written"), ReftableApplied::Done);
}

fn set(name: &str, expect: RefExpect, id: Oid) -> RefEdit {
    RefEdit { expect, change: RefChange::Set(RefValue::Id(id)), ..RefEdit::new(name) }
}

fn a_commit(start: &Start) -> Vec<RefEdit> {
    let (old, new) = (start.id(&start.old), start.id(&start.new));
    vec![
        RefEdit {
            lines: vec![start.line(old, new, "commit: the next")],
            ..set("refs/heads/main", RefExpect::Is(RefValue::Id(old)), new)
        },
        RefEdit {
            expect: RefExpect::Is(RefValue::Symbolic(b"refs/heads/main".to_vec())),
            lines: vec![start.line(old, new, "commit: the next")],
            ..RefEdit::new("HEAD")
        },
    ]
}

// -------------------------------------------------------------------------------------------------- twins with Git

#[test]
fn a_commit_moves_the_branch_and_writes_both_logs() {
    let sandbox = Sandbox::new("batch_commit");
    for (name, format) in [("sha1", ObjectFormat::Sha1), ("sha256", ObjectFormat::Sha256)] {
        let start = start(&sandbox, name, format);
        start.twins(
            |repo| {
                git(repo, &["update-ref", "-m", "commit: the next", "HEAD", &start.new, &start.old]);
            },
            |start, repo| done(repo.reftable_apply(&a_commit(start), &ReftableOptions::default())),
        );
    }
}

#[test]
fn a_switch_moves_head_and_writes_its_log() {
    let sandbox = Sandbox::new("batch_switch");
    let start = start(&sandbox, "repo", ObjectFormat::Sha1);
    run(&start.folder, &["update-ref", "refs/heads/side", &start.new]);
    let message = "checkout: moving from main to side";
    start.twins(
        |repo| {
            git(repo, &["symbolic-ref", "-m", message, "HEAD", "refs/heads/side"]);
        },
        |start, repo| {
            let edit = RefEdit {
                expect: RefExpect::Is(RefValue::Symbolic(b"refs/heads/main".to_vec())),
                change: RefChange::Set(RefValue::Symbolic(b"refs/heads/side".to_vec())),
                lines: vec![start.line(start.id(&start.old), start.id(&start.new), message)],
                ..RefEdit::new("HEAD")
            };
            done(repo.reftable_apply(&[edit], &ReftableOptions::default()));
        },
    );
}

/// As many as a fetch may bring, tags with an object of their own among them.
#[test]
fn many_references_are_one_table() {
    let sandbox = Sandbox::new("batch_many");
    let start = start(&sandbox, "repo", ObjectFormat::Sha1);
    git(&start.folder, &["tag", "-a", "-m", "a tag", "v0"]);
    git(&start.folder, &["tag", "-a", "-m", "a tag of a tag", "v00", "v0"]);
    let tag = run(&start.folder, &["rev-parse", "v0"]).trim().to_string();
    let nested = run(&start.folder, &["rev-parse", "v00"]).trim().to_string();
    let wanted: Vec<(String, String)> = (0..1000)
        .map(|i| match i % 10 {
            0 => (format!("refs/tags/v{}", i + 1), tag.clone()),
            1 => (format!("refs/tags/v{}", i + 1), nested.clone()),
            2 => (format!("refs/tags/w{i}"), start.old.clone()),
            _ => (format!("refs/remotes/origin/topic/{i}"), start.new.clone()),
        })
        .collect();
    start.twins(
        |repo| {
            let input: String = wanted.iter().map(|(name, id)| format!("create {name} {id}\n")).collect();
            run_input(
                repo,
                &format!("start\n{input}prepare\ncommit\n"),
                &["-c", "core.logAllRefUpdates=false", "update-ref", "--stdin"],
            );
        },
        |start, repo| {
            let edits: Vec<_> = wanted.iter().map(|(name, id)| set(name, RefExpect::Absent, start.id(id))).collect();
            let store = repo.path().join("reftable");
            let before = files(&store).len();
            done(repo.reftable_apply(&edits, &ReftableOptions::default()));
            assert!(files(&store).len() <= before + 1);
        },
    );
}

#[test]
fn a_deleted_branch_loses_its_log() {
    let sandbox = Sandbox::new("batch_delete");
    let start = start(&sandbox, "repo", ObjectFormat::Sha1);
    git(&start.folder, &["branch", "side"]);
    git(&start.folder, &["update-ref", "-m", "one more", "refs/heads/side", &start.new]);
    start.twins(
        |repo| {
            git(repo, &["update-ref", "-d", "refs/heads/side", &start.new]);
        },
        |start, repo| {
            let edit = RefEdit {
                expect: RefExpect::Is(RefValue::Id(start.id(&start.new))),
                change: RefChange::Delete,
                drop_log: true,
                ..RefEdit::new("refs/heads/side")
            };
            done(repo.reftable_apply(&[edit], &ReftableOptions::default()));
        },
    );
}

#[test]
fn a_renamed_branch_takes_its_log_along() {
    let sandbox = Sandbox::new("batch_rename");
    let start = start(&sandbox, "repo", ObjectFormat::Sha1);
    git(&start.folder, &["branch", "side"]);
    git(&start.folder, &["update-ref", "-m", "one more", "refs/heads/side", &start.new]);
    // `side` becomes `side/way`: only possible because the batch deletes `side`
    let rename = |repo: &Path| {
        git(repo, &["branch", "-m", "side", "side/way"]);
    };
    let ours = |start: &Start, repo: &Repository| {
        let id = start.id(&start.new);
        let message = "Branch: renamed refs/heads/side to refs/heads/side/way";
        let edits = [
            RefEdit {
                expect: RefExpect::Is(RefValue::Id(id)),
                change: RefChange::Delete,
                ..RefEdit::new("refs/heads/side")
            },
            RefEdit {
                log_from: Some(b"refs/heads/side".to_vec()),
                // two lines, as Git writes them: the value goes and comes back (`git reflog` shows only the second)
                lines: vec![start.line(id, start.zero(), message), start.line(start.zero(), id, message)],
                ..set("refs/heads/side/way", RefExpect::Absent, id)
            },
        ];
        done(repo.reftable_apply(&edits, &ReftableOptions::default()));
    };
    start.twins(rename, ours);
}

/// `git stash drop` of a middle entry: the entry goes, and the next newer one says that it came after the older one.
#[test]
fn a_dropped_log_line_is_closed_over_as_git_does() {
    let sandbox = Sandbox::new("batch_drop");
    let start = start(&sandbox, "repo", ObjectFormat::Sha1);
    let ids: Vec<String> = (0..4)
        .map(|i| git(&start.folder, &["commit-tree", "-m", &format!("entry {i}"), "HEAD^{tree}"]).trim().to_string())
        .collect();
    for (i, id) in ids.iter().enumerate() {
        git(&start.folder, &["update-ref", "--create-reflog", "-m", &format!("entry {i}"), "refs/stash", id]);
        // the store goes on between the entries
        git(&start.folder, &["update-ref", &format!("refs/tags/t{i}"), &start.old]);
    }
    start.twins(
        |repo| {
            git(repo, &["reflog", "delete", "--updateref", "--rewrite", "refs/stash@{1}"]);
        },
        |start, repo| {
            let log = reftable_read_log(repo.path(), start.format, b"refs/stash").unwrap();
            assert_eq!(log.len(), 4);
            let newer = ReftableLogLine { old: log[2].new, ..log[0].clone() };
            let edit = RefEdit {
                expect: RefExpect::Is(RefValue::Id(start.id(&ids[3]))),
                drop_keys: vec![log[1].key.unwrap()],
                lines: vec![newer],
                ..RefEdit::new("refs/stash")
            };
            done(repo.reftable_apply(&[edit], &ReftableOptions::default()));
        },
    );
}

/// Git's twin runs in a linked worktree: the branch is in the shared store, HEAD and its log in the worktree's.
#[test]
fn a_commit_in_a_linked_worktree_keeps_the_logs_apart() {
    let sandbox = Sandbox::new("batch_linked");
    let logs: Vec<String> = [true, false]
        .into_iter()
        .map(|with_git| {
            let start = start(&sandbox, if with_git { "git" } else { "ours" }, ObjectFormat::Sha1);
            let linked = sandbox.path(&[if with_git { "git-linked" } else { "ours-linked" }]);
            git(&start.folder, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
            if with_git {
                git(&linked, &["update-ref", "-m", "commit: the next", "HEAD", &start.new, &start.old]);
            } else {
                let mut edits = a_commit(&start);
                edits[0].name = b"refs/heads/side".to_vec();
                edits[1].expect = RefExpect::Is(RefValue::Symbolic(b"refs/heads/side".to_vec()));
                done(Repository::open(&linked).unwrap().reftable_apply(&edits, &ReftableOptions::default()));
            }
            let mut all = everything(&linked, start.format) + &everything(&start.folder, start.format);
            for checkout in [&linked, &start.folder] {
                git(checkout, &["commit", "--quiet", "--allow-empty", "-m", "later"]);
                all += &everything(checkout, start.format);
            }
            all
        })
        .collect();
    assert_eq!(logs[1], logs[0], "ours, then Git's");
}

// ------------------------------------------------------------------------------------------------------- refusals

#[track_caller]
fn refused(repo: &Repository, edits: &[RefEdit], code: ErrorCode, edit: Option<usize>, says: &str) {
    let store = repo.commondir().join("reftable");
    let before = files(&store);
    let refusal = repo.reftable_apply(edits, &ReftableOptions::default()).expect_err("refused");
    assert_eq!((refusal.error.code(), refusal.edit), (code, edit), "{}", refusal.error);
    assert!(refusal.error.message().contains(says), "{}", refusal.error);
    assert!(files(&store) == before, "the store changed");
}

#[test]
fn a_refused_batch_changes_nothing() {
    let sandbox = Sandbox::new("batch_refused");
    let start = start(&sandbox, "repo", ObjectFormat::Sha1);
    run(&start.folder, &["update-ref", "refs/heads/team/x", &start.old]);
    let repo = Repository::open(&start.folder).unwrap();
    let (old, new) = (start.id(&start.old), start.id(&start.new));
    let good = || set("refs/tags/good", RefExpect::Any, old);
    let is = |id| RefExpect::Is(RefValue::Id(id));

    // expectations; the good edit before each is not written either
    let mismatch = "old value of reference";
    let modified = ErrorCode::Modified;
    refused(&repo, &[good(), set("refs/heads/main", is(new), new)], modified, Some(1), mismatch);
    refused(&repo, &[good(), set("refs/heads/none", is(old), new)], modified, Some(1), mismatch);
    refused(&repo, &[good(), set("refs/heads/main", RefExpect::Absent, new)], modified, Some(1), mismatch);
    let head = |target: &str| RefEdit {
        expect: RefExpect::Is(RefValue::Symbolic(target.as_bytes().to_vec())),
        ..RefEdit::new("HEAD")
    };
    refused(&repo, &[good(), head("refs/heads/side")], modified, Some(1), mismatch);
    refused(&repo, &[good(), set("HEAD", is(old), new)], modified, Some(1), mismatch);

    // names in the way: above, below, and within the batch
    let in_the_way = |name| set(name, RefExpect::Absent, new);
    let directory = ErrorCode::Directory;
    refused(&repo, &[good(), in_the_way("refs/heads/main/x")], directory, Some(1), "'refs/heads/main' exists");
    refused(&repo, &[good(), in_the_way("refs/heads/team")], directory, Some(1), "'refs/heads/team/x' exists");
    let pair = [in_the_way("refs/heads/a/b/c"), in_the_way("refs/heads/a-b"), in_the_way("refs/heads/a")];
    refused(&repo, &pair, directory, Some(2), "together");

    // what no store could take
    let twice = [good(), set("refs/heads/n", RefExpect::Any, old), set("refs/heads/n", RefExpect::Any, new)];
    refused(&repo, &twice, ErrorCode::Invalid, Some(2), "several changes");
    refused(&repo, &[set("refs/heads/a..b", RefExpect::Any, old)], ErrorCode::InvalidSpec, Some(0), "not a valid");
    refused(&repo, &[set("refs/heads/n", RefExpect::Any, Oid::ZERO_SHA1)], ErrorCode::Invalid, Some(0), "invalid");
    let foreign = Oid::from_str_ext(&"1".repeat(64), ObjectFormat::Sha256).unwrap();
    refused(&repo, &[set("refs/heads/n", RefExpect::Any, foreign)], ErrorCode::Invalid, Some(0), "invalid");
    let missing = Oid::from_str(&"1".repeat(40)).unwrap();
    refused(&repo, &[good(), set("refs/heads/n", RefExpect::Any, missing)], ErrorCode::NotFound, Some(1), "");
    let two_lines = RefEdit { lines: vec![start.line(old, new, "one\ntwo")], ..RefEdit::new("HEAD") };
    refused(&repo, &[good(), two_lines], ErrorCode::Invalid, None, "");
    let nul = repo.reftable_apply(&[RefEdit::new("refs/heads/a\0b")], &ReftableOptions::default());
    assert!(nul.is_err());

    // the same batches are fine once nothing is in the way
    let moved = [
        RefEdit { change: RefChange::Delete, ..RefEdit::new("refs/heads/team/x") },
        in_the_way("refs/heads/team"),
        good(),
    ];
    done(repo.reftable_apply(&moved, &ReftableOptions::default()));
    let names = run(&start.folder, &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(names.lines().collect::<Vec<_>>(), ["refs/heads/main", "refs/heads/team", "refs/tags/good"]);
}

#[test]
fn a_store_that_another_program_writes_is_locked() {
    let sandbox = Sandbox::new("batch_locked");
    let start = start(&sandbox, "repo", ObjectFormat::Sha1);
    let repo = Repository::open(&start.folder).unwrap();
    let lock = repo.path().join("reftable").join("tables.list.lock");
    std::fs::write(&lock, "").unwrap();
    refused(&repo, &a_commit(&start), ErrorCode::Locked, None, "");
    // someone who lets go in time is waited for
    let waiting = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        std::fs::remove_file(&lock).unwrap();
    });
    let options = ReftableOptions { lock_timeout_ms: 30_000, ..ReftableOptions::default() };
    done(repo.reftable_apply(&a_commit(&start), &options));
    waiting.join().unwrap();
    assert_eq!(run(&start.folder, &["rev-parse", "HEAD"]).trim(), start.new);
}

/// Another program moved the linked worktree's HEAD: the branch in the other store must not move.
#[test]
fn a_refusal_in_one_store_leaves_the_other_alone() {
    let sandbox = Sandbox::new("batch_two_stores");
    let start = start(&sandbox, "repo", ObjectFormat::Sha1);
    let linked = sandbox.path(&["linked"]);
    git(&start.folder, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    let repo = Repository::open(&linked).unwrap();
    // this HEAD names `side`, not `main`
    let before = everything(&linked, start.format);
    refused(&repo, &a_commit(&start), ErrorCode::Modified, Some(1), "'HEAD'");
    assert_eq!(everything(&linked, start.format), before);
}

/// The list of tables cannot be replaced at the last step: no table and no lock stays, and the next batch is written.
/// (A folder takes the list's place while the table is being written; on Windows an open file does the same, below.)
#[cfg(unix)]
#[test]
fn a_list_that_cannot_be_replaced_leaves_nothing_behind() {
    let sandbox = Sandbox::new("batch_no_list");
    let start = start(&sandbox, "repo", ObjectFormat::Sha1);
    let repo = Repository::open(&start.folder).unwrap();
    let store = repo.path().join("reftable");
    let (list, aside) = (store.join("tables.list"), sandbox.path(&["tables.list"]));
    // many references, so that there is time while the table is written
    let many: Vec<_> =
        (0..30_000).map(|i| set(&format!("refs/tags/t{i:05}"), RefExpect::Any, start.id(&start.old))).collect();
    let mut refused = false;
    for _ in 0..10 {
        let before = files(&store);
        let stop = std::sync::atomic::AtomicBool::new(false);
        let result = std::thread::scope(|scope| {
            let swap = scope.spawn(|| {
                let writing = |e: std::io::Result<std::fs::DirEntry>| {
                    e.is_ok_and(|e| e.file_name().to_string_lossy().contains(".temp."))
                };
                while !std::fs::read_dir(&store).unwrap().any(writing) {
                    if stop.load(std::sync::atomic::Ordering::Relaxed) {
                        return false;
                    }
                }
                std::fs::rename(&list, &aside).unwrap();
                std::fs::create_dir(&list).unwrap();
                true
            });
            let result = repo.reftable_apply(&many, &ReftableOptions::default());
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            (result, swap.join().unwrap())
        });
        let (Err(_), true) = result else {
            // the table was finished first: put things in order and try again
            if list.is_dir() {
                std::fs::remove_dir(&list).unwrap();
                std::fs::rename(&aside, &list).unwrap();
            }
            continue;
        };
        std::fs::remove_dir(&list).unwrap();
        std::fs::rename(&aside, &list).unwrap();
        same_files(&store, &before);
        refused = true;
        break;
    }
    assert!(refused, "the folder never came in time: nothing was tested");
    done(repo.reftable_apply(&a_commit(&start), &ReftableOptions::default()));
    assert_eq!(run(&start.folder, &["rev-parse", "HEAD"]).trim(), start.new);
}

/// The list of tables cannot be replaced while someone has it open without sharing (Windows): in the shared store nothing
/// is written; in the worktree's own, after the shared one, the batch says so.
#[cfg(windows)]
#[test]
fn a_batch_that_stops_between_the_stores_says_what_is_written() {
    use std::os::windows::fs::OpenOptionsExt;
    let sandbox = Sandbox::new("batch_partly");
    let start = start(&sandbox, "repo", ObjectFormat::Sha1);
    let linked = sandbox.path(&["linked"]);
    git(&start.folder, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    let repo = Repository::open(&linked).unwrap();
    let mut edits = a_commit(&start);
    edits[0].name = b"refs/heads/side".to_vec();
    edits[1].expect = RefExpect::Any;
    let hold = |folder: &Path| {
        let list = folder.join("reftable").join("tables.list");
        std::fs::File::options().read(true).share_mode(1).open(list).unwrap() // FILE_SHARE_READ
    };

    let before = (files(&repo.commondir().join("reftable")), files(&repo.path().join("reftable")));
    let held = hold(repo.commondir());
    assert!(repo.reftable_apply(&edits, &ReftableOptions::default()).is_err());
    drop(held);
    same_files(&repo.commondir().join("reftable"), &before.0);
    same_files(&repo.path().join("reftable"), &before.1);

    let held = hold(repo.path());
    let result = repo.reftable_apply(&edits, &ReftableOptions::default()).unwrap();
    drop(held);
    assert_eq!(result, ReftableApplied::WorktreeStoreNotWritten);
    assert_eq!(run(&linked, &["rev-parse", "HEAD"]).trim(), start.new);
    same_files(&repo.path().join("reftable"), &before.1);
    git(&linked, &["commit", "--quiet", "--allow-empty", "-m", "later"]);
}

// ---------------------------------------------------------------------------------------------------------- reads

#[test]
fn references_and_logs_are_read_from_a_folder() {
    let sandbox = Sandbox::new("batch_reads");
    for (name, format) in [("bücher", ObjectFormat::Sha1), ("sha256", ObjectFormat::Sha256)] {
        let start = start(&sandbox, name, format);
        let linked = sandbox.path(&[&format!("{name}-linked")]);
        git(&start.folder, &["worktree", "add", "--quiet", "--detach", linked.to_str().unwrap(), &start.new]);
        let folder = start.folder.join(".git");
        let own = PathBuf::from(run(&linked, &["rev-parse", "--absolute-git-dir"]).trim());
        let read = |folder: &Path, name: &str| reftable_read(folder, format, name.as_bytes()).unwrap();
        assert_eq!(read(&folder, "HEAD"), Some(RefValue::Symbolic(b"refs/heads/main".to_vec())));
        assert_eq!(read(&folder, "refs/heads/main"), Some(RefValue::Id(start.id(&start.old))));
        assert_eq!(read(&own, "HEAD"), Some(RefValue::Id(start.id(&start.new))));
        assert_eq!(read(&folder, "refs/heads/none"), None);
        let log = reftable_read_log(&folder, format, b"refs/heads/main").unwrap();
        assert_eq!(log.len(), 3);
        assert_eq!((log[0].new, log[2].old), (start.id(&start.old), start.zero()));
        assert_eq!((log[0].time, log[0].offset, log[0].message.as_slice()), (TIME, 330, &b"commit: commit 3\n"[..]));
        assert!(reftable_read_log(&folder, format, b"refs/heads/none").unwrap().is_empty());

        // a store that names a table which is not there is an error, never "no such reference"
        std::fs::write(folder.join("reftable").join("tables.list"), "gone.ref\n").unwrap();
        assert_ne!(reftable_read(&folder, format, b"HEAD").unwrap_err().code(), ErrorCode::NotFound);
        assert!(reftable_read_log(&folder, format, b"HEAD").is_err());
    }
}

#[test]
fn names_and_log_texts_need_not_be_utf8() {
    let sandbox = Sandbox::new("batch_bytes");
    let start = start(&sandbox, "repo", ObjectFormat::Sha1);
    let repo = Repository::open(&start.folder).unwrap();
    let id = start.id(&start.old);
    let name = b"refs/heads/caf\xe9";
    let line = ReftableLogLine { name: b"Jos\xe9".to_vec(), ..start.line(start.zero(), id, "branch: made") };
    let edits = [
        RefEdit { change: RefChange::Set(RefValue::Id(id)), lines: vec![line], ..RefEdit::new(&name[..]) },
        RefEdit { change: RefChange::Set(RefValue::Symbolic(name.to_vec())), ..RefEdit::new("refs/heads/link") },
    ];
    done(repo.reftable_apply(&edits, &ReftableOptions::default()));
    assert_eq!(reftable_read(repo.path(), start.format, name).unwrap(), Some(RefValue::Id(id)));
    let link = reftable_read(repo.path(), start.format, b"refs/heads/link").unwrap();
    assert_eq!(link, Some(RefValue::Symbolic(name.to_vec())));
    assert_eq!(reftable_read_log(repo.path(), start.format, name).unwrap()[0].name, b"Jos\xe9");
    // Git follows the symbolic one to it
    assert_eq!(run(&start.folder, &["rev-parse", "refs/heads/link"]).trim(), start.old);
}

#[test]
fn a_repository_with_reference_files_is_refused() {
    let sandbox = Sandbox::new("batch_files");
    let folder = sandbox.init("repo");
    let repo = Repository::open(&folder).unwrap();
    let refusal = repo.reftable_apply(&[RefEdit::new("HEAD")], &ReftableOptions::default()).unwrap_err();
    assert!(refusal.error.message().contains("reftable"), "{}", refusal.error);
}
