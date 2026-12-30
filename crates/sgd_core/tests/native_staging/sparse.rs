//! Staging, unstaging, lines and commits in a sparse checkout, against Git. What must never happen: a file outside the
//! checkout staged or committed as deleted because it is not there, and a file somebody put there passed over or changed.

use crate::compare::*;
use crate::git_does::Writes as _;
use crate::lines::request;
use crate::random::Rng;
use crate::rawindex::RawIndex;
use crate::support::*;
use sgd_core::{Cancel, Change, DiffKind};
use std::path::Path;

const CONE: &str = "/*\n!/*/\n/in/\n";

/// The files of the fixed cases: `top.txt` and `in/` are in the checkout of [`CONE`], `out/` is not.
const FILES: [(&str, &str); 6] = [
    ("top.txt", "top\n"),
    ("in/a.txt", "a\n"),
    ("in/deep/b.txt", "b\n"),
    ("out/c.txt", "c\n"),
    ("out/d.txt", "d\n"),
    ("out/deep/e.txt", "e\n"),
];

/// Turns the sparse checkout on with these patterns (None: no pattern file) and lets Git move the files.
fn sparse(d: &Path, cone: bool, patterns: Option<&str>) {
    git_ok(d, &["config", "core.sparseCheckout", "true"]);
    git_ok(d, &["config", "core.sparseCheckoutCone", if cone { "true" } else { "false" }]);
    let file = git_dir(d).join("info").join("sparse-checkout");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    match patterns {
        Some(text) => std::fs::write(&file, text).unwrap(),
        None => drop(std::fs::remove_file(&file)),
    }
    git_ok(d, &["read-tree", "-mu", "HEAD"]);
}

fn rig(name: &str, files: &[(&str, &str)]) -> Rig {
    let rig = Rig::based(name);
    rig.both(|d| files.iter().for_each(|(name, text)| write(d, name, text)));
    rig.commit_all("base", T0 + 1000);
    rig
}

fn cone_rig(name: &str) -> Rig {
    let rig = rig(name, &FILES);
    rig.both(|d| {
        sparse(d, true, Some(CONE));
        assert!(!d.join("out").exists() && d.join("in/deep/b.txt").exists(), "the fixture leaves out/ away");
    });
    rig
}

/// The entries as the index files hold them. (Every Git command that reads the index hides a bit it would take off.)
fn assert_same_entries(rig: &Rig, what: &str) {
    let read = |d: &Path| RawIndex::read(&git_dir(d).join("index")).expect("a readable index").logical();
    assert_eq!(read(&rig.pair.git), read(&rig.pair.native), "{what}: the index files differ");
}

/// The paths whose entries differ in what a commit takes from them, in the order of their names.
fn recorded(before: &RawIndex, after: &RawIndex) -> Vec<String> {
    let rows = |index: &RawIndex| -> std::collections::BTreeSet<(String, String)> {
        let row = |entry: &crate::rawindex::RawEntry| {
            (entry.path.clone(), format!("{:o} {} {} {}", entry.mode, entry.oid, entry.stage, entry.intent_to_add))
        };
        index.entries.iter().map(row).collect()
    };
    let (before, after) = (rows(before), rows(after));
    let names: std::collections::BTreeSet<&String> =
        before.symmetric_difference(&after).map(|(path, _)| path).collect();
    names.into_iter().cloned().collect()
}

/// Stages with Git and with the engine. A call that stages only a part of what it names first says which part, in a
/// sentence of its own that Git does not have: it is checked here, by what changed in the index, and taken off, so
/// that the rest is compared with Git's words.
fn run_stage(rig: &Rig, files: &[Change]) -> (Outcome, Outcome) {
    let index = || RawIndex::read(&git_dir(&rig.pair.native).join("index")).unwrap();
    let before = index();
    let (git, native) = rig.run_stage(files);
    let Outcome::Git { code: 1, message } = &native else { return (git, native) };
    let on = git_try(&rig.pair.native, &["config", "--type=bool", "core.sparseCheckout"]).text().contains("true");
    let sentence = match &recorded(&before, &index())[..] {
        [one] if on => format!("'{one}' was staged, but not everything that was asked for:\n"),
        [one, two] if on => format!("'{one}' and '{two}' were staged, but not everything that was asked for:\n"),
        more if on && !more.is_empty() => {
            format!("{} files were staged, but not everything that was asked for:\n", more.len())
        }
        _ => String::new(),
    };
    let rest = message.strip_prefix(&sentence);
    let rest = rest.unwrap_or_else(|| panic!("{message:?} does not begin with {sentence:?}")).to_string();
    (git, Outcome::Git { code: 1, message: rest })
}

fn stage(rig: &Rig, what: &str, files: &[Change]) -> Outcome {
    let before = worktree_files(&rig.pair.native);
    let (git, native) = run_stage(rig, files);
    finish(rig, what, git, native, &before)
}

fn unstage(rig: &Rig, what: &str, files: &[Change]) -> Outcome {
    let before = worktree_files(&rig.pair.native);
    let (git, native) = rig.run_unstage(files);
    finish(rig, what, git, native, &before)
}

fn finish(rig: &Rig, what: &str, git: Outcome, native: Outcome, before: &str) -> Outcome {
    assert_eq!(git, native, "{what}: Git and the engine ended differently");
    assert_eq!(before, worktree_files(&rig.pair.native), "{what}: a working file changed");
    assert_same_entries(rig, what);
    assert_same_state(&rig.pair, what);
    git
}

/// What "Stage all" of the app names: every path the status shows.
fn everything(rig: &Rig) -> Vec<Change> {
    rig.oracle.rows(&location(&rig.pair.git)).expect("status")
}

fn commit(rig: &Rig, what: &str, time: i64) -> bool {
    let done = run_commit(rig, what, time);
    assert_same_state(&rig.pair, what);
    done
}

fn run_commit(rig: &Rig, what: &str, time: i64) -> bool {
    let before = worktree_files(&rig.pair.native);
    let (git, native) = commit_pair(&rig.pair, what, time);
    assert_eq!(git.ok(), native.is_ok(), "{what}: {}\n{:?}", git.text(), native.err());
    assert_eq!(before, worktree_files(&rig.pair.native), "{what}: a working file changed");
    assert_same_entries(rig, what);
    assert_eq!(head_id(&rig.pair.git), head_id(&rig.pair.native), "{what}: the commits differ");
    git.ok()
}

fn paths(names: &[&str]) -> Vec<Change> {
    names.iter().map(|name| plain(name)).collect()
}

/// Which of the committed files outside the checkout HEAD still has in our copy.
fn assert_nothing_lost(rig: &Rig, what: &str) {
    let tree = git_ok(&rig.pair.native, &["ls-tree", "-r", "--name-only", "HEAD"]);
    for (name, _) in FILES.iter().filter(|(name, _)| name.starts_with("out/")) {
        assert!(tree.lines().any(|line| line == *name), "{what}: {name} is no longer in HEAD\n{tree}");
    }
    assert!(!git_ok(&rig.pair.native, &["diff", "--cached", "--name-only", "--diff-filter=D"]).contains("out/"));
}

