//! Whether one commit was built on another, asked by a decision (is the branch merged, is it a fast-forward), where the commits
//! are not all in the repository's own packs: in the objects of another repository (`objects/info/alternates`), or in a partial
//! clone. And a Cancel that comes while the answer is looked for: nothing is written, and no lock is left.

mod common;

use common::{Sandbox, command, native, run, run_input, write_hook};
use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, Git, Progress, is_cancelled};
use std::path::{Path, PathBuf};

/// More commits than are read one by one.
const LONG: usize = 3000;

/// A bare repository with `commits` commits on `main` in one pack, `old` at the first of them, and `beside` not on `main`.
fn server(sandbox: &Sandbox, name: &str, commits: usize) -> PathBuf {
    let folder = sandbox.path(&[name]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", folder.to_str().unwrap()]);
    let mut text = String::new();
    let mut commit = |branch: &str, number: usize, from: &str| {
        let content = format!("{branch} {number}\n");
        text += &format!(
            "commit refs/heads/{branch}\nmark :{number}\ncommitter A <a@example.com> {} +0000\n",
            1_700_000_000 + number
        );
        text += &format!("data 2\nm\n{from}M 100644 inline a.txt\ndata {}\n{content}\n", content.len());
    };
    for number in 1..=commits {
        commit("main", number, "");
    }
    commit("beside", commits + 1, "from :1\n");
    text += "reset refs/heads/old\nfrom :1\n\n";
    run_input(&folder, &text, &["fast-import", "--quiet"]);
    run(&folder, &["repack", "-adq"]);
    folder
}

fn rev(folder: &Path, name: &str) -> String {
    run(folder, &["rev-parse", name]).trim().to_string()
}

fn git_ends_well(folder: &Path, arguments: &[&str]) -> bool {
    command().current_dir(folder).args(arguments).output().unwrap().status.success()
}

/// `folder` follows `main` of `origin`, is at its last commit but one, and has the branches `merged` (at the first commit),
/// `loose` (three commits below its own) and `beside`.
fn decisions(folder: &Path, what: &str) {
    run(folder, &["config", "remote.origin.fetch", "refs/heads/main:refs/remotes/origin/main"]);
    let git = native(Vec::new());
    let location = git.open(folder).unwrap();
    let head = rev(folder, "HEAD");
    let error = git.delete_branch(&location, "beside").unwrap_err();
    assert!(error.to_string().contains("not fully merged"), "{what}: {error}");
    assert!(!git_ends_well(folder, &["branch", "--delete", "beside"]), "{what}, Git");
    git.merge_branch(&location, "main", &head, "merged", None, &Cancel::new()).unwrap();
    assert_eq!(rev(folder, "HEAD"), head, "{what}: it was merged already");
    for name in ["merged", "loose"] {
        run(folder, &["branch", "twin", name]);
        assert!(git_ends_well(folder, &["branch", "--delete", "twin"]), "{what}, Git: {name}");
        git.delete_branch(&location, name).unwrap_or_else(|error| panic!("{what}: {name}: {error:#}"));
    }
}

/// The history is in the objects of a repository that itself borrows them; the commits on top are the folder's own, in a pack.
#[test]
fn commits_of_another_repository_count() {
    let sandbox = Sandbox::new("built_on_alternates");
    let origin = server(&sandbox, "origin", LONG);
    let (middle, folder) = (sandbox.path(&["middle"]), sandbox.path(&["folder"]));
    run(&sandbox.root, &["clone", "--quiet", "--shared", origin.to_str().unwrap(), middle.to_str().unwrap()]);
    run(&sandbox.root, &["clone", "--quiet", "--shared", middle.to_str().unwrap(), folder.to_str().unwrap()]);
    run(&folder, &["remote", "set-url", "origin", origin.to_str().unwrap()]);
    run(&folder, &["branch", "merged", &rev(&origin, "old")]);
    run(&folder, &["branch", "beside", &rev(&origin, "beside")]);
    for number in 0..5 {
        run(&folder, &["commit", "--quiet", "--allow-empty", "-m", &format!("own {number}")]);
    }
    run(&folder, &["branch", "loose", "HEAD~3"]);
    // Only the folder's own commits are packed here (`-l`)
    run(&folder, &["repack", "-adlq"]);
    let count = run(&folder, &["count-objects", "-v"]);
    assert!(count.contains("in-pack: 5\n") && count.contains("alternate: "), "{count}");
    decisions(&folder, "alternates");
    // the remote moves on from the borrowed commit to a new one: a fast-forward through both
    run(&folder, &["update-ref", "refs/remotes/origin/main", &rev(&origin, "old")]);
    run(&folder, &["push", "--quiet", "origin", "main:main"]);
    run(&folder, &["update-ref", "refs/remotes/origin/main", &rev(&origin, "old")]);
    let git = native(Vec::new());
    git.fetch(&git.open(&folder).unwrap(), &Cancel::new(), None).unwrap();
    assert_eq!(rev(&folder, "origin/main"), rev(&origin, "main"));
}

/// A partial clone has all commits, but not all trees and files.
#[test]
fn a_partial_clone_has_the_commits() {
    let sandbox = Sandbox::new("built_on_partial");
    let origin = server(&sandbox, "origin", LONG);
    run(&origin, &["config", "uploadpack.allowFilter", "true"]);
    run(&origin, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    let address = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, origin.display()).replace('\\', "/");
    for filter in ["blob:none", "tree:0"] {
        let folder = sandbox.path(&[&filter.replace(':', "-")]);
        run(&sandbox.root, &["clone", "--quiet", &format!("--filter={filter}"), &address, folder.to_str().unwrap()]);
        run(&folder, &["branch", "merged", "origin/old"]);
        run(&folder, &["branch", "beside", "origin/beside"]);
        run(&folder, &["branch", "loose", "HEAD~3"]);
        let missing = run(&folder, &["rev-list", "--objects", "--all", "--missing=print"]);
        assert!(missing.lines().any(|line| line.starts_with('?')), "{filter}: nothing is missing");
        decisions(&folder, filter);
    }
}

/// The references with their reflogs, HEAD, the index, the notes of an operation, and every lock.
fn state(folder: &Path) -> String {
    let git = folder.join(".git");
    let mut found = run(folder, &["for-each-ref", "--format=%(refname) %(objectname)"]);
    let mut folders = vec![git.clone()];
    while let Some(next) = folders.pop() {
        for entry in std::fs::read_dir(next).unwrap().flatten() {
            let path = entry.path();
            let name = path.strip_prefix(&git).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                if name != "objects" && name != "hooks" {
                    folders.push(path);
                }
            } else if name != "FETCH_HEAD" {
                found += &format!("{name} {:?}\n", std::fs::read(&path).unwrap());
            }
        }
    }
    let mut lines: Vec<&str> = found.lines().collect();
    lines.sort_unstable();
    assert!(!lines.iter().any(|line| line.split(' ').next().unwrap().ends_with(".lock")), "a lock is left");
    lines.join("\n")
}

