//! Decisions that depend on whether one commit was built on another, where a commit between the two is missing or damaged: is a
//! branch merged, is a merge a fast-forward, is a commit on the current branch. Git says which commit it cannot read and changes
//! nothing; so does the engine. Where the hole is not on the way, nothing changes for the person.

mod common;
#[path = "common/histories.rs"]
mod histories;

use common::{Sandbox, command, native, run};
use sgd_core::Cancel;
use std::path::PathBuf;

/// Commits 1 to 8 on `main`; the fourth is taken away or spoiled. `old` is at the second, `late` at the seventh.
/// `server` is a whole copy, the remote `origin`.
struct Hole {
    folder: PathBuf,
    server: PathBuf,
    ids: Vec<String>,
}

impl Hole {
    fn new(sandbox: &Sandbox, name: &str, missing: bool) -> Hole {
        let hole = Hole::whole(sandbox, name);
        histories::damage(sandbox, &hole.folder, &hole.ids[4], missing);
        hole
    }

    /// Before the fourth is taken away.
    fn whole(sandbox: &Sandbox, name: &str) -> Hole {
        let folder = histories::checkout(sandbox, name, false);
        let mut ids = vec![String::new()];
        for number in 1..=8 {
            std::fs::write(folder.join("a.txt"), format!("{number}\n")).unwrap();
            run(&folder, &["add", "a.txt"]);
            run(&folder, &["commit", "--quiet", "-m", &format!("number {number}")]);
            ids.push(run(&folder, &["rev-parse", "HEAD"]).trim().to_string());
        }
        run(&folder, &["branch", "old", &ids[2]]);
        run(&folder, &["branch", "late", &ids[7]]);
        let server = sandbox.path(&[&format!("{name}-server")]);
        let (from, to) = (folder.to_str().unwrap(), server.to_str().unwrap());
        run(&sandbox.root, &["clone", "--quiet", "--bare", "--no-hardlinks", from, to]);
        run(&folder, &["remote", "add", "origin", to]);
        run(&folder, &["update-ref", "--create-reflog", "refs/remotes/origin/main", &ids[8]]);
        run(&folder, &["update-ref", "--create-reflog", "refs/remotes/origin/old", &ids[2]]);
        run(&folder, &["update-ref", "--create-reflog", "refs/remotes/origin/late", &ids[7]]);
        run(&folder, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);
        Hole { folder, server, ids }
    }

    /// What the references, HEAD, the index and the file are.
    fn state(&self) -> String {
        let git = self.folder.join(".git");
        let index = std::fs::read(git.join("index")).unwrap();
        let orig = std::fs::read_to_string(git.join("ORIG_HEAD")).unwrap_or_default();
        let refs = run(&self.folder, &["for-each-ref", "--format=%(refname) %(objectname)"]);
        let log = std::fs::read_to_string(git.join("logs/refs/remotes/origin/main")).unwrap();
        format!("{refs}{orig}{log}{index:?}{:?}", std::fs::read(self.folder.join("a.txt")).unwrap())
    }

    /// Git's exit code and what it says.
    fn git(&self, arguments: &[&str]) -> (Option<i32>, String) {
        let output = command().current_dir(&self.folder).args(arguments).output().unwrap();
        (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned())
    }

    fn names_the_hole(&self, what: &str, error: anyhow::Error) {
        assert!(error.to_string().contains(&self.ids[4]), "{what}: {error}");
    }
}

fn each(name: &str, test: impl Fn(&str, Hole)) {
    let sandbox = Sandbox::new(name);
    for (how, missing) in [("missing", true), ("spoiled", false)] {
        test(how, Hole::new(&sandbox, how, missing));
    }
}

#[test]
fn a_branch_is_not_called_unmerged_when_a_commit_cannot_be_read() {
    each("hole_delete", |how, hole| {
        let git = native(Vec::new());
        let location = git.open(&hole.folder).unwrap();
        let before = hole.state();
        let error = git.delete_branch(&location, "old").unwrap_err();
        assert!(!error.to_string().contains("not fully merged"), "{how}: {error}");
        hole.names_the_hole(how, error);
        assert_eq!(hole.state(), before, "{how}");
        let (code, said) = hole.git(&["branch", "--delete", "old"]);
        assert!(code == Some(128) && said.contains(&hole.ids[4]), "{how}, Git: {code:?} {said}");
        // the hole is not between these two
        git.delete_branch(&location, "late").unwrap();
    });
}