#[test]
fn a_commit_keeps_what_is_outside_the_checkout() {
    let rig = cone_rig("sp_commit");
    rig.both(|d| {
        write(d, "in/a.txt", "a changed\n");
        git_ok(d, &["add", "in/a.txt"]);
    });
    assert!(commit(&rig, "a file in the checkout", T0 + 2000));
    assert_nothing_lost(&rig, "a commit");
    // files that are there again: one as it was, one edited; the bits go with the write, the edit stays
    rig.both(|d| {
        write(d, "out/c.txt", "c\n");
        write(d, "out/d.txt", "d, edited and not saved in any commit\n");
        write(d, "out/new.txt", "never added\n");
        write(d, "top.txt", "top changed\n");
        git_ok(d, &["add", "top.txt"]);
        for name in ["out/c.txt", "out/d.txt"] {
            git_ok(d, &["update-index", "--skip-worktree", name]);
        }
    });
    assert!(commit(&rig, "files that are there again", T0 + 3000));
    assert_nothing_lost(&rig, "a commit with files that are there");
    assert!(!commit(&rig, "nothing is staged", T0 + 4000));
}

/// What a commit leaves in the index beside Git's: which entries still say what their files are, whether the index was written
/// at all, and the status straight after. With files that were touched and not changed, in and outside the checkout, and with
/// hooks that touch or stage.
#[cfg(unix)]
#[test]
fn a_commit_in_a_sparse_checkout_leaves_the_entries_that_git_leaves() {
    fn touch(d: &Path, name: &str) {
        let file = std::fs::File::options().write(true).open(d.join(name)).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000)).unwrap();
    }
    fn stage_one(d: &Path) {
        write(d, "in/a.txt", "a changed\n");
        git_ok(d, &["add", "in/a.txt"]);
    }
    fn outside(d: &Path) {
        write(d, "out/c.txt", "c\n");
        git_ok(d, &["update-index", "--skip-worktree", "out/c.txt"]);
    }
    fn hook(d: &Path, text: &str) {
        let hooks = git_dir(d).join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        crate::common::write_hook(hooks.join("pre-commit"), format!("#!/bin/sh\n{text}\n")).unwrap();
    }
    type Prepare = fn(&Path);
    let rows: [(&str, Prepare); 13] = [
        ("one file is staged", |d| stage_one(d)),
        ("a file in it is touched", |d| (stage_one(d), touch(d, "in/deep/b.txt")).1),
        ("a file in it is touched, nothing is staged", |d| touch(d, "in/deep/b.txt")),
        ("a file in it is changed and not staged", |d| (stage_one(d), write(d, "top.txt", "top changed\n")).1),
        ("a file outside is there", |d| (stage_one(d), outside(d)).1),
        ("a file outside is there, nothing is staged", |d| outside(d)),
        ("a file outside is there and touched", |d| (stage_one(d), outside(d), touch(d, "out/c.txt")).2),
        ("a file outside is there, one in it is touched, nothing is staged", |d| {
            outside(d);
            touch(d, "in/deep/b.txt");
        }),
        ("a file outside is there without the bit, touched, and is to stay", |d| {
            stage_one(d);
            outside(d);
            git_ok(d, &["update-index", "--no-skip-worktree", "out/c.txt"]);
            touch(d, "out/c.txt");
        }),
        ("a new file in it is only announced", |d| {
            stage_one(d);
            write(d, "in/new.txt", "later\n");
            git_ok(d, &["add", "-N", "in/new.txt"]);
        }),
        ("the hook touches a file in it", |d| (stage_one(d), hook(d, "touch -t 201707140240 in/deep/b.txt")).1),
        ("the hook stages a file in it", |d| {
            (stage_one(d), hook(d, &format!("echo hook > top.txt; {} add top.txt", crate::common::git_in_sh()))).1
        }),
        ("the hook makes a file outside", |d| (stage_one(d), hook(d, "mkdir -p out; echo c > out/c.txt")).1),
    ];
    let mut wrong = Vec::new();
    for (what, prepare) in rows {
        let rig = cone_rig("sp_after_commit");
        rig.both(|d| {
            prepare(d);
            // (older than every file, so that none counts as written in the same second)
            let index = std::fs::File::options().write(true).open(git_dir(d).join("index")).unwrap();
            index.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
        });
        let before = [&rig.pair.git, &rig.pair.native].map(|d| index_bytes(d));
        let (git, native) = commit_pair(&rig.pair, what, T0 + 2000);
        assert_eq!(git.ok(), native.is_ok(), "{what}: {}\n{:?}", git.text(), native.err());
        let left = |d: &Path, before: &Vec<u8>| {
            let is_written = index_bytes(d) != *before;
            // (this one renews nothing, so it names the touched files too)
            let stale = git_ok(d, &["diff-files", "--name-only"]);
            (is_written, stale, git_ok(d, &["status", "--porcelain"]))
        };
        let (git, native) = (left(&rig.pair.git, &before[0]), left(&rig.pair.native, &before[1]));
        println!("EVIDENCE|{what}|written {}|{:?}|{:?}", git.0, git.1, git.2);
        if git != native {
            wrong.push(format!("{what}: Git {git:?}, the engine {native:?}"));
        }
        assert_same_entries(&rig, what);
        assert_same_state(&rig.pair, what);
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A conflict ends a commit in a sparse checkout before anything is renewed: the index is the same file, byte for byte, although
/// another entry has old times that a commit would renew, and HEAD is where it was. The words are Git's.
#[cfg(unix)]
#[test]
fn a_commit_with_a_conflict_in_a_sparse_checkout_changes_nothing() {
    for name in ["in/a.txt", "out/c.txt"] {
        let rig = cone_rig("sp_commit_conflict");
        rig.both(|d| {
            unmerge(d, name);
            write(d, "top.txt", "top changed\n");
            git_ok(d, &["add", "top.txt"]);
            let file = std::fs::File::options().write(true).open(d.join("in/deep/b.txt")).unwrap();
            file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000)).unwrap();
        });
        let native = &rig.pair.native;
        let before = (index_bytes(native), head_id(native), worktree_files(native));
        let (git, ours) = commit_pair(&rig.pair, name, T0 + 2000);
        let why = format!("{:#}", ours.expect_err("a commit with a conflict"));
        assert!(!git.ok() && git.text().contains("because you have unmerged files"), "{name}: {}", git.text());
        assert!(why.contains("because you have unmerged files"), "{name}: {why}");
        assert!(before == (index_bytes(native), head_id(native), worktree_files(native)), "{name}: something changed");
        assert!(!git_dir(native).join("index.lock").exists(), "{name}: the lock was left");
    }
}