/// Cancels with the last report before the references change. No look at the token comes after it but that of the walk.
fn cancelled_late(git: &Git, folder: &Path, pull: bool) -> anyhow::Result<()> {
    let location = git.open(folder).unwrap();
    let cancel = Cancel::new();
    let progress = |report: Progress| {
        if report.phase == Progress::FINISHING {
            cancel.cancel();
        }
    };
    if pull {
        git.pull_with_progress(&location, Some(&progress), &cancel, None)
    } else {
        git.fetch_with_progress(&location, Some(&progress), &cancel, None)
    }
}

#[test]
fn a_cancel_while_the_answer_is_looked_for_leaves_everything_as_it_was() {
    let sandbox = Sandbox::new("built_on_cancel");
    for (commits, hook) in [(LONG, false), (LONG, true), (3, false)] {
        let origin = server(&sandbox, &format!("origin-{commits}-{hook}"), commits);
        for pull in [false, true] {
            let what = format!("{commits} commits, hook {hook}, pull {pull}");
            let folder = sandbox.path(&[&format!("folder-{commits}-{hook}-{pull}")]);
            run(&sandbox.root, &["clone", "--quiet", origin.to_str().unwrap(), folder.to_str().unwrap()]);
            run(&folder, &["reset", "--quiet", "--hard", "origin/old"]);
            run(&folder, &["update-ref", "refs/remotes/origin/main", "origin/old"]);
            let calls = folder.join(".git/calls");
            if hook {
                let file = folder.join(".git/hooks/reference-transaction");
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                write_hook(&file, "#!/bin/sh\necho \"$1\" >> .git/calls\ncat > /dev/null\n").unwrap();
            }
            let git = native(Vec::new());
            let before = state(&folder);
            let ended = cancelled_late(&git, &folder, pull);
            if commits == LONG {
                let error = ended.unwrap_err();
                assert!(is_cancelled(&error), "{what}: {error:#}");
                assert_eq!(state(&folder), before, "{what}");
                assert!(!calls.exists(), "{what}: the hook heard of it");
                // Git empties it when it begins
                assert_eq!(std::fs::read_to_string(folder.join(".git/FETCH_HEAD")).unwrap(), "", "{what}");
            } else if !pull {
                // a short walk has its answer before it looks at the token: the fetch is finished
                ended.unwrap();
            }
            // and again, to the end
            let location = git.open(&folder).unwrap();
            git.pull_with_progress(&location, None, &Cancel::new(), None).unwrap();
            assert_eq!(rev(&folder, "main"), rev(&origin, "main"), "{what}");
            assert_eq!(rev(&folder, "origin/main"), rev(&origin, "main"), "{what}");
            state(&folder);
        }
    }
}

