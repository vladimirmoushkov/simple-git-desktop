//! `check_switch_before_stash` says before a stash of all changes whether the switch after it can go: it refuses what a stash
//! does not take away, and never what it does.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::path::{Path, PathBuf};

fn engine() -> Git {
    common::git_executable(); // the shared test environment is in place first
    common::native(std::iter::empty::<(String, String)>())
}

/// `main` and `side`, which changes `both.txt`, removes `old/a.txt` and `old/b.txt`, has a file `old`, a folder `deep`, and
/// new files. `main` is checked out.
fn repository(sandbox: &Sandbox, name: &str) -> PathBuf {
    let folder = sandbox.init(name);
    for (path, text) in [
        (".gitignore", "*.local\n"),
        ("both.txt", "main\n"),
        ("same.txt", "same\n"),
        ("old/a.txt", "a\n"),
        ("old/b.txt", "b\n"),
        ("deep", "a file\n"),
    ] {
        sandbox.write(&folder, path, text);
    }
    sandbox.commit(&folder, "main");
    run(&folder, &["switch", "--quiet", "-c", "side"]);
    run(&folder, &["rm", "--quiet", "-r", "old", "deep"]);
    for (path, text) in
        [("both.txt", "side\n"), ("old", "a file now\n"), ("deep/down/x.txt", "x\n"), ("new.txt", "side\n")]
    {
        sandbox.write(&folder, path, text);
    }
    sandbox.write(&folder, "my.local", "side\n");
    run(&folder, &["add", "--force", "--all"]);
    run(&folder, &["commit", "--quiet", "-m", "side"]);
    run(&folder, &["switch", "--quiet", "main"]);
    folder
}

fn state(folder: &Path) -> (String, String, String, String) {
    let ask = |arguments: &[&str]| run(folder, arguments);
    (
        ask(&["rev-parse", "--symbolic-full-name", "HEAD"]),
        ask(&["status", "--porcelain", "--ignored", "--untracked-files=all"]),
        ask(&["diff", "HEAD"]),
        ask(&["stash", "list"]),
    )
}

fn check(git: &Git, location: &RepositoryLocation) -> anyhow::Result<bool> {
    git.check_switch_before_stash(location, "side", None, &Cancel::new())
}

type Prepare = fn(&Sandbox, &Path);

/// The answer is the one that the stash and the switch then give, whatever the person has changed.
#[test]
fn the_answer_is_that_of_the_stash_and_the_switch() {
    let cases: [(&str, bool, Prepare); 12] = [
        ("nothing", true, |_, _| ()),
        ("a changed file that side changes", true, |s, f| drop(s.write(f, "both.txt", "mine\n"))),
        ("a staged one", true, |s, f| {
            s.write(f, "both.txt", "mine\n");
            run(f, &["add", "both.txt"]);
        }),
        ("a new file that side has", true, |s, f| drop(s.write(f, "new.txt", "mine\n"))),
        ("a new file in a folder that becomes a file", true, |s, f| drop(s.write(f, "old/mine.txt", "mine\n"))),
        ("a changed file in that folder", true, |s, f| drop(s.write(f, "old/a.txt", "mine\n"))),
        ("a changed file that becomes a folder", true, |s, f| drop(s.write(f, "deep", "mine\n"))),
        ("a deleted file", true, |_, f| std::fs::remove_file(f.join("old/b.txt")).unwrap()),
        ("a renamed file", true, |_, f| drop(run(f, &["mv", "both.txt", "new.txt"]))),
        ("a change of the rules themselves", true, |s, f| drop(s.write(f, ".gitignore", "*.local\n*.tmp\n"))),
        ("an ignored file in the way", false, |s, f| {
            s.write(f, "my.local", "mine\n");
            s.write(f, "same.txt", "mine\n");
        }),
        ("an ignored file in the folder that becomes a file", false, |s, f| {
            s.write(f, "old/x.local", "mine\n");
            s.write(f, "both.txt", "mine\n");
        }),
    ];
    let git = engine();
    for (number, (name, goes, prepare)) in cases.into_iter().enumerate() {
        let sandbox = Sandbox::new(&format!("before_stash_{number}"));
        let folder = repository(&sandbox, "ours");
        prepare(&sandbox, &folder);
        let location = git.open(&folder).unwrap();
        let before = state(&folder);
        let checked = check(&git, &location);
        assert!(before == state(&folder), "{name}: the check changed something");
        assert_eq!(checked.is_ok(), goes, "{name}: {checked:?}");
        git.stash(&location, Some("mine"), true, &Cancel::new()).unwrap();
        let switched = git.switch(&location, "side", None, &Cancel::new());
        assert_eq!(switched.is_ok(), goes, "{name}: {switched:?}");
        if let (Err(checked), Err(switched)) = (checked, switched) {
            assert_eq!(format!("{checked:#}"), format!("{switched:#}"), "{name}");
        }
    }
}

#[test]
fn a_branch_of_another_worktree_is_refused_before_the_stash() {
    let sandbox = Sandbox::new("before_stash_worktree");
    let folder = repository(&sandbox, "ours");
    let other = sandbox.path(&["other"]);
    run(&folder, &["worktree", "add", "--quiet", &other.to_string_lossy(), "side"]);
    sandbox.write(&folder, "same.txt", "mine\n");
    let git = engine();
    let before = state(&folder);
    let error = check(&git, &git.open(&folder).unwrap()).expect_err("in use");
    assert!(format!("{error:#}").contains("side"), "{error:#}");
    assert!(before == state(&folder));
}

/// With a changed file of rules in the stash the others can't be judged: then nothing is refused, and the switch decides.
#[test]
fn with_changed_rules_the_switch_decides() {
    let sandbox = Sandbox::new("before_stash_rules");
    let folder = repository(&sandbox, "ours");
    sandbox.write(&folder, "my.local", "mine\n");
    sandbox.write(&folder, ".gitattributes", "*.txt text\n");
    let git = engine();
    check(&git, &git.open(&folder).unwrap()).unwrap();
}