/// Staging in a sparse checkout renews the entries of the files that are asked for, also through their folder, and of no others,
/// as `git add` does: every file in the checkout is touched and none is changed.
#[cfg(unix)]
#[test]
fn a_stage_in_a_sparse_checkout_renews_the_entries_that_git_renews() {
    let rows: [(&str, bool, &[&str]); 7] = [
        ("one file", false, &["in/a.txt"]),
        ("a folder", false, &["in"]),
        ("a folder and a file", false, &["in/deep", "top.txt"]),
        ("a new file", false, &["in/new.txt"]),
        ("a new file and a tracked one", false, &["in/new.txt", "in/a.txt"]),
        ("a file in other capitals", true, &["in/A.txt"]),
        ("a file in its own capitals, where they do not count", true, &["in/a.txt"]),
    ];
    let mut wrong = Vec::new();
    for (what, folds, files) in rows {
        let rig = cone_rig("sp_renewed");
        rig.config("core.ignorecase", if folds { "true" } else { "false" });
        rig.both(|d| {
            write(d, "in/new.txt", "new\n");
            for name in ["top.txt", "in/a.txt", "in/deep/b.txt"] {
                let file = std::fs::File::options().write(true).open(d.join(name)).unwrap();
                file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000)).unwrap();
            }
        });
        let (git, native) = run_stage(&rig, &paths(files));
        let [git_left, native_left] = [&rig.pair.git, &rig.pair.native].map(|d| {
            // (this one renews nothing itself)
            (git_ok(d, &["diff-files", "--name-only"]), git_ok(d, &["status", "--porcelain"]))
        });
        println!("EVIDENCE|{what}|{git:?}|{git_left:?}");
        if (&git, &git_left) != (&native, &native_left) {
            wrong.push(format!("{what}: Git {git:?} {git_left:?}, the engine {native:?} {native_left:?}"));
        }
        assert_same_entries(&rig, what);
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Files outside that the person edits, deletes, adds: none is staged by "Stage all", and Git's list of them comes back.
#[test]
fn stage_all_leaves_what_is_outside_alone() {
    let rig = cone_rig("sp_all");
    rig.both(|d| {
        write(d, "in/a.txt", "changed\n");
        write(d, "in/new.txt", "new\n");
        std::fs::remove_file(d.join("in/deep/b.txt")).unwrap();
        write(d, "out/d.txt", "edited outside\n");
        write(d, "out/new.txt", "new outside\n");
    });
    let outcome = stage(&rig, "stage all", &everything(&rig));
    assert!(matches!(&outcome, Outcome::Git { code: 1, message } if message.contains("out/new.txt")), "{outcome:?}");
    assert_nothing_lost(&rig, "stage all");
    assert!(commit(&rig, "after stage all", T0 + 2000));
    assert_nothing_lost(&rig, "the commit after stage all");
}

/// An entry outside that has lost its bit and has no file shows as deleted: neither a stage nor a commit takes that over.
#[test]
fn an_entry_outside_without_its_bit_and_its_file_is_never_staged_as_deleted() {
    let rig = cone_rig("sp_nobit");
    rig.both(|d| {
        git_ok(d, &["update-index", "--no-skip-worktree", "out/c.txt", "out/deep/e.txt"]);
        write(d, "in/a.txt", "changed\n");
        assert!(git_ok(d, &["status", "--porcelain"]).contains(" D out/c.txt"));
    });
    stage(&rig, "stage all with a missing file outside", &everything(&rig));
    assert_nothing_lost(&rig, "stage all");
    for names in [&["out/c.txt"][..], &["out"], &["out/deep"], &["out/c.txt", "in/a.txt"]] {
        stage(&rig, &format!("stage {names:?}"), &paths(names));
        assert_nothing_lost(&rig, "a stage by name");
    }
    commit(&rig, "after it", T0 + 2000);
    assert_nothing_lost(&rig, "the commit");
}

#[test]
fn paths_outside_by_name_in_every_form() {
    let rig = cone_rig("sp_names");
    for names in [
        &["out/c.txt"][..],
        &["out"],
        &["out/deep"],
        &["out/c.txt", "top.txt"],
        &["out/none.txt"],
        &["in", "out"],
        &["out/deep/e.txt", "out/c.txt"],
    ] {
        stage(&rig, &format!("nothing is there: {names:?}"), &paths(names));
    }
    rig.both(|d| {
        write(d, ".git/info/exclude", "*.log\nout/ignored/\n");
        write(d, "out/x.log", "log\n");
        write(d, "out/ignored/y.txt", "y\n");
        write(d, "out/z.txt", "z\n");
        write(d, "out/a/new.txt", "z\n");
        write(d, "in/x.log", "log\n");
    });
    for names in [
        &["out"][..],
        &["out/x.log"],
        &["out/x.log", "out/z.txt", "out/a"],
        &["out/ignored", "out/c.txt", "in/x.log", "out/z.txt"],
    ] {
        stage(&rig, &format!("new files: {names:?}"), &paths(names));
    }
    for advice in ["false", "true"] {
        rig.config("advice.updateSparsePath", advice);
        stage(&rig, &format!("advice {advice}"), &paths(&["out/c.txt", "out/z.txt"]));
    }
    assert_nothing_lost(&rig, "stages by name");
}

/// A call that is done only in part says first what is staged: one or two names, from three on the number.
#[test]
fn a_part_that_is_staged_is_named_before_gits_list() {
    for (inside, sentence) in [
        (&[][..], None),
        (&["in/a.txt"], Some("'in/a.txt' was staged, but")),
        (&["top.txt", "in/a.txt"], Some("'in/a.txt' and 'top.txt' were staged, but")),
        (&["top.txt", "in/a.txt", "in/deep/b.txt"], Some("3 files were staged, but")),
    ] {
        let rig = cone_rig("sp_in_part");
        rig.both(|d| {
            inside.iter().for_each(|name| write(d, name, "changed\n"));
            write(d, "out/new.txt", "new\n");
        });
        let names = paths(&[inside, &["out/new.txt"]].concat());
        let native = rig.native.stage_cancellable(&location(&rig.pair.native), &names, &Cancel::new());
        let said = format!("{:#}", native.unwrap_err());
        let git = "The following paths and/or pathspecs matched paths that exist\noutside of your sparse-checkout";
        match sentence {
            Some(sentence) => {
                assert!(said.starts_with(sentence) && said.contains(&format!("asked for:\n{git}")), "{said}")
            }
            None => assert!(said.starts_with(git), "{said}"),
        }
    }
}

/// A new file in the place of a folder that is outside: Git stages it and drops every entry below it without a word. The
/// engine refuses that by name. (The other way round, a folder in the place of a file, needs patterns with that hole.)
#[test]
fn a_file_in_the_place_of_a_folder_outside_is_refused_by_name() {
    let rig = cone_rig("sp_place");
    rig.both(|d| write(d, "out", "a file named as the folder\n"));
    rig.refused("a file named out", true, &["out"], "out/c.txt");
    let other = self::rig("sp_place2", &[("x", "a file\n"), ("top.txt", "t\n")]);
    other.both(|d| {
        sparse(d, false, Some("/top.txt\n/x/*\n"));
        git_ok(d, &["update-index", "--skip-worktree", "x"]);
        let _ = std::fs::remove_file(d.join("x"));
        write(d, "x/new.txt", "new\n");
    });
    other.refused("a folder where x was", true, &["x/new.txt"], "deletion of x,");
}

#[test]
fn unstaging_and_lines_outside_the_checkout() {
    let rig = cone_rig("sp_unstage");
    rig.both(|d| {
        write(d, "out/c.txt", "c\nline two\nline three\n");
        write(d, "out/n.txt", "n\n");
        git_ok(d, &["add", "--sparse", "out/c.txt", "out/n.txt"]);
        git_ok(d, &["rm", "-q", "--cached", "--sparse", "out/d.txt"]);
    });
    unstage(&rig, "a deletion outside", &paths(&["out/d.txt"]));
    assert_nothing_lost(&rig, "unstage");
    stage(&rig, "stage all afterwards", &everything(&rig));
    assert_nothing_lost(&rig, "stage all after unstage");
    rig.lines("unstage a line outside", "out/c.txt", DiffKind::Index, |n| n == 0);
    rig.lines("stage a line outside", "out/c.txt", DiffKind::Worktree, |n| n == 0);
    unstage(&rig, "files outside", &paths(&["out/c.txt", "out/n.txt"]));
    unstage(&rig, "an entry that is HEAD's", &paths(&["out/deep/e.txt"]));
    // the bit is on in the index file, the file is there: its lines are staged, and the bit goes
    rig.both(|d| drop(git_ok(d, &["update-index", "--skip-worktree", "out/c.txt"])));
    rig.lines("a line of a file with the bit", "out/c.txt", DiffKind::Worktree, |n| n == 0);
    assert_same_entries(&rig, "lines");
}

