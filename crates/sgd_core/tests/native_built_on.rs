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

/// `work`, and `origin`, a bare copy of it that gives partial clones. A large file changes in one line with every commit, so
/// that a server may send the difference only.
struct Moving {
    sandbox: Sandbox,
    work: PathBuf,
    origin: PathBuf,
    address: String,
    lines: Vec<String>,
}

impl Moving {
    fn new(name: &str) -> Moving {
        let sandbox = Sandbox::new(name);
        let work = sandbox.path(&["work"]);
        run(&sandbox.root, &["init", "--quiet", "--initial-branch=main", work.to_str().unwrap()]);
        let mut random = 7u64;
        let mut lines: Vec<String> = Vec::new();
        for _ in 0..3000 {
            random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            lines.push(format!("{random:x}\n"));
        }
        let origin = sandbox.path(&["origin"]);
        let address = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, origin.display());
        let mut moving = Moving { sandbox, work, origin, address: address.replace('\\', "/"), lines };
        moving.commit(1..4);
        let (work, origin) = (moving.work.to_str().unwrap(), moving.origin.to_str().unwrap());
        run(&moving.sandbox.root, &["clone", "--quiet", "--bare", work, origin]);
        run(&moving.origin, &["config", "uploadpack.allowFilter", "true"]);
        run(&moving.origin, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        moving
    }

    fn commit(&mut self, numbers: std::ops::Range<usize>) {
        for number in numbers {
            self.lines[number * 100] = format!("line {number}\n");
            std::fs::write(self.work.join("large.txt"), self.lines.concat()).unwrap();
            std::fs::write(self.work.join(format!("new{number}.txt")), format!("{number}\n")).unwrap();
            run(&self.work, &["add", "-A"]);
            run(&self.work, &["commit", "--quiet", "-m", &format!("number {number}")]);
        }
    }

    /// The remote gets the commits, in one pack.
    fn push(&mut self, numbers: std::ops::Range<usize>) {
        self.commit(numbers);
        run(&self.work, &["push", "--quiet", self.origin.to_str().unwrap(), "main"]);
        run(&self.origin, &["repack", "-adfq"]);
    }

    fn clone(&self, name: &str, filter: &str) -> PathBuf {
        let folder = self.sandbox.path(&[name]);
        let filter = format!("--filter={filter}");
        let to = folder.to_str().unwrap();
        run(&self.sandbox.root, &["clone", "--quiet", "--no-checkout", &filter, &self.address, to]);
        folder
    }
}

/// The names of the packs, without an ending, that have a file with this one.
fn packs(folder: &Path, ending: &str) -> std::collections::BTreeSet<String> {
    std::fs::read_dir(folder.join(".git/objects/pack"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|its| its == ending))
        .map(|entry| entry.path().file_stem().unwrap().to_str().unwrap().to_string())
        .collect()
}

fn fetch(folder: &Path) -> anyhow::Result<()> {
    let git = native(Vec::new());
    git.fetch(&git.open(folder)?, &Cancel::new(), None).map(|_| ())
}

fn fsck(folder: &Path) -> std::process::Output {
    command().current_dir(folder).args(["fsck", "--no-dangling", "--no-progress"]).output().unwrap()
}

/// The remote moves on from files, and folders, that the partial clone does not have. What Git does with the clone
/// afterwards goes on as after its own fetch.
#[test]
fn a_fetch_into_a_partial_clone_brings_what_gits_brings() {
    let mut moving = Moving::new("built_on_partial_fetch");
    let clones = ["blob:none", "tree:0"]
        .map(|filter| (filter, ["theirs", "ours"].map(|who| moving.clone(&format!("{who}-{}", &filter[..4]), filter))));
    moving.push(4..7);
    for (filter, [theirs, ours]) in &clones {
        run(theirs, &["fetch", "--quiet"]);
        fetch(ours).unwrap_or_else(|error| panic!("{filter}: {error:#}"));
        assert_eq!(rev(ours, "origin/main"), rev(theirs, "origin/main"), "{filter}");
        for folder in [theirs, ours] {
            assert_eq!(packs(folder, "promisor"), packs(folder, "pack"), "{filter}, {}", folder.display());
            assert_eq!(packs(folder, "idx"), packs(folder, "pack"), "{filter}, {}", folder.display());
            let checked = fsck(folder);
            assert!(checked.status.success(), "{filter}, {}: {checked:?}", folder.display());
        }
    }
    moving.push(7..9);
    for (filter, folders) in &clones {
        for folder in folders {
            for step in [
                &["gc", "--quiet"][..],
                &["fetch", "--quiet"],
                &["repack", "-a", "-d", "--quiet"],
                // (Git gets what is missing as it needs it)
                &["checkout", "--quiet", "--detach", "origin/main"],
                &["log", "--patch", "--all"],
                &["gc", "--quiet", "--prune=now"],
            ] {
                run(folder, step);
                let checked = fsck(folder);
                assert!(checked.status.success(), "{filter}, {}, {step:?}: {checked:?}", folder.display());
            }
            assert_eq!(rev(folder, "origin/main"), rev(&moving.work, "main"), "{filter}");
            assert_eq!(
                std::fs::read(folder.join("large.txt")).unwrap(),
                std::fs::read(moving.work.join("large.txt")).unwrap()
            );
        }
    }
}