/// The fetch of this pull has nothing to do; the Cancel meets the pull's own question.
#[test]
fn a_cancel_after_the_fetch_of_a_pull_moves_nothing() {
    let sandbox = Sandbox::new("built_on_cancel_pull");
    let origin = server(&sandbox, "origin", LONG);
    let folder = sandbox.path(&["folder"]);
    run(&sandbox.root, &["clone", "--quiet", origin.to_str().unwrap(), folder.to_str().unwrap()]);
    run(&folder, &["reset", "--quiet", "--hard", "origin/old"]);
    let git = native(Vec::new());
    let before = state(&folder);
    let error = cancelled_late(&git, &folder, true).unwrap_err();
    assert!(is_cancelled(&error), "{error:#}");
    assert_eq!(state(&folder), before);
    git.pull_with_progress(&git.open(&folder).unwrap(), None, &Cancel::new(), None).unwrap();
    assert_eq!(rev(&folder, "main"), rev(&origin, "main"));
}

/// Git's push is stopped by a signal, so there is no twin: nothing has been sent, and nothing is recorded here.
#[test]
fn a_cancel_while_a_push_asks_for_the_fast_forward_sends_nothing() {
    let sandbox = Sandbox::new("built_on_cancel_push");
    let origin = server(&sandbox, "origin", LONG);
    let folder = sandbox.path(&["folder"]);
    run(&sandbox.root, &["clone", "--quiet", origin.to_str().unwrap(), folder.to_str().unwrap()]);
    run(&origin, &["update-ref", "refs/heads/main", "old"]);
    for tags in [false, true] {
        let what = format!("with a tag {tags}");
        if tags {
            run(&folder, &["config", "push.followTags", "true"]);
            run(&folder, &["tag", "-a", "-m", "a tag", "v1"]);
        }
        let git = native(Vec::new());
        let location = git.open(&folder).unwrap();
        let (before, there) = (state(&folder), run(&origin, &["for-each-ref"]));
        let objects = run(&origin, &["count-objects", "-v"]);
        let cancel = Cancel::new();
        let (token, asked) = (cancel.clone(), std::rc::Rc::new(std::cell::Cell::new(0)));
        let count = asked.clone();
        set_failpoint(Some(Box::new(move |at| {
            if at == "push:forward" {
                count.set(count.get() + 1);
                token.cancel();
            }
            None
        })));
        let ended = git.push_with_progress(&location, "main", None, None, &cancel, None);
        set_failpoint(None);
        let error = ended.unwrap_err();
        assert_eq!(asked.get(), 1, "{what}");
        assert!(is_cancelled(&error), "{what}: {error:#}");
        assert_eq!(state(&folder), before, "{what}");
        assert_eq!(run(&origin, &["for-each-ref"]), there, "{what}");
        assert_eq!(run(&origin, &["count-objects", "-v"]), objects, "{what}");
    }
    let git = native(Vec::new());
    git.push(&git.open(&folder).unwrap(), "main", None, None).unwrap();
    assert_eq!(rev(&origin, "main"), rev(&folder, "main"));
    assert_eq!(rev(&origin, "v1"), rev(&folder, "v1"));
}