/// Before the first commit "unstage" is `git rm --cached`, which leaves entries outside alone.
#[test]
fn unstaging_before_the_first_commit() {
    let rig = Rig::empty("sp_unborn");
    rig.both(|d| {
        FILES.iter().for_each(|(name, text)| write(d, name, text));
        git_ok(d, &["add", "-A"]);
        git_ok(d, &["config", "core.sparseCheckout", "true"]);
        git_ok(d, &["config", "core.sparseCheckoutCone", "true"]);
        write(d, ".git/info/sparse-checkout", CONE);
        git_ok(d, &["update-index", "--skip-worktree", "out/deep/e.txt"]);
        std::fs::remove_file(d.join("out/deep/e.txt")).unwrap();
    });
    for names in [&["out/c.txt", "in/a.txt"][..], &["out/deep/e.txt"], &["out"], &["in"]] {
        unstage(&rig, &format!("{names:?}"), &paths(names));
    }
}

/// `sparse.expectFilesOutsideOfPatterns`: Git keeps the bit of a file that is there, and does not look at the file.
#[test]
fn files_that_are_expected_outside_are_not_looked_at() {
    let rig = cone_rig("sp_expected");
    rig.config("sparse.expectFilesOutsideOfPatterns", "true");
    rig.both(|d| {
        write(d, "out/c.txt", "somebody else's\n");
        write(d, "in/a.txt", "changed\n");
    });
    stage(&rig, "all", &paths(&["out/c.txt", "in/a.txt", "out"]));
    assert!(commit(&rig, "with an expected file", T0 + 2000));
    assert_nothing_lost(&rig, "expected files");
}

/// Puts the skip-worktree bit on every stage of `path` in an index of version 3, which no command of Git does for an
/// unmerged entry.
fn leave_out_unmerged(d: &Path, path: &str) {
    let file = git_dir(d).join("index");
    let old = std::fs::read(&file).unwrap();
    assert_eq!(&old[..8], b"DIRC\0\0\0\x03", "the other entries outside have the bit");
    let count = u32::from_be_bytes(old[8..12].try_into().unwrap());
    let mut new = old[..12].to_vec();
    let (mut at, mut changed) = (12, 0);
    for _ in 0..count {
        // the length of an entry: what comes before the name, the name, and one to eight zeros
        let fixed = if old[at + 60] & 0x40 == 0 { 62 } else { 64 };
        let name = old[at + fixed..].split(|byte| *byte == 0).next().unwrap();
        let padded = |length: usize| (length + 8) / 8 * 8;
        let entry = &old[at..at + padded(fixed + name.len())];
        if name == path.as_bytes() {
            assert_eq!(fixed, 62);
            let start = new.len();
            new.extend_from_slice(&entry[..60]);
            new.extend_from_slice(&[entry[60] | 0x40, entry[61], 0x40, 0]);
            new.extend_from_slice(name);
            new.resize(start + padded(64 + name.len()), 0);
            changed += 1;
        } else {
            new.extend_from_slice(entry);
        }
        at += entry.len();
    }
    assert_eq!(changed, 3, "three stages");
    new.extend_from_slice(&old[at..old.len() - 20]);
    new.extend_from_slice(&crate::rawindex::sha1(&new));
    std::fs::write(&file, new).unwrap();
}

/// Puts something where a file outside the checkout would be.
type Put<'a> = &'a dyn Fn(&Path);

/// What takes the bit off an entry outside, case by case as in artifacts/nogit/design/sparse-present-behaviour.md: another
/// file is staged, and the entries in the two index files are the same.
#[test]
fn what_is_there_under_the_name_of_an_entry_outside_takes_its_bit_off() {
    fn folder(d: &Path, name: &str) {
        std::fs::create_dir_all(d.join(name)).unwrap();
    }
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut cases: Vec<(&str, usize, Put)> = vec![
        ("nothing", 0, &|_| {}),
        ("the file as committed", 1, &|d| write(d, "out/c.txt", "c\n")),
        ("the file, edited", 1, &|d| write(d, "out/c.txt", "mine\n")),
        ("two files in two folders", 2, &|d| ["out/d.txt", "out/deep/e.txt"].iter().for_each(|f| write(d, f, "x\n"))),
        ("an empty folder in the file's place", 1, &|d| folder(d, "out/c.txt")),
        ("a folder with a file in the file's place", 1, &|d| write(d, "out/c.txt/own.txt", "own\n")),
        ("a file in the place of the folder", 0, &|d| write(d, "out", "own\n")),
        ("a file in the place of the inner folder", 0, &|d| write(d, "out/deep", "own\n")),
        ("the empty folder", 0, &|d| folder(d, "out/deep")),
        ("a file of another name", 0, &|d| write(d, "out/c.txt.orig", "own\n")),
        ("a name that begins like the folder", 0, &|d| write(d, "out.txt", "own\n")),
        ("a file inside the patterns with the bit", 1, &|d| {
            git_ok(d, &["update-index", "--skip-worktree", "in/deep/b.txt"]);
        }),
        ("core.sparseCheckout off", 0, &|d| {
            git_ok(d, &["config", "core.sparseCheckout", "false"]);
            write(d, "out/c.txt", "mine\n");
        }),
        ("the folder of a submodule", 1, &|d| {
            let entry = format!("160000,{},out/sub", git_ok(d, &["rev-parse", "HEAD"]).trim());
            git_ok(d, &["update-index", "--add", "--cacheinfo", &entry]);
            git_ok(d, &["update-index", "--skip-worktree", "out/sub"]);
            folder(d, "out/sub");
        }),
        ("a submodule without its folder", 0, &|d| {
            let entry = format!("160000,{},out/sub", git_ok(d, &["rev-parse", "HEAD"]).trim());
            git_ok(d, &["update-index", "--add", "--cacheinfo", &entry]);
            git_ok(d, &["update-index", "--skip-worktree", "out/sub"]);
        }),
    ];
    #[cfg(unix)]
    cases.extend::<[(&str, usize, Put); 4]>([
        ("a link to a file", 1, &|d| {
            folder(d, "out");
            std::os::unix::fs::symlink("../top.txt", d.join("out/c.txt")).unwrap();
        }),
        ("a link that leads nowhere", 1, &|d| {
            folder(d, "out");
            std::os::unix::fs::symlink("nowhere", d.join("out/c.txt")).unwrap();
        }),
        ("a folder link that leads nowhere", 0, &|d| std::os::unix::fs::symlink("nowhere", d.join("out")).unwrap()),
        ("a folder that can be searched and not read", 1, &|d| {
            use std::os::unix::fs::PermissionsExt;
            write(d, "out/c.txt", "mine\n");
            std::fs::set_permissions(d.join("out"), std::fs::Permissions::from_mode(0o311)).unwrap();
        }),
    ]);
    for (number, (what, cleared, put)) in cases.iter().enumerate() {
        let rig = cone_rig(&format!("sp_there_{number}"));
        let bits = |d: &Path| {
            let index = RawIndex::read(&git_dir(d).join("index")).unwrap();
            index.entries.iter().filter(|entry| entry.skip_worktree).count()
        };
        rig.both(|d| {
            put(d);
            write(d, "in/a.txt", "changed\n");
        });
        let before = bits(&rig.pair.git);
        let (git, native) = rig.run_stage(&paths(&["in/a.txt"]));
        assert_eq!(git, native, "{what}");
        assert_same_entries(&rig, what);
        assert_eq!(before - bits(&rig.pair.git), *cleared, "{what}: the entries that lost their bit");
        #[cfg(unix)]
        rig.both(|d| {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(d.join("out"), std::fs::Permissions::from_mode(0o755));
        });
    }
}

