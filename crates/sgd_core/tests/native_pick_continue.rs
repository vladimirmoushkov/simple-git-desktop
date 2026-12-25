//! Continue in a list of cherry-picks, after a pick that was refused before it began: it is picked now. Git leaves it out
//! without a word (seen with Git 2.56.1, and asserted here), a known difference on purpose. What the person decided about a
//! conflict stays decided. Each row is run after a stop that Git made and after one that the engine made.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, CherryPickOptions, CherryPickResult, Git};
use std::path::{Path, PathBuf};

const LIST: [&str; 3] = ["topic~2", "topic~1", "topic"];

struct Case {
    sandbox: Sandbox,
    number: std::cell::Cell<u32>,
}

/// Git, which may fail: whether it did not.
fn try_git(folder: &Path, args: &[&str]) -> bool {
    common::command().current_dir(folder).args(args).env("GIT_EDITOR", "true").output().unwrap().status.success()
}

fn engine() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native([])
}

impl Case {
    fn new(name: &str) -> Case {
        Case { sandbox: Sandbox::new(name), number: std::cell::Cell::new(0) }
    }

    /// `topic` has three commits, each with a changed and a new file; `main` has a commit of its own, which clashes with
    /// the one of `clash`.
    fn repository(&self, clash: Option<usize>) -> PathBuf {
        self.number.set(self.number.get() + 1);
        let folder = self.sandbox.init(&format!("r{}", self.number.get()));
        for number in 1..=3 {
            self.sandbox.write(&folder, &format!("f{number}"), "old\n");
        }
        self.sandbox.commit(&folder, "base");
        run(&folder, &["switch", "--quiet", "-c", "topic"]);
        for number in 1..=3 {
            self.sandbox.write(&folder, &format!("f{number}"), &format!("new {number}\n"));
            self.sandbox.write(&folder, &format!("n{number}"), &format!("new file {number}\n"));
            self.sandbox.commit(&folder, &format!("c{number}"));
        }
        run(&folder, &["switch", "--quiet", "main"]);
        self.sandbox.write(&folder, "own", "own\n");
        if let Some(number) = clash {
            self.sandbox.write(&folder, &format!("f{number}"), "clash\n");
        }
        self.sandbox.commit(&folder, "own");
        folder
    }
}

/// Picks the list, which stops; by Git or by the engine. What the engine says.
fn stops(folder: &Path, by_git: bool) -> String {
    if by_git {
        assert!(!try_git(folder, &[&["cherry-pick"], &LIST[..]].concat()));
        return String::new();
    }
    let git = engine();
    let ids: Vec<String> = LIST.iter().map(|name| run(folder, &["rev-parse", name]).trim().to_string()).collect();
    let options = CherryPickOptions::default();
    let result = git.cherry_pick(&git.open(folder).unwrap(), &ids, &options, None, &Cancel::new()).unwrap();
    assert!(result.stop.is_some() && result.state.is_some(), "it stops: {}", result.message);
    result.message
}

fn go_on(folder: &Path) -> anyhow::Result<CherryPickResult> {
    let git = engine();
    git.continue_cherry_pick(&git.open(folder)?, None, &Cancel::new())
}

/// The subjects since `base`, oldest first.
fn log(folder: &Path) -> String {
    run(folder, &["log", "--reverse", "--format=%s", "topic~3..main"]).lines().collect::<Vec<_>>().join(" ")
}

fn is_over(folder: &Path) {
    assert!(!folder.join(".git/sequencer").exists() && !folder.join(".git/CHERRY_PICK_HEAD").exists());
    assert_eq!(run(folder, &["status", "--porcelain"]), "");
}

