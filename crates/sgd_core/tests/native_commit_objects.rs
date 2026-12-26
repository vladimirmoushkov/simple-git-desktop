//! A commit looks at the object of each staged file before it writes a tree: one that is missing or no blob refuses the commit.
//! Of many files several threads look at them; the answer is the same. (Git 2.56.1 refuses a missing one too, and commits one of
//! another type, a tree that `git fsck` then reports.)

mod common;

use common::{Sandbox, run};
use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

fn name(number: usize) -> String {
    format!("d{:02}/f{number:04}.txt", number / 40)
}

/// `count` files are staged after a first commit, each a loose object.
fn repository(sandbox: &Sandbox, count: usize) -> PathBuf {
    let folder = sandbox.init("repository");
    run(&folder, &["config", "gc.auto", "0"]);
    sandbox.write(&folder, "first.txt", "first\n");
    sandbox.commit(&folder, "first");
    for number in 0..count {
        sandbox.write(&folder, &name(number), &format!("file {number}\n"));
    }
    run(&folder, &["add", "-A"]);
    folder
}

fn commit(folder: &Path, cancel: &Cancel) -> anyhow::Result<()> {
    common::git_executable(); // the shared test environment is in place first
    let git: Git = common::native([]);
    git.commit(&git.open(folder)?, "made", None, None, cancel).map(drop)
}

/// HEAD, the staged files, and every object that can be read.
fn state(folder: &Path) -> [String; 3] {
    let objects = run(folder, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]);
    [run(folder, &["rev-parse", "HEAD"]), run(folder, &["ls-files", "-s"]), objects]
}

fn no_lock(folder: &Path) {
    for lock in ["HEAD.lock", "index.lock", "refs/heads/main.lock"] {
        assert!(!folder.join(".git").join(lock).exists(), "{lock}");
    }
}

#[test]
fn a_commit_with_an_object_that_is_missing_or_no_blob_is_refused_and_writes_nothing() {
    for count in [5, 900] {
        for at in [0, count / 2, count - 1] {
            for kind in ["missing", "a tree", "a commit"] {
                let sandbox = Sandbox::new("commit_objects");
                let folder = repository(&sandbox, count);
                let id = run(&folder, &["rev-parse", &format!(":{}", name(at))]);
                if kind == "missing" {
                    let (short, rest) = id.trim().split_at(2);
                    std::fs::remove_file(folder.join(".git").join("objects").join(short).join(rest)).unwrap();
                } else {
                    let other = run(&folder, &["rev-parse", if kind == "a tree" { "HEAD^{tree}" } else { "HEAD" }]);
                    let entry = format!("100644,{},{}", other.trim(), name(at));
                    run(&folder, &["update-index", "--cacheinfo", &entry]);
                }
                let before = state(&folder);
                let said = commit(&folder, &Cancel::new()).expect_err(kind);
                assert_eq!(state(&folder), before, "{count} files, {at}, {kind}: {said:#}");
                assert!(format!("{said:#}").contains(&format!("for '{}'", name(at))), "{said:#}");
                no_lock(&folder);
            }
        }
    }
}