/// Which packs get Git's mark: those from a remote that a partial clone gets its missing objects from, by any of the
/// settings that say so to Git; none from another remote, and none in a whole clone.
#[test]
fn a_pack_is_marked_when_its_remote_has_what_is_missing() {
    const PROMISOR: &str = "remote.origin.promisor";
    const FILTER: &str = "remote.origin.partialCloneFilter";
    let mut moving = Moving::new("built_on_promisor");
    // The settings, and whether Git itself marks the pack then. (It marks what it asked for with a filter. The engine
    // asks for whole objects, and without the mark what a tree needs from before would be called missing.)
    type Case<'a> = (&'a str, Vec<Vec<&'a str>>, bool, Option<bool>);
    let cases: [Case<'_>; 8] = [
        ("as cloned", vec![], true, Some(true)),
        ("not a promisor, but a filter", vec![vec![PROMISOR, "false"]], true, Some(true)),
        ("a filter alone", vec![vec!["--unset", PROMISOR]], true, Some(true)),
        ("no filter", vec![vec!["--unset", FILTER]], true, None),
        (
            "extensions.partialClone",
            vec![vec!["--unset", FILTER], vec!["--unset", PROMISOR], vec!["extensions.partialClone", "origin"]],
            true,
            None,
        ),
        ("another remote", vec![vec!["branch.main.remote", "second"]], false, None),
        ("a pull", vec![], true, Some(true)),
        ("a whole clone", vec![vec!["--unset", FILTER], vec!["--unset", PROMISOR]], false, Some(false)),
    ];
    let folders: Vec<[PathBuf; 2]> = (0..cases.len())
        .map(|number| {
            let filter = if cases[number].0 == "a whole clone" { "blob:limit=1g" } else { "blob:none" };
            ["theirs", "ours"].map(|who| moving.clone(&format!("{who}{number}"), filter))
        })
        .collect();
    let bare_of_folders = moving.clone("without-folders", "tree:0");
    let second = moving.sandbox.path(&["second"]);
    moving.push(4..7);
    run(&moving.sandbox.root, &["clone", "--quiet", "--bare", &moving.address, second.to_str().unwrap()]);
    for ((what, settings, marked, by_git), [theirs, ours]) in cases.iter().zip(&folders) {
        for folder in [theirs, ours] {
            run(folder, &["remote", "add", "second", second.to_str().unwrap()]);
            // (0: this version of the format has the extension without saying so)
            run(folder, &["config", "core.repositoryFormatVersion", "0"]);
            for setting in settings {
                run(folder, &[&["config"], &setting[..]].concat());
            }
            if *what == "a pull" {
                run(folder, &["reset", "--quiet", "--hard"]);
            }
        }
        let new = |folder: &Path, before: &std::collections::BTreeSet<String>| {
            let now = packs(folder, "pack");
            let new: Vec<_> = now.difference(before).cloned().collect();
            let marks = packs(folder, "promisor");
            (new.len(), new.iter().filter(|pack| marks.contains(*pack)).count())
        };
        let before = packs(ours, "pack");
        let git = native(Vec::new());
        let location = git.open(ours).unwrap();
        if *what == "a pull" {
            git.pull_with_progress(&location, None, &Cancel::new(), None).unwrap();
        } else {
            git.fetch(&location, &Cancel::new(), None).unwrap();
        }
        assert_eq!(new(ours, &before), (1, usize::from(*marked)), "{what}");
        if let Some(by_git) = by_git {
            let before = packs(theirs, "pack");
            let command = if *what == "a pull" { "pull" } else { "fetch" };
            run(theirs, &["-c", "fetch.unpackLimit=1", command, "--quiet"]);
            let (all, marks) = new(theirs, &before);
            assert_eq!((all > 0, marks), (true, if *by_git { all } else { 0 }), "{what}, Git");
        }
        run(ours, &["gc", "--quiet"]);
        let checked = fsck(ours);
        assert!(checked.status.success(), "{what}: {checked:?}");
    }
    // Without folders, from a remote that is no promisor: Git gets the folders it needs from the promisor meanwhile. The engine
    // gets nothing on its own, so fsck names what is missing until Git has packed anew (a known difference).
    run(&bare_of_folders, &["remote", "add", "second", second.to_str().unwrap()]);
    run(&bare_of_folders, &["config", "branch.main.remote", "second"]);
    let before = packs(&bare_of_folders, "promisor");
    fetch(&bare_of_folders).unwrap();
    assert_eq!(packs(&bare_of_folders, "promisor"), before);
    assert!(!fsck(&bare_of_folders).status.success(), "the known difference is gone: say so in ARCHITECTURE");
    run(&bare_of_folders, &["gc", "--quiet"]);
    assert!(fsck(&bare_of_folders).status.success());
    run(&bare_of_folders, &["checkout", "--quiet", "--detach", "second/main"]);
    run(&bare_of_folders, &["log", "--patch", "--all"]);
    assert!(fsck(&bare_of_folders).status.success());
    // the extension said as version 1 says it: libgit2 does not know it, and nothing is read or fetched
    let [_, ours] = &folders[4];
    run(ours, &["config", "core.repositoryFormatVersion", "1"]);
    let error = fetch(ours).unwrap_err().to_string();
    assert!(error.contains("extensions.partialclone"), "{error}");
    run(ours, &["config", "core.repositoryFormatVersion", "0"]);
    let [_, ours] = &folders[0];
    run(ours, &["config", PROMISOR, "maybe"]);
    let before = rev(ours, "origin/main");
    moving.push(7..8);
    let error = fetch(ours).unwrap_err().to_string();
    assert!(error.contains(PROMISOR), "{error}");
    assert_eq!(rev(ours, "origin/main"), before);
    assert_ne!(command().current_dir(ours).args(["fetch", "--quiet"]).output().unwrap().status.code(), Some(0));
}