/// Another spelling of the name: with `core.ignoreCase` too it is what the disk says.
#[test]
fn another_spelling_of_a_file_outside_counts_as_the_disk_says() {
    for (number, name) in ["out/C.TXT", "OUT/c.txt"].iter().enumerate() {
        for fold in ["true", "false"] {
            let rig = cone_rig(&format!("sp_spelling_{number}_{fold}"));
            rig.config("core.ignoreCase", fold);
            rig.both(|d| {
                write(d, name, "mine\n");
                write(d, "in/a.txt", "changed\n");
            });
            let (git, native) = rig.run_stage(&paths(&["in/a.txt"]));
            assert_eq!(git, native, "{name} {fold}");
            assert_same_entries(&rig, name);
        }
    }
}

/// Puts the three stages of a conflict in the place of the entry of `path`.
fn unmerge(d: &Path, path: &str) {
    let id = git_ok(d, &["rev-parse", &format!("HEAD:{path}")]);
    let zero = "0".repeat(id.trim().len());
    let stages: String = (1..=3).map(|stage| format!("100644 {} {stage}\t{path}\n", id.trim())).collect();
    crate::common::run_input(d, &format!("0 {zero}\t{path}\n{stages}"), &["update-index", "--index-info"]);
}

/// An unmerged entry with the bit: all its stages keep it without a file, and lose it with one.
#[test]
fn an_unmerged_entry_outside_loses_its_bit_on_every_stage() {
    for is_there in [false, true] {
        let rig = cone_rig(&format!("sp_unmerged_{is_there}"));
        rig.both(|d| {
            unmerge(d, "out/c.txt");
            leave_out_unmerged(d, "out/c.txt");
            if is_there {
                write(d, "out/c.txt", "mine\n");
            }
            write(d, "in/a.txt", "changed\n");
        });
        let (git, native) = rig.run_stage(&paths(&["in/a.txt"]));
        assert_eq!(git, native, "{is_there}");
        assert_same_entries(&rig, "unmerged");
        let index = RawIndex::read(&git_dir(&rig.pair.native).join("index")).unwrap();
        let bits: Vec<bool> =
            index.entries.iter().filter(|entry| entry.path == "out/c.txt").map(|entry| entry.skip_worktree).collect();
        assert_eq!(bits, [!is_there; 3]);
    }
}

/// A folder outside that cannot be looked into: Git leaves the bits, and passes over what is in it. Here nothing is
/// written, and the message names what could not be looked at.
#[cfg(unix)]
#[test]
fn a_folder_outside_that_cannot_be_searched_stops_the_write() {
    use std::os::unix::fs::PermissionsExt;
    let rig = cone_rig("sp_locked");
    let d = &rig.pair.native;
    write(d, "out/c.txt", "mine\n");
    write(d, "in/a.txt", "changed\n");
    let mode = |mode| std::fs::set_permissions(d.join("out"), std::fs::Permissions::from_mode(mode)).unwrap();
    mode(0o644);
    if std::fs::symlink_metadata(d.join("out/c.txt")).is_ok() {
        return mode(0o755); // (root looks into every folder)
    }
    let before = std::fs::read(git_dir(d).join("index")).unwrap();
    let error = rig.native.stage_cancellable(&location(d), &paths(&["in/a.txt"]), &Cancel::new()).unwrap_err();
    mode(0o755);
    assert!(format!("{error:#}").contains("out/c.txt"), "{error:#}");
    assert_eq!(before, std::fs::read(git_dir(d).join("index")).unwrap());
}

/// The bit without a sparse checkout (`git update-index --skip-worktree`): the edit is not staged and Git says so.
#[test]
fn the_bit_without_a_sparse_checkout() {
    let rig = rig("sp_only_bit", &FILES);
    rig.both(|d| {
        git_ok(d, &["update-index", "--skip-worktree", "in/a.txt", "out/c.txt"]);
        write(d, "in/a.txt", "my own settings\n");
        std::fs::remove_file(d.join("out/c.txt")).unwrap();
        write(d, "top.txt", "changed\n");
    });
    stage(&rig, "by name", &paths(&["in/a.txt", "out/c.txt", "top.txt"]));
    stage(&rig, "folders", &paths(&["in", "out"]));
    assert!(commit(&rig, "the rest", T0 + 2000));
    assert_nothing_lost(&rig, "the bit alone");
}

/// A link in the place of a folder outside: Git follows it, takes the files behind it for the checkout's and then shows
/// them as deleted. The engine does not follow it: the entries keep their bit, and nothing behind the link is touched.
#[cfg(unix)]
#[test]
fn a_link_in_the_place_of_a_folder_outside_is_not_followed() {
    let rig = cone_rig("sp_link");
    let elsewhere = rig.sb.path("elsewhere");
    write(&elsewhere, "c.txt", "not ours\n");
    let d = &rig.pair.native;
    std::os::unix::fs::symlink(&elsewhere, d.join("out")).unwrap();
    write(d, "in/a.txt", "changed\n");
    rig.native.stage_cancellable(&location(d), &paths(&["in/a.txt"]), &Cancel::new()).unwrap();
    let index = RawIndex::read(&git_dir(d).join("index")).unwrap();
    let bits = index.entries.iter().filter(|e| e.path.starts_with("out/")).map(|e| e.skip_worktree);
    assert_eq!(bits.collect::<Vec<_>>(), [true; 3]);
    assert_eq!(read(&elsewhere, "c.txt"), "not ours\n");
}