#[test]
fn a_squash_names_the_commit_that_cannot_be_read() {
    each("hole_squash", |how, hole| {
        let git = native(Vec::new());
        let location = git.open(&hole.folder).unwrap();
        let before = hole.state();
        let commits = [hole.ids[2].clone(), hole.ids[1].clone()];
        let error = git.squash_commits(&location, "main", &hole.ids[8], &commits, "one", None).unwrap_err();
        assert!(!error.to_string().contains("from the current branch"), "{how}: {error}");
        hole.names_the_hole(how, error);
        assert_eq!(hole.state(), before, "{how}");
    });
}

/// Git says "Already up to date." for a branch it could not find below HEAD because a commit is missing. The engine says what is
/// missing.
#[test]
fn a_merge_names_the_commit_that_cannot_be_read() {
    each("hole_merge", |how, hole| {
        let git = native(Vec::new());
        let location = git.open(&hole.folder).unwrap();
        let before = hole.state();
        let error = git.merge_branch(&location, "main", &hole.ids[8], "old", None, &Cancel::new()).unwrap_err();
        hole.names_the_hole(how, error);
        assert_eq!(hole.state(), before, "{how}");
        // the other way round: from the second commit to the last, a fast-forward if everything were there
        run(&hole.folder, &["checkout", "--quiet", "old"]);
        let before = hole.state();
        let error = git.merge_branch(&location, "old", &hole.ids[2], "main", None, &Cancel::new()).unwrap_err();
        hole.names_the_hole(how, error);
        assert_eq!(hole.state(), before, "{how}");
        // the hole is not between these two
        run(&hole.folder, &["checkout", "--quiet", "late"]);
        git.merge_branch(&location, "late", &hole.ids[7], "main", None, &Cancel::new()).unwrap();
        assert_eq!(run(&hole.folder, &["rev-parse", "late"]).trim(), hole.ids[8], "{how}");
    });
}

/// The remote's branch went from the second commit to the last. Git moves nothing, also with the usual `+` in the refspec.
#[test]
fn a_fetch_names_the_commit_that_cannot_be_read() {
    each("hole_fetch", |how, hole| {
        run(&hole.folder, &["update-ref", "refs/remotes/origin/main", &hole.ids[2]]);
        let before = hole.state();
        for force in ["+", ""] {
            let what = format!("{how}, refspec with '{force}'");
            let refspec = format!("{force}refs/heads/*:refs/remotes/origin/*");
            run(&hole.folder, &["config", "remote.origin.fetch", &refspec]);
            let (code, said) = hole.git(&["fetch", "--atomic", "origin"]);
            // (128 or 1: the dates of the commits decide which of Git's checks meets the commit first)
            assert!(matches!(code, Some(128 | 1)) && said.contains(&hole.ids[4]), "{what}, Git: {code:?} {said}");
            assert_eq!(hole.state(), before, "{what}, Git");
            let git = native(Vec::new());
            let location = git.open(&hole.folder).unwrap();
            let error = git.fetch(&location, &Cancel::new(), None).map(|_| ()).unwrap_err();
            hole.names_the_hole(&what, error);
            assert_eq!(hole.state(), before, "{what}");
        }
    });
}

