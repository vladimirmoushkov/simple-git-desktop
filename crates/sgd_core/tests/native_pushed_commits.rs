//! Whether a commit was pushed: whether its upstream has it (`git merge-base --is-ancestor`), and without an upstream whether any
//! remote-tracking branch has it. Beside Git, for every commit of generated histories with dates out of order, SHA-256 names, a
//! shallow history, a commit-graph of a part, a missing or damaged commit, and a replaced or grafted one.

mod common;
#[path = "common/histories.rs"]
mod histories;

use common::{Sandbox, run};
use histories::{checkout, damage, history};
use sgd_core::{Cancel, Git};
use std::fmt::Write;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

/// Git's answer; None when it ends with an error.
fn theirs(folder: &Path, commit: &str) -> Option<bool> {
    let arguments = ["merge-base", "--is-ancestor", commit, "@{upstream}"];
    let output = common::command().current_dir(folder).args(arguments).output().unwrap();
    match output.status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

fn commits(folder: &Path) -> Vec<String> {
    run(folder, &["rev-list", "main", "origin/up"]).lines().map(str::to_string).collect()
}

/// Asks for each commit; the number that is on the upstream, and that is not.
fn compare(folder: &Path, what: &str) -> (usize, usize) {
    let git = native();
    let location = git.open(folder).unwrap();
    let (mut on, mut off) = (0, 0);
    for commit in commits(folder) {
        let ours = git.is_on_upstream(&location, &commit).unwrap();
        assert_eq!(ours, Some(theirs(folder, &commit).unwrap()), "{what}: {commit}");
        if ours == Some(true) { on += 1 } else { off += 1 }
    }
    (on, off)
}

/// `main` is one commit with a date long after its twelve children on `origin/up`.
fn late(sandbox: &Sandbox) -> (PathBuf, String) {
    let folder = checkout(sandbox, "late", false);
    history(&folder, 1, 3, false);
    let mut text = String::from("reset refs/remotes/origin/up\n\n");
    for mark in 1..=12 {
        let when = if mark == 1 { 2_100_000_000 } else { 1_000_000_000 + mark };
        let from = if mark == 1 { String::new() } else { format!("from :{}\n", mark - 1) };
        write!(
            text,
            "commit refs/remotes/origin/up\nmark :{mark}\ncommitter P <p@example.com> {when} +0000\ndata 2\nm\n\n{from}\n"
        )
        .unwrap();
    }
    text.push_str("reset refs/heads/main\nfrom :1\n\n");
    common::run_input(&folder, &text, &["fast-import", "--quiet", "--force"]);
    let head = run(&folder, &["rev-parse", "HEAD"]).trim().to_string();
    (folder, head)
}

#[test]
fn a_commit_is_on_the_upstream_when_it_is_its_ancestor() {
    let sandbox = Sandbox::new("pushed");
    let (mut on, mut off) = (0, 0);
    for seed in 1..=12 {
        let folder = checkout(&sandbox, &format!("a{seed}"), seed % 4 == 0);
        history(&folder, seed + 300, 120, true);
        if seed % 3 == 0 {
            let old = run(&folder, &["rev-list", "--skip=40", "--max-count=1", "main"]);
            common::run_input(
                &folder,
                &old,
                &["-c", "core.commitGraph=true", "commit-graph", "write", "--stdin-commits"],
            );
            run(&folder, &["config", "core.commitGraph", "true"]);
        }
        let (one, two) = compare(&folder, &format!("history {seed}"));
        on += one;
        off += two;
    }
    assert!(on > 200 && off > 200, "{on} on the upstream, {off} not");
    // Git's list of the commits to push has one here that the upstream has.
    let (folder, head) = late(&sandbox);
    assert_eq!(run(&folder, &["rev-list", "@{upstream}..HEAD"]).trim(), head);
    compare(&folder, "a late date");
}

/// With dates in order the answer is Git's. Where they are out of order a commit that a remote has can count as not published
/// (with Git, too, not always the same one); one that no remote has never counts as published.
#[test]
fn without_an_upstream_a_commit_that_no_remote_has_is_never_published() {
    let sandbox = Sandbox::new("published");
    let (mut only_here, mut wrong) = (0, 0);
    let mut ask = |folder: &Path, commits: &[String], skewed: bool| {
        let git = native();
        let location = git.open(folder).unwrap();
        for commit in commits {
            let nowhere = run(folder, &["for-each-ref", "--contains", commit, "refs/remotes"]).is_empty();
            let pending = git.read_pending_tip(&location, commit, true, &Cancel::new()).unwrap();
            assert!(pending.as_ref().is_none_or(|pending| pending.id == *commit), "{commit}");
            assert!(pending.is_some() || !nowhere, "{commit} is on no remote, {}", folder.display());
            if !skewed {
                let listed = run(folder, &["rev-list", "--max-count=1", commit, "--not", "--remotes"]);
                assert_eq!(pending.is_some(), !listed.is_empty(), "{commit} in {}", folder.display());
                assert_eq!(pending.is_some(), nowhere, "{commit} in {}", folder.display());
            }
            only_here += usize::from(nowhere);
            wrong += usize::from(pending.is_some() != nowhere);
        }
    };
    for seed in 1..=6 {
        let (skewed, folder) = (seed % 2 == 0, checkout(&sandbox, &format!("p{seed}"), seed > 4));
        history(&folder, seed + 300, 120, skewed);
        run(&folder, &["update-ref", "refs/remotes/other/old", "main~10"]);
        run(&folder, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/up"]);
        run(&folder, &["config", "--remove-section", "branch.main"]);
        let all = commits(&folder);
        ask(&folder, &all, skewed);
        run(&folder, &["update-ref", "-d", "refs/remotes/other/old"]);
        run(&folder, &["symbolic-ref", "-d", "refs/remotes/origin/HEAD"]);
        run(&folder, &["update-ref", "-d", "refs/remotes/origin/up"]);
        ask(&folder, &all[..1], skewed);
    }
    let (folder, head) = late(&sandbox);
    ask(&folder, &[head], true);
    println!("{only_here} on no remote; {wrong} on a remote count as not published");
    assert!(only_here > 20, "{only_here}");
}

#[test]
fn in_a_shallow_history_a_commit_is_on_the_upstream_as_git_says() {
    let sandbox = Sandbox::new("pushed_shallow");
    let server = checkout(&sandbox, "server", false);
    history(&server, 5, 600, true);
    run(&server, &["branch", "up", "origin/up"]);
    for depth in ["1", "5", "20"] {
        let clone = sandbox.path(&[&format!("depth{depth}")]);
        let address = format!("file://{}", server.to_str().unwrap().replace('\\', "/"));
        let clone_text = clone.to_str().unwrap();
        run(&sandbox.root, &["clone", "--quiet", "--no-single-branch", "--depth", depth, &address, clone_text]);
        run(&clone, &["config", "branch.main.merge", "refs/heads/up"]);
        assert!(clone.join(".git/shallow").is_file());
        compare(&clone, &format!("depth {depth}"));
    }
}

/// Where a commit on the way cannot be read nothing is claimed: an error where Git has one, and Git's answer everywhere else;
/// except that a commit that was found on the upstream is there, whatever else is damaged.
/// Without an upstream: never "published" for a commit that no remote has.
#[test]
fn a_missing_or_damaged_commit_gives_no_wrong_answer() {
    let sandbox = Sandbox::new("pushed_damaged");
    let (mut unknown, mut known) = (0, 0);
    for how in ["missing", "damaged"] {
        let folder = checkout(&sandbox, how, false);
        history(&folder, 11, 80, true);
        let all = commits(&folder);
        // (far down: some questions are answered above it)
        let list = run(&folder, &["rev-list", "origin/up"]);
        let gone = list.lines().nth(list.lines().count() * 3 / 4).unwrap().to_string();
        // (from the time before the damage)
        let truth: Vec<bool> = all.iter().map(|commit| theirs(&folder, commit).unwrap()).collect();
        damage(&sandbox, &folder, &gone, how == "missing");
        let git = native();
        let location = git.open(&folder).unwrap();
        for (commit, truth) in all.iter().zip(truth).filter(|(commit, _)| **commit != gone) {
            let ours = git.is_on_upstream(&location, commit).ok().map(Option::unwrap);
            // (Git walks on after it has found the commit, into the damage; that it is there is certain all the same)
            if ours != Some(true) {
                assert_eq!(ours, theirs(&folder, commit), "{how}: {commit}");
            }
            assert!(ours.is_none_or(|ours| ours == truth), "{how}: {commit}");
            if ours.is_some() {
                known += 1
            } else {
                unknown += 1
            }
            if let Ok(pending) = git.read_pending_tip(&location, commit, true, &Cancel::new()) {
                assert!(pending.is_some() || truth, "{how}: {commit} is on no remote");
            }
        }
    }
    println!("{known} answers, {unknown} unknown");
    assert!(known > 0 && unknown > 0, "{known} answers, {unknown} unknown");
}

#[test]
fn a_replaced_or_grafted_commit_or_no_upstream_is_no_answer() {
    let sandbox = Sandbox::new("pushed_replaced");
    for how in ["replace", "graft", "no upstream", "upstream gone"] {
        let folder = checkout(&sandbox, &how.replace(' ', "_"), false);
        history(&folder, 11, 60, false);
        let (cut, root) =
            (run(&folder, &["rev-parse", "HEAD~9"]), run(&folder, &["rev-list", "--max-parents=0", "HEAD"]));
        match how {
            "replace" => drop(run(&folder, &["replace", cut.trim(), root.trim()])),
            "graft" => {
                std::fs::create_dir_all(folder.join(".git/info")).unwrap();
                std::fs::write(folder.join(".git/info/grafts"), &cut).unwrap();
            }
            "no upstream" => drop(run(&folder, &["config", "--unset", "branch.main.merge"])),
            _ => drop(run(&folder, &["update-ref", "-d", "refs/remotes/origin/up"])),
        }
        let git = native();
        let answer = git.is_on_upstream(&git.open(&folder).unwrap(), cut.trim());
        match how {
            "replace" | "graft" => assert!(sgd_core::unsupported(&answer.unwrap_err()).is_some(), "{how}"),
            _ => assert_eq!(answer.unwrap(), None, "{how}"),
        }
    }
}