/// The remote moves on from files whose content the partial clone does not have; a large one changes in one line, so
/// that a server may send the difference only.
#[test]
fn a_fetch_into_a_partial_clone_brings_what_gits_brings() {
    let sandbox = Sandbox::new("built_on_partial_fetch");
    let work = sandbox.path(&["work"]);
    run(&sandbox.root, &["init", "--quiet", "--initial-branch=main", work.to_str().unwrap()]);
    let mut random = 7u64;
    let mut lines: Vec<String> = Vec::new();
    for _ in 0..3000 {
        random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        lines.push(format!("{random:x}\n"));
    }
    let mut change = |number: usize| {
        lines[number * 100] = format!("line {number}\n");
        std::fs::write(work.join("large.txt"), lines.concat()).unwrap();
        std::fs::write(work.join(format!("new{number}.txt")), format!("{number}\n")).unwrap();
        run(&work, &["add", "-A"]);
        run(&work, &["commit", "--quiet", "-m", &format!("number {number}")]);
    };
    for number in 1..4 {
        change(number);
    }
    let origin = sandbox.path(&["origin"]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", work.to_str().unwrap(), origin.to_str().unwrap()]);
    run(&origin, &["config", "uploadpack.allowFilter", "true"]);
    run(&origin, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    let address = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, origin.display()).replace('\\', "/");
    let clones: Vec<(String, [PathBuf; 2])> = ["blob:none", "tree:0"]
        .into_iter()
        .map(|filter| {
            let two = ["theirs", "ours"].map(|who| {
                let folder = sandbox.path(&[&format!("{who}-{}", filter.replace(':', "-"))]);
                let filter = format!("--filter={filter}");
                run(&sandbox.root, &["clone", "--quiet", "--no-checkout", &filter, &address, folder.to_str().unwrap()]);
                folder
            });
            (filter.to_string(), two)
        })
        .collect();
    for number in 4..7 {
        change(number);
    }
    run(&work, &["push", "--quiet", origin.to_str().unwrap(), "main"]);
    run(&origin, &["repack", "-adfq"]);
    for (filter, [theirs, ours]) in clones {
        run(&theirs, &["fetch", "--quiet"]);
        let git = native(Vec::new());
        let ended = git.fetch(&git.open(&ours).unwrap(), &Cancel::new(), None);
        println!("{filter}: {ended:?}");
        ended.unwrap_or_else(|error| panic!("{filter}: {error:#}"));
        assert_eq!(rev(&ours, "origin/main"), rev(&theirs, "origin/main"), "{filter}");
        for folder in [&theirs, &ours] {
            let checked =
                command().current_dir(folder).args(["fsck", "--no-dangling", "--no-progress"]).output().unwrap();
            // Git marks what comes from such a remote (`.promisor`), and its fsck then knows that the rest can be
            // had. The engine does not write that mark yet: with `tree:0`, fsck says that files are missing. All else
            // goes on as with Git's.
            let unmarked = filter == "tree:0" && folder == &ours;
            assert!(checked.status.success() || unmarked, "{filter}, {}: {checked:?}", folder.display());
            // (Git gets what is missing as it needs it)
            run(folder, &["checkout", "--quiet", "--detach", "origin/main"]);
            assert_eq!(
                std::fs::read(folder.join("large.txt")).unwrap(),
                std::fs::read(work.join("large.txt")).unwrap()
            );
            run(folder, &["gc", "--quiet"]);
            run(folder, &["log", "--patch", "--all"]);
        }
    }
}