/// A file whose object is missing, in a folder whose tree the index does not remember, as after a fast-forward. While the folder
/// is exactly as HEAD has it, its tree is in the store and HEAD's commit names it already: nothing is asked of its files. With
/// any change in it a new tree would name the missing file, and the commit is refused. (Git 2.56.1 makes no tree in any of these
/// cases.)
#[test]
fn a_missing_object_in_a_folder_that_is_as_head_has_it_does_not_stop_the_commit() {
    let cases = [
        ("another folder changed", true),
        ("the folder above changed", true),
        ("a file changed", false),
        ("a mode changed", false),
        ("a file added", false),
        ("a file removed", false),
        ("a file announced", false),
        ("the tree of HEAD missing", false),
    ];
    for (count, (case, goes)) in [5, 900].into_iter().flat_map(|count| cases.map(|case| (count, case))) {
        let what = format!("{count} files, {case}");
        let sandbox = Sandbox::new("commit_objects_as_head");
        let folder = repository(&sandbox, count);
        sandbox.write(&folder, "up/in/lost.txt", "lost\n");
        sandbox.write(&folder, "up/in/other.txt", "other\n");
        sandbox.write(&folder, "up/beside.txt", "beside\n");
        run(&folder, &["add", "-A"]);
        run(&folder, &["commit", "-q", "-m", "second"]);
        let object = |name: &str| {
            let id = run(&folder, &["rev-parse", name]);
            let (short, rest) = id.trim().split_at(2);
            folder.join(".git").join("objects").join(short).join(rest)
        };
        let (blob, tree) = (object("HEAD:up/in/lost.txt"), object("HEAD:up/in"));
        let entry = format!("100644,{},up/in/lost.txt", run(&folder, &["rev-parse", ":up/in/lost.txt"]).trim());
        let stage = |name: &str| {
            sandbox.write(&folder, name, "changed\n");
            run(&folder, &["add", name]);
        };
        stage("first.txt");
        match case {
            "the folder above changed" => stage("up/beside.txt"),
            "a file changed" => stage("up/in/other.txt"),
            "a mode changed" => drop(run(&folder, &["update-index", "--chmod=+x", "up/in/other.txt"])),
            "a file added" => stage("up/in/new.txt"),
            "a file removed" => drop(run(&folder, &["rm", "-q", "--cached", "up/in/other.txt"])),
            "a file announced" => {
                sandbox.write(&folder, "up/in/new.txt", "new\n");
                run(&folder, &["add", "-N", "up/in/new.txt"]);
            }
            _ => {}
        }
        // (an entry that is entered again: Git forgets the tree of its folder)
        run(&folder, &["update-index", "--force-remove", "up/in/lost.txt"]);
        run(&folder, &["update-index", "--add", "--cacheinfo", &entry]);
        std::fs::remove_file(blob).unwrap();
        if case == "the tree of HEAD missing" {
            std::fs::remove_file(tree).unwrap();
        }
        let index = || std::fs::read(folder.join(".git").join("index")).unwrap();
        let (before, head) = (index(), run(&folder, &["rev-parse", "HEAD"]));
        let mut git = std::process::Command::new(common::git_executable());
        let made = git.arg("-C").arg(&folder).arg("write-tree").output().unwrap();
        assert!(!made.status.success(), "{what}: the premise, Git makes a tree");
        let ended = commit(&folder, &Cancel::new());
        assert_eq!(ended.is_ok(), goes, "{what}: {ended:?}");
        if goes {
            let mut changed = vec!["first.txt"];
            changed.extend(case.contains("above").then_some("up/beside.txt"));
            let of_the_commit = run(&folder, &["diff", "--name-only", "HEAD~1", "HEAD"]);
            assert_eq!(of_the_commit.lines().collect::<Vec<_>>(), changed, "{what}");
            assert_eq!(run(&folder, &["diff", "--cached", "--name-only"]), "", "{what}");
        } else {
            let said = format!("{:#}", ended.unwrap_err());
            assert!(said.contains("invalid object"), "{what}: {said}");
            assert_eq!((index(), run(&folder, &["rev-parse", "HEAD"])), (before, head), "{what}");
        }
        no_lock(&folder);
    }
}

#[test]
fn a_cancel_during_the_look_at_the_objects_ends_the_commit_with_nothing_written() {
    let sandbox = Sandbox::new("commit_objects_cancel");
    let folder = repository(&sandbox, 900);
    let before = state(&folder);
    let (cancel, looks) = (Cancel::new(), std::rc::Rc::new(std::cell::Cell::new(0)));
    let (theirs, seen) = (cancel.clone(), looks.clone());
    set_failpoint(Some(Box::new(move |step| {
        seen.set(seen.get() + usize::from(step == "tree:object"));
        if seen.get() == 300 {
            theirs.cancel();
        }
        None
    })));
    let ended = commit(&folder, &cancel);
    set_failpoint(None);
    assert!(sgd_core::is_cancelled(&ended.expect_err("cancelled")));
    assert!((300..900).contains(&looks.get()), "the look went on: {}", looks.get());
    assert_eq!(state(&folder), before);
    no_lock(&folder);

    commit(&folder, &Cancel::new()).unwrap();
    assert_eq!(run(&folder, &["status", "--porcelain"]), "");
    let tree = run(&folder, &["rev-parse", "HEAD^{tree}"]);
    assert_eq!(tree, run(&folder, &["write-tree"]));
    run(&folder, &["fsck", "--strict"]);
}