#[test]
fn a_pick_that_was_refused_is_picked_by_continue() {
    let case = Case::new("pick_continue_refused");
    let whole = case.repository(None);
    assert!(try_git(&whole, &[&["cherry-pick"], &LIST[..]].concat()));
    for at in 1..=3 {
        for name in [format!("n{at}"), format!("f{at}")] {
            let blocks = |folder: &Path| std::fs::write(folder.join(&name), "mine\n").unwrap();
            let clears = |folder: &Path| match name.starts_with('n') {
                true => std::fs::remove_file(folder.join(&name)).unwrap(),
                false => drop(run(folder, &["checkout", "--quiet", "--", &name])),
            };
            let theirs = case.repository(None);
            blocks(&theirs);
            stops(&theirs, true);
            clears(&theirs);
            assert!(try_git(&theirs, &["cherry-pick", "--continue"]));
            assert!(!log(&theirs).contains(&format!("c{at}")), "Git leaves it out: {}", log(&theirs));

            // (refused at the first, the engine leaves nothing in progress: there is no list to continue)
            for by_git in [true, false].into_iter().filter(|by_git| *by_git || at > 1) {
                let ours = case.repository(None);
                blocks(&ours);
                stops(&ours, by_git);
                clears(&ours);
                let done = go_on(&ours).unwrap();
                assert!(done.stop.is_none() && done.notices.is_empty(), "{name} {by_git}: {}", done.message);
                assert_eq!(log(&ours), "own c1 c2 c3", "{name}, stopped by Git: {by_git}");
                assert_eq!(run(&ours, &["rev-parse", "HEAD^{tree}"]), run(&whole, &["rev-parse", "HEAD^{tree}"]));
                is_over(&ours);
            }
        }
    }
}

/// The same refusal again, in the same words, and nothing is changed. Skip leaves the commit out.
#[test]
fn a_pick_that_is_refused_again_stays_the_first_of_the_list() {
    let case = Case::new("pick_continue_again");
    for by_git in [true, false] {
        let ours = case.repository(None);
        std::fs::write(ours.join("n2"), "mine\n").unwrap();
        let first = stops(&ours, by_git);
        let state = || {
            let read = |name: &str| std::fs::read(ours.join(".git").join(name)).ok();
            let files = ["HEAD", "index", "sequencer/todo", "sequencer/head", "sequencer/abort-safety", "MERGE_MSG"];
            (files.map(read), log(&ours), run(&ours, &["status", "--porcelain"]))
        };
        let before = state();
        for _ in 0..2 {
            let again = go_on(&ours).unwrap();
            assert!(again.stop.is_some() && again.message.contains("n2"), "{}", again.message);
            assert!(by_git || again.message == first, "{first}\n-- and then --\n{}", again.message);
            assert_eq!(before, state());
        }
        std::fs::remove_file(ours.join("n2")).unwrap();
        let git = engine();
        git.skip_cherry_pick(&git.open(&ours).unwrap(), None, &Cancel::new()).unwrap();
        assert_eq!(log(&ours), "own c1 c3");
        is_over(&ours);
    }
}

/// A reset counts when it is newer than the list as it was last written, in whole seconds.
fn wait_for_the_clock() {
    std::thread::sleep(std::time::Duration::from_millis(2_100));
}

/// As Git goes on, and what was left out is named.
#[test]
fn a_conflict_that_was_reset_is_not_picked_again() {
    let case = Case::new("pick_continue_reset");
    let mut stopped = Vec::new();
    for at in [1, 2] {
        for reset in ["--hard", "--merge"] {
            for by_git in [true, false] {
                let (theirs, ours) = (case.repository(Some(at)), case.repository(Some(at)));
                stops(&theirs, true);
                stops(&ours, by_git);
                stopped.push((at, reset, theirs, ours));
            }
        }
    }
    wait_for_the_clock();
    for (at, reset, theirs, ours) in stopped {
        run(&theirs, &["reset", "--quiet", reset]);
        run(&ours, &["reset", "--quiet", reset]);
        assert!(try_git(&theirs, &["cherry-pick", "--continue"]));
        let done = go_on(&ours).unwrap();
        assert!(done.stop.is_none(), "{}", done.message);
        assert_eq!(log(&ours), log(&theirs));
        assert!(!log(&ours).contains(&format!("c{at}")));
        let id = run(&ours, &["rev-parse", "--short", LIST[at - 1]]);
        let says = format!("{} (c{at}) was not picked again: it was put aside with a reset.", id.trim());
        assert!(done.message.contains(&says) && done.notices.len() == 1, "{}", done.message);
        is_over(&ours);
    }
}