/// With a link in the place of an outside folder Git's status shows those of its files as deleted that something behind the
/// link has the name of. `git add -A` stages that;
/// here Stage and Stage all are refused and name every such file, and a commit of something else keeps them.
#[cfg(unix)]
#[test]
fn files_behind_a_link_are_named_and_never_staged_as_deleted() {
    let rig = cone_rig("sp_link_named");
    let elsewhere = rig.sb.path("elsewhere");
    ["c.txt", "d.txt", "deep/e.txt"].iter().for_each(|name| write(&elsewhere, name, "not ours\n"));
    rig.both(|d| {
        std::os::unix::fs::symlink(&elsewhere, d.join("out")).unwrap();
        write(d, "in/a.txt", "changed\n");
    });
    const FILES: [&str; 3] = ["out/c.txt", "out/d.txt", "out/deep/e.txt"];
    let shown = git_ok(&rig.pair.git, &["status", "--porcelain", "-uall"]);
    assert!(FILES.iter().all(|file| shown.contains(&format!(" D {file}"))) && shown.contains("?? out"), "{shown}");
    let every: Vec<&str> = [&["in/a.txt"], &FILES[..], &["out"]].concat();
    for file in FILES {
        rig.refused("stage one", true, &[file], file);
        rig.refused("stage all, as Git's status lists it", true, &every, file);
        rig.refused("the link alone", true, &["out"], file);
        rig.refused("the link and a file inside", true, &["in/a.txt", "out"], file);
    }
    let d = &rig.pair.native;
    rig.native.stage_cancellable(&location(d), &paths(&["in/a.txt"]), &Cancel::new()).unwrap();
    // (Git's copy commits what its own staging of the same file left)
    git_ok(&rig.pair.git, &["add", "-A", "--", "in/a.txt"]);
    let (git, native) = commit_pair(&rig.pair, "one", T0 + 7000);
    assert!(git.ok() && native.is_ok(), "{}\n{:?}", git.text(), native.err());
    let tree = git_ok(d, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(FILES.iter().all(|file| tree.contains(file)), "{tree}");
    assert_eq!(git_ok(d, &["show", "--format=", "--name-status", "HEAD"]).trim(), "M\tin/a.txt");
    ["c.txt", "d.txt", "deep/e.txt"].iter().for_each(|name| assert_eq!(read(&elsewhere, name), "not ours\n"));
}

/// What this lane has not built yet stays refused, and an unreadable setting or pattern file is refused by name.
#[test]
fn what_is_not_known_is_refused_with_nothing_changed() {
    let rig = cone_rig("sp_refused");
    rig.both(|d| write(d, "in/a.txt", "changed\n"));
    let file = git_dir(&rig.pair.native).join("info/sparse-checkout");
    std::fs::write(&file, b"/*\n!/*/\n/i\0n/\n").unwrap();
    rig.refused("a NUL byte", true, &["in/a.txt"], "NUL byte");
    std::fs::write(&file, "/*\n!/*/\n/a\\\\\\/\n").unwrap();
    rig.refused("a backslash at the end", true, &["in/a.txt"], "backslash");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    rig.refused("a folder", true, &["in/a.txt"], "cannot be read");
    std::fs::remove_dir(&file).unwrap();
    std::fs::write(&file, CONE).unwrap();
    git_ok(&rig.pair.native, &["sparse-checkout", "reapply", "--sparse-index"]);
    let index = index_bytes(&rig.pair.native);
    let error = rig.native.stage_cancellable(&location(&rig.pair.native), &paths(&["in/a.txt"]), &Cancel::new());
    assert!(matches!(outcome(error), Outcome::Unsupported(_)), "a sparse index");
    assert_eq!(index, index_bytes(&rig.pair.native));
}

/// The write stops or the process dies at each of its steps: the index is the one before or Git's result, every file is as
/// it was, and the same call goes through afterwards.
#[test]
fn a_write_that_stops_at_any_step_loses_nothing() {
    use sgd_core::native_write::set_failpoint;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    type Action = fn(&Rig) -> bool;
    let actions: [(&str, Action); 4] = [
        ("stage", |rig| {
            let done = rig.native.stage_cancellable(&location(&rig.pair.native), &everything(rig), &Cancel::new());
            // (exit 1 with the list of paths left alone is the good end here)
            matches!(outcome(done), Outcome::Git { code: 1, .. })
        }),
        ("unstage", |rig| {
            let files = paths(&["in/deep/b.txt"]);
            rig.native.unstage_cancellable(&location(&rig.pair.native), &files, &Cancel::new()).is_ok()
        }),
        ("lines", |rig| {
            let dir = &rig.pair.native;
            let pick = crate::lines::pick_of(
                &crate::lines::changed_lines(&crate::lines::patch_of(&rig.pair.git, "out/c.txt", DiffKind::Worktree)),
                |n| n == 0,
            );
            rig.native.apply_lines(&location(dir), &request(dir, "out/c.txt", DiffKind::Worktree), &pick).is_ok()
        }),
        ("commit", |rig| {
            let request =
                sgd_core::native_write::CommitRequest { message: "stopped".to_string(), default_identity: None };
            let location = location(&rig.pair.native);
            sgd_core::native_write::commit(&native_dated(T0 + 2000), &location, &request, &Cancel::new()).is_ok()
        }),
    ];
    let mut stopped = 0;
    for (name, action) in actions {
        for step in ["index:locked", "index:written", "index:install"] {
            for died in [false, true] {
                let what = format!("{name} at {step}, died {died}");
                let rig = cone_rig("sp_stop");
                rig.both(|d| {
                    write(d, "in/a.txt", "changed\n");
                    write(d, "in/deep/b.txt", "staged\n");
                    git_ok(d, &["add", "in/deep/b.txt"]);
                    write(d, "out/c.txt", "c\nedited outside\nand again\n");
                    write(d, "out/new.txt", "never added\n");
                    git_ok(d, &["update-index", "--skip-worktree", "out/c.txt"]);
                });
                let dir = &rig.pair.native;
                let (index, files, head) = (index_bytes(dir), worktree_files(dir), head_id(dir));
                let hit = std::rc::Rc::new(std::cell::Cell::new(false));
                let seen = hit.clone();
                set_failpoint(Some(Box::new(move |at| (at == step).then(|| seen.replace(true)).map(|_| died))));
                let result = catch_unwind(AssertUnwindSafe(|| action(&rig)));
                set_failpoint(None);
                assert!(hit.get(), "{what}: the step was not reached");
                assert!(!matches!(result, Ok(true)), "{what}: it must not report success");
                stopped += 1;
                assert_eq!(files, worktree_files(dir), "{what}: a working file changed");
                assert_eq!(index, index_bytes(dir), "{what}: the index changed");
                assert_eq!(head, head_id(dir), "{what}: HEAD moved");
                if died {
                    let _ = std::fs::remove_file(git_dir(dir).join("index.lock"));
                }
                assert!(action(&rig), "{what}: the same call goes through afterwards");
                assert_eq!(files, worktree_files(dir), "{what}: a working file changed in the second call");
                assert_nothing_lost(&rig, &what);
            }
        }
    }
    assert_eq!(stopped, 24);
}

/// Git's own answer (`git sparse-checkout check-rules`) for generated pattern files and paths.
#[test]
fn generated_patterns_hold_the_paths_git_holds() {
    const LINES: &[&str] = &[
        "/*",
        "!/*/",
        "/a/",
        "!/a/*/",
        "/a/b/",
        "!/a/b/*/",
        "/b/",
        "/a/",
        "*.txt",
        "!*.md",
        "a/",
        "b/c",
        "**/c",
        "/a/**",
        "!/a/b/",
        "/a",
        "!a",
        "/a\\*b/",
        "/\\*/",
        "/a/\\*/",
        "# note",
        "",
        " ",
        "/sp ace/ ",
        "/c/\\ ",
        "\r",
        "!",
        "/",
        "/[ab]/",
        "/A/",
        "/a\\\\b/",
        "!/*",
        "/*/",
        "\\!x",
        "c/*",
        "!c/x.txt",
        "x.md\r",
        "/a/b/c/",
        "!/b/*/",
        "/d?/",
    ];
    const NAMES: &[&str] =
        &["a", "b", "c", "x.txt", "n.md", "A", "a*b", "*", "sp ace", "a\\b", "!x", "d1", "x.md", " "];
    let sandbox = Sandbox::new("sp_rules");
    let pair = Pair::empty(&sandbox);
    let dir = &pair.native;
    git_ok(dir, &["config", "core.sparseCheckout", "true"]);
    std::fs::create_dir_all(git_dir(dir).join("info")).unwrap();
    let mut rng = Rng::new(0x5BA6_5E11, 1);
    let (mut inside, mut outside, mut cones) = (0, 0, 0);
    for round in 0..400 {
        let cone = rng.chance(60);
        let fold = rng.chance(30);
        git_ok(dir, &["config", "core.sparseCheckoutCone", if cone { "true" } else { "false" }]);
        git_ok(dir, &["config", "core.ignorecase", if fold { "true" } else { "false" }]);
        // half of the files begin as Git writes them, so that the cone form is really met
        let usual = rng.chance(60);
        let mut text = if usual { "/*\n!/*/\n".to_string() } else { String::new() };
        for _ in 0..rng.below(5) {
            text.push_str(LINES[if usual { 2 + rng.below(6) } else { rng.below(LINES.len()) }]);
            text.push('\n');
        }
        if rng.chance(10) {
            text = format!("\u{feff}{}", text.trim_end());
        }
        std::fs::write(git_dir(dir).join("info/sparse-checkout"), &text).unwrap();
        let mut asked: Vec<String> = (0..60)
            .map(|_| {
                let parts: Vec<&str> = (0..1 + rng.below(4)).map(|_| NAMES[rng.below(NAMES.len())]).collect();
                let path = parts.join("/") + if rng.chance(10) { "/" } else { "" };
                // (Git for Windows takes a backslash for a slash, and no index has one in a name there)
                if cfg!(windows) { path.replace('\\', "-") } else { path }
            })
            .collect();
        asked.sort();
        asked.dedup();
        let input: String = asked.iter().map(|path| format!("{path}\0")).collect();
        let held = crate::common::run_input(dir, &input, &["sparse-checkout", "check-rules", "-z"]);
        let held: std::collections::HashSet<&str> = held.split('\0').collect();
        let asked: Vec<&str> = asked.iter().map(String::as_str).collect();
        let answers = sgd_core::native_write::in_sparse_checkout(&location(dir), &asked).unwrap();
        for (path, answer) in asked.iter().zip(answers) {
            assert_eq!(answer, held.contains(path), "round {round} cone {cone} fold {fold}: {path:?}\n{text}");
            if answer { inside += 1 } else { outside += 1 }
        }
        cones += usize::from(cone && usual);
    }
    assert!(inside > 2000 && outside > 2000 && cones > 80, "{inside} in, {outside} out, {cones} cones");
}

/// Files in cone mode as `git sparse-checkout set` writes them, then damaged: lines lost, doubled, moved, changed by hand.
/// Every folder of every length is asked about, as Git answers it.
#[test]
fn damaged_cone_files_hold_the_paths_git_holds() {
    const FOLDERS: [&str; 12] =
        ["a", "a/b", "a/b/c", "a/*", "*", "b", "B", "a/B", "x[1]/y?", "b/\u{e9}", "sp ace", "back\\slash/a"];
    const OTHER: [&str; 24] = [
        "/*", "!/*/", "/*/", "!/*/*/", "/a/*/", "/a/\\*/", "!/a/\\*/", "/\\*/", "!/\\*/*/", "/a/b", "a/", "!/a/",
        "/a//", "//", "/", "!", " ", "# a", "", "/a/ ", "/a/\t", "/\\a/", "/a/**/", "!!/a/",
    ];
    let sandbox = Sandbox::new("sp_damaged");
    let pair = Pair::empty(&sandbox);
    let dir = &pair.native;
    git_ok(dir, &["config", "core.sparseCheckout", "true"]);
    git_ok(dir, &["config", "core.sparseCheckoutCone", "true"]);
    std::fs::create_dir_all(git_dir(dir).join("info")).unwrap();
    let mut asked: Vec<String> = vec!["top".into(), "A/f".into(), "A/b/f".into(), "a/d/f".into(), "b/\u{c9}/f".into()];
    for folder in FOLDERS {
        for (end, _) in folder.match_indices('/').chain([(folder.len(), "")]) {
            asked.extend(["/", "/f", "/z/f", "z/f"].map(|more| format!("{}{more}", &folder[..end])));
        }
    }
    asked.sort();
    asked.dedup();
    let input: String = asked.iter().map(|path| format!("{path}\0")).collect();
    let paths: Vec<&str> = asked.iter().map(String::as_str).collect();
    let mut rng = Rng::new(0xC0_4E, 1);
    let (mut as_cone, mut as_lines, mut wrong) = (0, 0, Vec::new());
    for _ in 0..500 {
        let fold = rng.chance(30);
        git_ok(dir, &["config", "core.ignorecase", if fold { "true" } else { "false" }]);
        let mut whole: Vec<&str> = (0..rng.below(5)).map(|_| FOLDERS[rng.below(FOLDERS.len())]).collect();
        whole.sort();
        whole.dedup();
        let escaped = |folder: &str| {
            folder.chars().flat_map(|c| "*?[\\".contains(c).then_some('\\').into_iter().chain([c])).collect::<String>()
        };
        let mut lines = vec!["/*".to_string(), "!/*/".to_string()];
        let mut above = std::collections::BTreeSet::new();
        for folder in &whole {
            for (end, _) in folder.match_indices('/') {
                if above.insert(&folder[..end]) && !whole.contains(&&folder[..end]) {
                    let folder = escaped(&folder[..end]);
                    lines.extend([format!("/{folder}/"), format!("!/{folder}/*/")]);
                }
            }
            lines.push(format!("/{}/", escaped(folder)));
        }
        for _ in 0..rng.below(4) {
            let at = rng.below(lines.len());
            match rng.below(8) {
                0 if lines.len() > 1 => drop(lines.remove(at)),
                1 => lines.push(lines[at].clone()),
                2 => {
                    let other = rng.below(lines.len());
                    lines.swap(at, other);
                }
                3 => lines[at] = lines[at].to_uppercase(),
                4 => lines[at].push([' ', '\r', '\t', '*'][rng.below(4)]),
                5 => {
                    let folder = escaped(FOLDERS[rng.below(FOLDERS.len())]);
                    lines.push(if rng.chance(50) { format!("!/{folder}/*/") } else { format!("/{folder}/") });
                }
                _ => lines.insert(at, OTHER[rng.below(OTHER.len())].to_string()),
            }
        }
        let text = lines.join(if rng.chance(10) { "\r\n" } else { "\n" }) + if rng.chance(90) { "\n" } else { "" };
        std::fs::write(git_dir(dir).join("info/sparse-checkout"), &text).unwrap();
        let theirs = {
            use std::io::Write;
            let mut command = crate::common::command();
            let piped = std::process::Stdio::piped;
            let arguments = ["sparse-checkout", "check-rules", "-z"];
            command.current_dir(dir).args(arguments).stdin(piped()).stdout(piped()).stderr(piped());
            let mut child = command.spawn().unwrap();
            child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
            child.wait_with_output().unwrap()
        };
        assert!(theirs.status.success(), "{text:?}");
        let held = String::from_utf8(theirs.stdout).unwrap();
        let held: std::collections::HashSet<&str> = held.split('\0').collect();
        if String::from_utf8_lossy(&theirs.stderr).contains("disabling cone") {
            as_lines += 1
        } else {
            as_cone += 1
        }
        let ours = sgd_core::native_write::in_sparse_checkout(&location(dir), &paths).unwrap();
        let differ: Vec<&&str> = paths
            .iter()
            .zip(ours)
            .filter(|(path, ours)| held.contains(**path) != *ours)
            .map(|(path, _)| path)
            .collect();
        if !differ.is_empty() {
            wrong.push(format!("fold {fold}, {text:?}: {differ:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
    assert!(as_cone > 150 && as_lines > 100, "{as_cone} in cone mode, {as_lines} line by line");
}

const NAMES: [&str; 14] = [
    "top.txt",
    "n.md",
    "a/f.txt",
    "a/g.md",
    "a/b/f.txt",
    "a/b/c/f.txt",
    "a/d/f.txt",
    "b/f.txt",
    "b/c/f.txt",
    "b/c/g.md",
    "c/f.txt",
    "c/d/e/f.txt",
    "sp ace/f.txt",
    "x",
];
const FOLDERS: [&str; 8] = ["a", "a/b", "a/b/c", "b", "b/c", "c", "c/d", "sp ace"];
const PATTERNS: [(bool, &str); 12] = [
    (true, "/*\n!/*/\n"),
    (true, "/*\n!/*/\n/a/\n"),
    (true, "/*\n!/*/\n/a/\n!/a/*/\n/a/b/\n"),
    (true, "/*\n!/*/\n/b/\n!/b/*/\n/b/c/\n/sp ace/\n"),
    (true, "/*\n"),
    (true, ""),
    (true, "*.txt\n"),
    (false, "*.txt\n!/b/\n"),
    (false, "/*\n!*.md\n"),
    (false, "/a/\n!/a/b/f.txt\n"),
    (false, "f.txt\n"),
    (false, ""),
];

/// Generated trees, patterns, changes in and outside the checkout, and stages, unstages, lines and commits in a row.
/// A file outside that is there for a while: a write that leaves it alone must not save that it is there, or it would show
/// as deleted once it is gone.
#[test]
fn a_file_outside_that_comes_and_goes_is_never_shown_as_deleted() {
    let rig = cone_rig("sp_comes_and_goes");
    rig.both(|d| write(d, "out/c.txt", "mine\n"));
    assert!(matches!(stage(&rig, "there", &paths(&["out/c.txt"])), Outcome::Git { code: 1, .. }));
    rig.both(|d| std::fs::remove_file(d.join("out/c.txt")).unwrap());
    for d in [&rig.pair.git, &rig.pair.native] {
        assert_eq!(git_ok(d, &["status", "--porcelain"]).trim(), "", "{}", d.display());
    }
    assert_same_state(&rig.pair, "gone again");
}

#[test]
fn generated_writes_in_a_sparse_checkout_end_as_gits() {
    let seed: u64 = std::env::var("STAGING_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x5BA6_5E00);
    let rounds: u64 = std::env::var("SPARSE_ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    let only: Option<u64> = std::env::var("STAGING_ONLY").ok().and_then(|s| s.parse().ok());
    let (mut writes, mut refused, mut with_list) = (0, 0, 0);
    for round in only.map_or(0..rounds, |n| n..n + 1) {
        let mut rng = Rng::new(seed, round);
        let base: Vec<&str> = NAMES.into_iter().filter(|_| rng.chance(75)).collect();
        let files: Vec<(&str, &str)> = base.iter().map(|name| (*name, "one\ntwo\nthree\n")).collect();
        let rig = rig("sp_generated", &files);
        let (cone, text) = PATTERNS[rng.below(PATTERNS.len())];
        let text = (!rng.chance(8)).then_some(text);
        let mut log = format!("seed {seed} round {round}: files {base:?} cone {cone} patterns {text:?}");
        let expected = rng.chance(12);
        rig.both(|d| sparse(d, cone, text));
        if expected {
            rig.config("sparse.expectFilesOutsideOfPatterns", "true");
        }
        // Whether two writes fall into one second decides what Git takes for changed, and would be chance: every file
        // written and the index of each step get times of their own, the same in both copies.
        rig.config("core.checkStat", "minimal");
        let mut clock = 2_000_000_000;
        let date = |file: &Path, seconds: u64| {
            let file = std::fs::File::options().write(true).open(file).unwrap();
            file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds)).unwrap();
        };
        for step in 0..5 {
            for _ in 0..1 + rng.below(4) {
                let name = NAMES[rng.below(NAMES.len())];
                let change = rng.below(7);
                let version = rng.below(4);
                log.push_str(&format!("; change {change}.{version} {name}"));
                clock += 1;
                let put = |d: &Path, name: &str, text: &str| {
                    write(d, name, text);
                    date(&d.join(name), clock);
                };
                rig.both(|d| {
                    let there = d.join(name).is_file();
                    match change {
                        0 | 1 => put(d, name, &format!("one\nchanged {version}\nthree\nfour\n")),
                        2 => put(d, name, "one\ntwo\nthree\n"),
                        3 if there => std::fs::remove_file(d.join(name)).unwrap(),
                        4 => put(d, &format!("{name}.new"), "new\n"),
                        5 => drop(git_try(d, &["update-index", "--skip-worktree", "--", name])),
                        6 => drop(git_try(d, &["update-index", "--no-skip-worktree", "--", name])),
                        _ => {}
                    }
                });
            }
            let mut files = if rng.chance(35) { everything(&rig) } else { Vec::new() };
            if files.is_empty() {
                for _ in 0..1 + rng.below(4) {
                    let name = if rng.chance(30) { FOLDERS[rng.below(8)] } else { NAMES[rng.below(NAMES.len())] };
                    files.push(plain(name));
                }
            }
            let named: Vec<&str> = files.iter().map(|change| change.path.as_str()).collect();
            let action = rng.below(6);
            log.push_str(&format!("; step {step} action {action} {named:?}"));
            let what = log.clone();
            eprintln!("{what}");
            let index_time = (if rng.chance(30) { 1_000_000_000 } else { 4_000_000_000 }) + step as u64;
            rig.both(|d| date(&git_dir(d).join("index"), index_time));
            let before = (index_bytes(&rig.pair.native), worktree_files(&rig.pair.native));
            let (git, native) = match action {
                0..=2 => run_stage(&rig, &files),
                3 => rig.run_unstage(&files),
                4 => {
                    run_commit(&rig, &what, T0 + 5000 + step);
                    (Outcome::Done, Outcome::Done)
                }
                _ => {
                    let edited = everything(&rig)
                        .into_iter()
                        .find(|change| change.worktree_code == 'M' && !change.is_untracked && !change.is_unmerged);
                    let Some(change) = edited else { continue };
                    let kind = DiffKind::Worktree;
                    let lines = crate::lines::changed_lines(&crate::lines::patch_of(&rig.pair.git, &change.path, kind));
                    rig.run_lines(&change.path, kind, &crate::lines::pick_of(&lines, |n| n % 2 == 0))
                }
            };
            if let Outcome::Unsupported(reason) = &native {
                // the one refusal there is: Git would drop entries outside
                assert!(reason.contains("would also stage the deletion"), "{what}: {reason}");
                let after = (index_bytes(&rig.pair.native), worktree_files(&rig.pair.native));
                assert!(before == after, "{what}: a refusal changed something");
                refused += 1;
                break;
            }
            assert_eq!(git, native, "{what}: Git and the engine ended differently");
            with_list += usize::from(matches!(git, Outcome::Git { code: 1, .. }));
            assert_eq!(before.1, worktree_files(&rig.pair.native), "{what}: a working file changed");
            assert_same_entries(&rig, &what);
            assert_same_state(&rig.pair, &what);
            writes += 1;
        }
    }
    eprintln!("{writes} writes compared, {with_list} with Git's list of paths left alone, {refused} refused");
    assert!(only.is_some() || (writes > rounds * 3 && with_list > 10), "{writes} {with_list}");
}