/// Whoever finds the index of a pack finds the mark too, and a pack that could not be stored leaves none.
#[test]
fn the_mark_of_a_pack_is_there_before_its_index() {
    let mut moving = Moving::new("built_on_mark_first");
    let clones: Vec<PathBuf> = (0..12).map(|number| moving.clone(&format!("ours{number}"), "tree:0")).collect();
    moving.push(4..7);
    let mut name = None;
    for folder in &clones[1..] {
        let (before, done) = (packs(folder, "idx"), std::sync::atomic::AtomicBool::new(false));
        std::thread::scope(|scope| {
            let watcher = scope.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    // (the marks are listed after the indexes: one that is missing then was missing before)
                    let new: Vec<_> = packs(folder, "idx").difference(&before).cloned().collect();
                    let marks = packs(folder, "promisor");
                    assert!(new.iter().all(|pack| marks.contains(pack)), "{new:?}, {marks:?}");
                }
            });
            let ended = fetch(folder);
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            watcher.join().unwrap();
            ended.unwrap();
        });
        let new: Vec<_> = packs(folder, "pack").difference(&before).cloned().collect();
        assert_eq!(new.len(), 1, "{new:?}");
        name = new.into_iter().next();
    }
    // the same pack, and a folder where its index would go
    let (folder, name) = (&clones[0], name.unwrap());
    let place = folder.join(".git/objects/pack").join(format!("{name}.idx"));
    std::fs::create_dir_all(place.join("in the way")).unwrap();
    let before = (rev(folder, "origin/main"), packs(folder, "promisor"), packs(folder, "pack"));
    fetch(folder).unwrap_err();
    assert_eq!((rev(folder, "origin/main"), packs(folder, "promisor"), packs(folder, "pack")), before);
    std::fs::remove_dir_all(&place).unwrap();
    fetch(folder).unwrap();
    assert!(packs(folder, "promisor").contains(&name));
}