/// The commit a reference is at is itself missing or damaged. Git replaces it neither for a branch nor for a tag,
/// with a `+` or without; no other reference moves either.
#[test]
fn a_fetch_replaces_no_reference_whose_commit_cannot_be_read() {
    let sandbox = Sandbox::new("hole_old_value");
    for (missing, hook) in [(true, false), (false, false), (true, true)] {
        for (number, reference) in ["refs/remotes/origin/main", "refs/tags/moved"].iter().enumerate() {
            for force in ["+", ""] {
                let what = format!("missing {missing}, hook {hook}, {reference}, '{force}'");
                let name = format!("old-{missing}-{hook}-{number}-{}", force.len());
                let hole = Hole::whole(&sandbox, &name);
                run(&hole.server, &["update-ref", "refs/tags/moved", &hole.ids[7]]);
                run(&hole.server, &["update-ref", "refs/heads/another", &hole.ids[3]]);
                run(
                    &hole.folder,
                    &["config", "--add", "remote.origin.fetch", &format!("{force}refs/heads/*:refs/remotes/origin/*")],
                );
                run(
                    &hole.folder,
                    &["config", "--add", "remote.origin.fetch", &format!("{force}refs/tags/*:refs/tags/*")],
                );
                run(&hole.folder, &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"]);
                let lost = run(&hole.folder, &["commit-tree", "HEAD^{tree}", "-p", &hole.ids[6], "-m", "lost"]);
                run(&hole.folder, &["update-ref", reference, lost.trim()]);
                if hook {
                    std::fs::create_dir_all(hole.folder.join(".git/hooks")).unwrap();
                    let file = hole.folder.join(".git/hooks/reference-transaction");
                    common::write_hook(file, "#!/bin/sh\ncat > /dev/null\n").unwrap();
                }
                histories::damage(&sandbox, &hole.folder, lost.trim(), missing);
                let before = hole.state();
                let git = native(Vec::new());
                let location = git.open(&hole.folder).unwrap();
                let error = git.fetch(&location, &Cancel::new(), None).unwrap_err().to_string();
                // (one that is there, but damaged, is found where it would be replaced)
                let ours = if missing {
                    format!("bad object {reference}")
                } else {
                    format!("{reference} does not point to a valid object")
                };
                assert!(error.contains(&ours), "{what}: {error}");
                assert_eq!(hole.state(), before, "{what}");
                let (code, said) = hole.git(&["fetch", "--atomic", "origin"]);
                // (Git names the reference, or the damaged commit)
                let named = said.contains(reference) || said.contains(lost.trim());
                assert!(code == Some(1) && named, "{what}, Git: {code:?} {said}");
                assert_eq!(hole.state(), before, "{what}, Git");
            }
        }
    }
}

/// A reference the fetch does not touch: where its commit is missing, nothing is fetched, as with Git. Where it is there, but
/// damaged, the engine fetches and leaves the reference as it is; Git refuses that fetch, too (a known difference).
#[test]
fn a_missing_commit_of_a_reference_elsewhere_stops_a_fetch_and_a_damaged_one_does_not() {
    let sandbox = Sandbox::new("hole_elsewhere");
    for missing in [true, false] {
        for reference in ["refs/heads/lost", "refs/stash"] {
            let what = format!("missing {missing}, {reference}");
            let hole = Hole::whole(&sandbox, &what.replace(['/', ' ', ','], "-"));
            run(&hole.folder, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
            run(&hole.server, &["update-ref", "refs/heads/another", &hole.ids[3]]);
            let lost = run(&hole.folder, &["commit-tree", "HEAD^{tree}", "-p", &hole.ids[6], "-m", "lost"]);
            run(&hole.folder, &["update-ref", "--create-reflog", reference, lost.trim()]);
            histories::damage(&sandbox, &hole.folder, lost.trim(), missing);
            let before = hole.state();
            let (code, said) = hole.git(&["fetch", "origin"]);
            assert_eq!(code, Some(1), "{what}, Git: {said}");
            assert_eq!(hole.state(), before, "{what}, Git");
            let git = native(Vec::new());
            let ended = git.fetch(&git.open(&hole.folder).unwrap(), &Cancel::new(), None);
            if missing {
                let error = ended.expect_err(&what).to_string();
                assert!(error.contains(&format!("bad object {reference}")), "{what}: {error}");
                assert_eq!(hole.state(), before, "{what}");
                continue;
            }
            ended.unwrap();
            let file = |name: &str| std::fs::read_to_string(hole.folder.join(".git").join(name)).unwrap();
            assert_eq!(file("refs/remotes/origin/another").trim(), hole.ids[3], "{what}");
            assert_eq!(file(reference).trim(), lost.trim(), "{what}");
        }
    }
}

#[test]
fn a_pull_names_the_commit_that_cannot_be_read() {
    each("hole_pull", |how, hole| {
        run(&hole.folder, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
        let git = native(Vec::new());
        let location = git.open(&hole.folder).unwrap();
        // a fast-forward, and nothing to do, if everything were there
        for (branch, follows) in [("old", "main"), ("main", "old")] {
            let what = format!("{how}, {branch} follows {follows}");
            run(&hole.folder, &["checkout", "--quiet", branch]);
            run(&hole.folder, &["config", &format!("branch.{branch}.remote"), "origin"]);
            run(&hole.folder, &["config", &format!("branch.{branch}.merge"), &format!("refs/heads/{follows}")]);
            let before = hole.state();
            let error = git.pull_with_progress(&location, None, &Cancel::new(), None).map(|_| ()).unwrap_err();
            hole.names_the_hole(&what, error);
            assert_eq!(hole.state(), before, "{what}");
        }
    });
}

#[test]
fn a_push_names_the_commit_that_cannot_be_read() {
    each("hole_push", |how, hole| {
        run(&hole.server, &["update-ref", "refs/heads/main", &hole.ids[2]]);
        let (code, said) = hole.git(&["push", "origin", "main"]);
        assert!(code != Some(0) && said.contains(&hole.ids[4]), "{how}, Git: {code:?} {said}");
        let before = hole.state();
        let git = native(Vec::new());
        let location = git.open(&hole.folder).unwrap();
        let error = git.push(&location, "main", Some("origin"), None).unwrap_err();
        assert!(!error.to_string().contains("non-fast-forward"), "{how}: {error}");
        hole.names_the_hole(how, error);
        assert_eq!(hole.state(), before, "{how}");
        assert_eq!(run(&hole.server, &["rev-parse", "main"]).trim(), hole.ids[2], "{how}");
    });
}