/// The reset that put one conflict aside does not count for the next commit, which was refused after it.
#[test]
fn what_was_put_aside_is_named_also_when_a_later_pick_stops() {
    let case = Case::new("pick_continue_named");
    let ours = case.repository(Some(2));
    stops(&ours, false);
    wait_for_the_clock();
    run(&ours, &["reset", "--quiet", "--hard"]);
    std::fs::write(ours.join("n3"), "mine\n").unwrap();
    let said = match go_on(&ours) {
        Ok(result) => result.message,
        Err(error) => format!("{error:#}"),
    };
    assert!(said.contains("(c2) was not picked again") && said.contains("n3"), "{said}");
    std::fs::remove_file(ours.join("n3")).unwrap();
    let done = go_on(&ours).unwrap();
    assert!(done.notices.is_empty(), "{}", done.message);
    assert_eq!(log(&ours), "own c1 c3");
    is_over(&ours);
}

/// Without a commit nothing tells a refused pick from a conflict that was resolved: as in Git, it is left out.
#[test]
fn without_committing_a_refused_pick_is_left_out_as_in_git() {
    let case = Case::new("pick_continue_no_commit");
    let (theirs, ours) = (case.repository(None), case.repository(None));
    for folder in [&theirs, &ours] {
        std::fs::write(folder.join("n2"), "mine\n").unwrap();
        assert!(!try_git(folder, &[&["cherry-pick", "--no-commit"], &LIST[..]].concat()));
        std::fs::remove_file(folder.join("n2")).unwrap();
        run(folder, &["commit", "--quiet", "-m", "by hand"]);
    }
    assert!(try_git(&theirs, &["cherry-pick", "--continue"]));
    assert!(go_on(&ours).unwrap().stop.is_none());
    assert_eq!(run(&ours, &["status", "--porcelain"]), run(&theirs, &["status", "--porcelain"]));
    assert_eq!(run(&ours, &["write-tree"]), run(&theirs, &["write-tree"]));
}

/// Committed, or picked by hand: it is there, and nothing is said.
#[test]
fn what_the_person_committed_is_not_picked_again() {
    let case = Case::new("pick_continue_by_hand");
    for by_git in [true, false] {
        let ours = case.repository(Some(2));
        stops(&ours, by_git);
        std::fs::write(ours.join("f2"), "resolved\n").unwrap();
        run(&ours, &["add", "."]);
        run(&ours, &["commit", "--quiet", "-m", "by hand"]);
        let done = go_on(&ours).unwrap();
        assert!(done.stop.is_none() && done.notices.is_empty(), "{}", done.message);
        assert_eq!(log(&ours), "own c1 by hand c3");
        is_over(&ours);

        for options in [&["cherry-pick"][..], &["cherry-pick", "-x"]] {
            let ours = case.repository(None);
            std::fs::write(ours.join("n2"), "mine\n").unwrap();
            stops(&ours, by_git);
            std::fs::remove_file(ours.join("n2")).unwrap();
            run(&ours, &[options, &["topic~1"]].concat());
            let done = go_on(&ours).unwrap();
            assert!(done.stop.is_none() && done.notices.is_empty(), "{}", done.message);
            assert_eq!(log(&ours), "own c1 c2 c3");
            is_over(&ours);
        }
    }
}

/// Git leaves the refused commit out here as well.
#[test]
fn a_commit_of_something_else_does_not_stand_for_the_refused_pick() {
    let case = Case::new("pick_continue_other");
    for by_git in [true, false] {
        let ours = case.repository(None);
        std::fs::write(ours.join("n2"), "mine\n").unwrap();
        stops(&ours, by_git);
        std::fs::remove_file(ours.join("n2")).unwrap();
        case.sandbox.write(&ours, "x", "x\n");
        case.sandbox.commit(&ours, "something else");
        assert!(go_on(&ours).unwrap().stop.is_none());
        assert_eq!(log(&ours), "own c1 something else c2 c3");
        is_over(&ours);
    }
}

/// `checkout --force` leaves no trace, and at the first of the list nothing else tells: the conflict comes once more.
#[test]
fn in_doubt_the_conflict_is_shown_again() {
    let case = Case::new("pick_continue_doubt");
    let ours = case.repository(Some(1));
    stops(&ours, true);
    run(&ours, &["checkout", "--quiet", "--force", "HEAD"]);
    let again = go_on(&ours).unwrap();
    assert_eq!(again.conflicted_paths, ["f1"], "{}", again.message);
    let git = engine();
    git.skip_cherry_pick(&git.open(&ours).unwrap(), None, &Cancel::new()).unwrap();
    assert_eq!(log(&ours), "own c2 c3");
    is_over(&ours);
}
