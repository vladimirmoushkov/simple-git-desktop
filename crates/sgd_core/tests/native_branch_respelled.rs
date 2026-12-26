//! `Topic` renamed to `topic` where the disk has one file for both names (Windows, macOS; on Linux in a folder that ignores
//! capitals): the commit, the reflog, the settings and every HEAD go along, a kill at any step leaves a name with the commit, and
//! another branch of the new name is never touched. Git 2.56.1 does it only for a packed branch without a file.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::{interrupted_rename, rename_branch, set_failpoint};
use sgd_core::*;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use support::*;

#[test]
fn where_capitals_do_not_count() {
    common::again_where_capitals_do_not_count(&[]);
}

/// Whether these tests can say anything on this disk.
fn one_file(what: &str) -> bool {
    let sb = Sandbox::new("respelled_probe");
    std::fs::write(sb.path("a"), "").unwrap();
    let is_one = sb.path("A").exists();
    if !is_one {
        common::not_run(&format!("{what}: this disk has two files for two names"));
    }
    is_one
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kept {
    Loose,
    Packed,
    Both,
}

/// `old` one commit ahead of `main`, with a reflog and settings; checked out here and/or in a second worktree.
fn make(sb: &Sandbox, old: &str, kept: Kept, here: bool, there: bool) -> PathBuf {
    let dir = sb.path("repo");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
    git_dated_ok(&dir, T0, &["commit", "-q", "--allow-empty", "-m", "one"]);
    git_dated_ok(&dir, T0 + 1, &["switch", "-q", "-c", old]);
    git_dated_ok(&dir, T0 + 2, &["commit", "-q", "--allow-empty", "-m", "two"]);
    git_ok(&dir, &["config", &format!("branch.{old}.note"), "kept"]);
    if kept != Kept::Loose {
        git_ok(&dir, &["pack-refs", "--all"]);
    }
    if kept == Kept::Both {
        git_dated_ok(&dir, T0 + 3, &["commit", "-q", "--allow-empty", "-m", "three"]);
    }
    if !here {
        git_dated_ok(&dir, T0 + 4, &["switch", "-q", "main"]);
        if there {
            git_dated_ok(&dir, T0 + 5, &["worktree", "add", "-q", sb.path("second").to_str().unwrap(), old]);
        }
    }
    dir
}

fn branches(dir: &Path) -> Vec<String> {
    let text = git_ok(dir, &["for-each-ref", "--format=%(refname:lstrip=2) %(objectname)", "refs/heads"]);
    text.lines().map(str::to_string).collect()
}

fn heads(dir: &Path) -> Vec<String> {
    let text = git_ok(dir, &["worktree", "list", "--porcelain"]);
    text.lines().filter(|line| line.starts_with("branch ") || line.starts_with("HEAD ")).map(str::to_string).collect()
}

fn read_or_none(path: PathBuf) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|_| "none".into())
}

/// All that a rename changes, as Git reads it. (Whether the new name is packed is not part of it.)
fn state(dir: &Path, branch: &str) -> String {
    let own = dir.join(".git");
    [
        branches(dir).join("\n"),
        heads(dir).join("\n"),
        read_or_none(own.join("logs/refs/heads").join(branch)),
        read_or_none(own.join("logs/HEAD")),
        read_or_none(own.join("worktrees/second/logs/HEAD")),
        read_or_none(own.join("config")),
    ]
    .join("\n--\n")
}

/// Everything in the Git folder but objects, for "nothing was changed".
fn whole(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let mut folders = vec![dir.join(".git")];
    while let Some(folder) = folders.pop() {
        for path in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
            if path.ends_with("objects") {
                continue;
            }
            if path.is_dir() {
                folders.push(path)
            } else {
                found.push((path.display().to_string(), std::fs::read(&path).unwrap()))
            }
        }
    }
    found.sort();
    found
}

fn rename(dir: &Path, old: &str, new: &str) -> anyhow::Result<()> {
    rename_branch(&native_dated(T0 + 100), &location(dir), old, new, &Cancel::new())
}

fn no_locks(dir: &Path) {
    let locks: Vec<String> = whole(dir).into_iter().map(|file| file.0).filter(|name| name.ends_with(".lock")).collect();
    assert!(locks.is_empty(), "{locks:?}");
}

/// Loose, packed and both; on it, not on it, in a second worktree: everything is as Git leaves it for the packed one, and the
/// branch goes along for the others, which Git refuses.
#[test]
fn the_branch_goes_to_the_other_spelling_with_all_that_is_its_own() {
    if !one_file("a rename to other capitals") {
        return;
    }
    for (old, new) in [("Topic", "topic"), ("topic", "Topic"), ("Feature/x", "feature/x"), ("a/Bc/d", "a/bC/D")] {
        for kept in [Kept::Loose, Kept::Packed, Kept::Both] {
            for (here, there) in [(true, false), (false, false), (false, true)] {
                let what = format!("{old} to {new}, {kept:?}, here {here}, second worktree {there}");
                let sb = Sandbox::new("respelled");
                let dir = make(&sb, old, kept, here, there);
                let tip = git_ok(&dir, &["rev-parse", &format!("refs/heads/{old}")]);
                rename(&dir, old, new).unwrap_or_else(|error| panic!("{what}: {error:#}"));
                no_locks(&dir);
                // Git does the packed one, and refuses where the branch has a file
                let twin = Sandbox::new("respelled_twin");
                let git = make(&twin, old, kept, here, there);
                let by_way = |from: &str, to: &str| git_dated_ok(&git, T0 + 100, &["branch", "-m", from, to]);
                let is_packed_only = kept == Kept::Packed;
                if is_packed_only {
                    by_way(old, new);
                    let ours = state(&dir, new).replace(sb.path("").to_str().unwrap(), "");
                    let theirs = state(&git, new).replace(twin.path("").to_str().unwrap(), "");
                    assert_eq!(ours, theirs, "{what}");
                } else {
                    let refused = git_dated_try(&git, T0 + 100, &["branch", "-m", old, new]);
                    assert!(!refused.ok() && refused.text().contains("already exists"), "{what}: {}", refused.text());
                }
                let listed = branches(&dir);
                assert!(listed.contains(&format!("{new} {}", tip.trim())) && listed.len() == 2, "{what}: {listed:?}");
                let log = read_or_none(dir.join(".git/logs/refs/heads").join(new));
                assert!(
                    log.ends_with(&format!("\tBranch: renamed refs/heads/{old} to refs/heads/{new}\n")),
                    "{what}: {log}"
                );
                assert!(log.contains("\tcommit: two\n"), "{what}: {log}");
                assert_eq!(git_ok(&dir, &["config", &format!("branch.{new}.note")]).trim(), "kept", "{what}");
                let at = if here { dir.clone() } else { sb.path("second") };
                if here || there {
                    assert_eq!(git_ok(&at, &["symbolic-ref", "HEAD"]).trim(), format!("refs/heads/{new}"), "{what}");
                } else {
                    git_ok(&dir, &["switch", "-q", new]);
                }
                // the next commit, by Git: still one branch, in the new spelling
                let at = if here || there { at } else { dir.clone() };
                git_dated_ok(&at, T0 + 200, &["commit", "-q", "--allow-empty", "-m", "after"]);
                let listed: Vec<String> = branches(&dir).iter().map(|l| l.split(' ').next().unwrap().into()).collect();
                let mut wanted = vec![new.to_string(), "main".to_string()];
                wanted.sort();
                assert_eq!(listed, wanted, "{what}: after the next commit");
                git_ok(&dir, &["fsck", "--no-progress"]);
            }
        }
    }
}

/// Another branch that has the new name (in `packed-refs`, the only place where both can be), and a folder that other branches
/// are in: refused, with every file as it was.
#[test]
fn a_real_other_branch_and_a_shared_folder_are_refused() {
    if !one_file("a rename to the name of another branch") {
        return;
    }
    for kept in [Kept::Loose, Kept::Packed] {
        let sb = Sandbox::new("respelled_other");
        let dir = make(&sb, "Topic", kept, true, false);
        let main = git_ok(&dir, &["rev-parse", "main"]);
        let packed = dir.join(".git/packed-refs");
        let mut text = std::fs::read_to_string(&packed)
            .unwrap_or_else(|_| "# pack-refs with: peeled fully-peeled sorted \n".to_string());
        text += &format!("{} refs/heads/topic\n", main.trim());
        std::fs::write(&packed, text).unwrap();
        let before = whole(&dir);
        let error = format!("{:#}", rename(&dir, "Topic", "topic").unwrap_err());
        assert!(error.contains("a branch named 'topic' already exists"), "{kept:?}: {error}");
        assert_eq!(whole(&dir), before, "{kept:?}");
    }
    for pack in [false, true] {
        let sb = Sandbox::new("respelled_folder");
        let dir = make(&sb, "Feature/x", Kept::Loose, true, false);
        git_ok(&dir, &["branch", "Feature/y"]);
        if pack {
            git_ok(&dir, &["pack-refs", "--all"]);
        }
        let before = whole(&dir);
        let error = format!("{:#}", rename(&dir, "Feature/x", "feature/x").unwrap_err());
        assert!(error.contains("'Feature/y'") && error.contains("one folder for both"), "packed {pack}: {error}");
        assert_eq!(whole(&dir), before, "packed {pack}");
        // the last part has its own file, so a neighbour is no hindrance
        rename(&dir, "Feature/x", "Feature/X").unwrap();
        let listed: Vec<String> = branches(&dir).iter().map(|l| l.split(' ').next().unwrap().into()).collect();
        assert_eq!(listed, ["Feature/X", "Feature/y", "main"]);
    }
}

/// Dies or fails at every step. The commit always has a name, each HEAD has a branch, and deleting one of two names leaves the
/// other.
#[test]
fn a_rename_that_stops_at_any_step_leaves_the_branch() {
    if !one_file("a rename to other capitals that stops") {
        return;
    }
    for kept in [Kept::Loose, Kept::Packed, Kept::Both] {
        for (here, there) in [(true, false), (false, true)] {
            for step in
                ["respell:both", "rename:config", "respell:file", "rename:install-log", "rename:head", "respell:old"]
            {
                for dies in [true, false] {
                    for deleted in ["Topic", "topic"] {
                        let what = format!("{kept:?}, here {here}, {step}, dies {dies}");
                        let sb = Sandbox::new("respelled_stops");
                        let dir = make(&sb, "Topic", kept, here, there);
                        let tip = git_ok(&dir, &["rev-parse", "refs/heads/Topic"]).trim().to_string();
                        let before = state(&dir, "Topic");
                        let hits = std::rc::Rc::new(std::cell::Cell::new(0));
                        let seen = hits.clone();
                        set_failpoint(Some(Box::new(move |at| {
                            (at == step).then(|| {
                                seen.set(seen.get() + 1);
                                dies
                            })
                        })));
                        let outcome = catch_unwind(AssertUnwindSafe(|| rename(&dir, "Topic", "topic")));
                        set_failpoint(None);
                        assert!(hits.get() > 0, "{what}: the step is not there");
                        assert_eq!(outcome.is_err(), dies, "{what}");
                        let said = outcome.ok().map(|done| format!("{:#}", done.unwrap_err())).unwrap_or_default();
                        no_locks(&dir);
                        if said.contains("Nothing was changed") {
                            assert_eq!(state(&dir, "Topic"), before, "{what}: {said}");
                        }
                        assert!(interrupted_rename(&location(&dir)).unwrap().is_none(), "{what}");
                        let names: Vec<String> = branches(&dir)
                            .iter()
                            .filter_map(|line| line.strip_suffix(&format!(" {tip}")).map(str::to_string))
                            .collect();
                        assert!(
                            !names.is_empty() && names.iter().all(|name| name == "Topic" || name == "topic"),
                            "{what}: {names:?} {said}"
                        );
                        let at = if here { dir.clone() } else { sb.path("second") };
                        assert_eq!(git_ok(&at, &["rev-parse", "HEAD"]).trim(), tip, "{what}: {said}");
                        println!("{what}: {names:?} {said}");
                        if names.len() == 2 {
                            // (nobody is on it any more)
                            git_ok(&at, &["switch", "-q", "--detach"]);
                            git_ok(&dir, &["branch", "-D", deleted]);
                            let left = branches(&dir);
                            let other = if deleted == "Topic" { "topic" } else { "Topic" };
                            assert!(left.contains(&format!("{other} {tip}")), "{what}, {deleted} deleted: {left:?}");
                        }
                    }
                }
            }
        }
    }
}

/// Between the first step and the last no other program commits on the branch: the lock is one file for both names.
#[test]
fn a_commit_by_git_in_the_middle_is_refused_and_not_lost() {
    if !one_file("a commit during a rename to other capitals") {
        return;
    }
    for step in ["rename:config", "respell:file", "rename:install-log", "rename:head", "respell:old"] {
        let sb = Sandbox::new("respelled_meanwhile");
        let dir = make(&sb, "Topic", Kept::Loose, true, false);
        let tip = git_ok(&dir, &["rev-parse", "HEAD"]);
        let there = dir.clone();
        set_failpoint(Some(Box::new(move |at| {
            if at == step {
                let done = git_dated_try(&there, T0 + 50, &["commit", "-q", "--allow-empty", "-m", "meanwhile"]);
                assert!(!done.ok() && done.text().contains(".lock"), "{step}: {}", done.text());
            }
            None
        })));
        let done = rename(&dir, "Topic", "topic");
        set_failpoint(None);
        done.unwrap();
        assert_eq!(git_ok(&dir, &["rev-parse", "refs/heads/topic"]), tip, "{step}");
    }
}

/// The hook hears what Git tells it, and one that refuses the removal of the old name leaves everything as it was.
#[test]
fn the_hook_hears_the_same_and_can_refuse() {
    if !one_file("the hook of a rename to other capitals") {
        return;
    }
    let calls = |refuse: &str, by_git: bool| {
        let sb = Sandbox::new("respelled_hook");
        let dir = make(&sb, "Topic", Kept::Packed, true, false);
        let note = sb.path("note");
        let script = format!(
            "#!/bin/sh\n{{ echo \"$1\"; cat; }} >> '{}'\n[ \"$1\" != '{refuse}' ]\n",
            note.display().to_string().replace('\\', "/")
        );
        std::fs::create_dir_all(dir.join(".git/hooks")).unwrap();
        common::write_hook(dir.join(".git/hooks/reference-transaction"), &script).unwrap();
        let before = state(&dir, "Topic");
        let is_ok = if by_git {
            git_dated_try(&dir, T0 + 100, &["branch", "-m", "Topic", "topic"]).ok()
        } else {
            rename(&dir, "Topic", "topic").is_ok()
        };
        let after = state(&dir, "topic");
        (is_ok, read_or_none(note), after == before, branches(&dir), after)
    };
    for refuse in ["", "preparing", "prepared"] {
        let (ours, git) = (calls(refuse, false), calls(refuse, true));
        assert_eq!((ours.0, &ours.1), (git.0, &git.1), "{refuse:?}");
        if refuse.is_empty() {
            assert_eq!(ours.4, git.4);
        } else {
            assert!(!ours.0 && ours.2, "{refuse}: {}", ours.4);
        }
    }
}

/// Pairs of names that some disk may take for one, each disk by a table of its own: whatever it does, the commit keeps a branch,
/// under the new name when the rename says it is done, under the old one when it is refused. Runs on every disk; prints what Git does
/// beside it.
#[test]
fn whatever_the_disk_takes_for_one_name_the_branch_is_not_lost() {
    let pairs = [
        ("Topic", "topic"),
        ("\u{c9}t", "\u{e9}t"),
        ("\u{e9}t", "e\u{301}t"),
        ("e\u{301}t", "\u{e9}t"),
        ("STRASSE", "stra\u{df}e"),
        ("stra\u{df}e", "stra\u{1e9e}e"),
        ("\u{130}x", "\u{131}x"),
        ("\u{3bf}\u{3c2}", "\u{3bf}\u{3c3}"),
        ("\u{c9}/x", "\u{e9}/x"),
    ];
    let mut wrong = Vec::new();
    for (old, new) in pairs {
        let probe = Sandbox::new("respelled_pair");
        std::fs::create_dir_all(probe.path(old).parent().unwrap()).unwrap();
        std::fs::write(probe.path(old), "").unwrap();
        let is_one = probe.path(new).exists();
        for kept in [Kept::Loose, Kept::Packed, Kept::Both] {
            for here in [true, false] {
                let [ours, git] = [true, false].map(|is_ours| {
                    let sb = Sandbox::new("respelled_letters");
                    let dir = make(&sb, old, kept, here, false);
                    let tip = git_ok(&dir, &["rev-parse", &format!("refs/heads/{old}")]).trim().to_string();
                    let done = if is_ours {
                        rename(&dir, old, new).map_err(|error| format!("{error:#}"))
                    } else {
                        let out = git_dated_try(&dir, T0 + 100, &["branch", "-m", old, new]);
                        if out.ok() { Ok(()) } else { Err(out.text()) }
                    };
                    let listed = branches(&dir);
                    let at_tip: Vec<String> =
                        listed.iter().filter_map(|l| l.strip_suffix(&format!(" {tip}")).map(str::to_string)).collect();
                    let log = [old, new].map(|name| dir.join(".git/logs/refs/heads").join(name).exists());
                    let head = git_try(&dir, &["rev-parse", "HEAD"]);
                    let fsck = git_try(&dir, &["fsck", "--no-progress", "--no-dangling"]);
                    let is_right = at_tip.len() == 1
                        && fsck.ok()
                        && head.ok()
                        && match &done {
                            Ok(()) => is_the_name(&at_tip[0], new),
                            Err(_) => at_tip[0] == old,
                        };
                    (
                        is_right,
                        format!(
                            "{done:?}, at the tip {at_tip:?}, HEAD ok {}, reflog {log:?}, fsck {}",
                            head.ok(),
                            fsck.ok()
                        ),
                    )
                });
                let what = format!("{old:?} to {new:?} (one file: {is_one}), {kept:?}, on it {here}");
                println!("PAIR {what}\n  ours {}\n  Git  {}", ours.1, git.1);
                if !ours.0 {
                    wrong.push(format!("{what}: {}", ours.1));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// The new name, or on macOS the one that `core.precomposeunicode` makes of it.
fn is_the_name(listed: &str, new: &str) -> bool {
    listed == new
        || cfg!(target_os = "macos") && listed.replace("e\u{301}", "\u{e9}") == new.replace("e\u{301}", "\u{e9}")
}

/// The server had `Topic`, and somebody renamed it there to `topic`: one fetch makes the one and prunes the other. The new name is
/// there afterwards at the server's commit, whichever step comes first. The same for a tag, with `fetch.pruneTags`.
#[test]
fn whatever_the_disk_does_a_fetch_that_prunes_the_old_spelling_keeps_the_new_one() {
    let mut wrong = Vec::new();
    for (old, new) in [("Topic", "topic"), ("\u{c9}t", "\u{e9}t"), ("Feature/x", "feature/x")] {
        for tag in [false, true] {
            for (packed, moved, logs) in [
                (false, false, true),
                (false, true, true),
                (true, false, true),
                (true, true, true),
                (false, true, false),
                (true, false, false),
            ] {
                let [ours, git] = [true, false].map(|is_ours| {
                    let sb = Sandbox::new("respelled_prune");
                    let (server, dir) = (sb.path("server"), sb.path("repo"));
                    for repo in [&server, &dir] {
                        std::fs::create_dir_all(repo).unwrap();
                        git_ok(repo, &["init", "-q", "--initial-branch=main"]);
                        git_ok(repo, &["config", "user.name", COMMITTER.0]);
                        git_ok(repo, &["config", "user.email", COMMITTER.1]);
                    }
                    for n in 0..2 {
                        git_dated_ok(&server, T0 + n, &["commit", "-q", "--allow-empty", "-m", &format!("{n}")]);
                    }
                    let place = if tag { "refs/tags" } else { "refs/heads" };
                    let copy = if tag { "refs/tags" } else { "refs/remotes/origin" };
                    git_ok(&server, &["update-ref", &format!("{place}/{old}"), "main~1"]);
                    git_ok(&dir, &["remote", "add", "origin", server.to_str().unwrap()]);
                    for (key, value) in [
                        ("fetch.prune", "true"),
                        ("fetch.pruneTags", "true"),
                        ("core.logAllRefUpdates", if logs { "always" } else { "false" }),
                    ] {
                        git_ok(&dir, &["config", key, value]);
                    }
                    git_dated_ok(&dir, T0 + 5, &["fetch", "-q", "origin"]);
                    if packed {
                        git_ok(&dir, &["pack-refs", "--all"]);
                    }
                    git_ok(&server, &["update-ref", "-d", &format!("{place}/{old}")]);
                    git_ok(&server, &["update-ref", &format!("{place}/{new}"), if moved { "main" } else { "main~1" }]);
                    let tip = git_ok(&server, &["rev-parse", &format!("{place}/{new}")]).trim().to_string();
                    let fetch = || {
                        if is_ours {
                            let done = native_dated(T0 + 10).fetch(&location(&dir), &Cancel::new(), None);
                            done.map_err(|error| format!("{error:#}"))
                        } else {
                            let out = git_dated_try(&dir, T0 + 10, &["fetch", "origin"]);
                            if out.ok() { Ok(()) } else { Err(out.text()) }
                        }
                    };
                    let list = || {
                        let text = git_ok(&dir, &["for-each-ref", "--format=%(refname) %(objectname)", copy]);
                        text.lines()
                            .filter(|l| !l.contains("/main ") && !l.contains("/HEAD "))
                            .map(str::to_string)
                            .collect::<Vec<_>>()
                    };
                    let done = fetch();
                    let once = list();
                    let again = fetch();
                    let twice = list();
                    let wanted = vec![format!("{copy}/{new} {tip}")];
                    let fsck = git_try(&dir, &["fsck", "--no-progress", "--no-dangling"]).ok();
                    let text = |list: &[String]| {
                        list.iter().map(|l| l.replace(&tip, "NEW").replace(copy, "")).collect::<Vec<_>>().join(",")
                    };
                    (
                        done.is_ok() && once == wanted && twice == wanted && fsck,
                        format!("{done:?} [{}], again {again:?} [{}], fsck {fsck}", text(&once), text(&twice)),
                    )
                });
                let what = format!("{old:?} to {new:?}, tag {tag}, packed {packed}, new commit {moved}, reflog {logs}");
                println!("PRUNE {what}\n  ours {} {}\n  Git  {} {}", ours.0, ours.1, git.0, git.1);
                if !ours.0 {
                    wrong.push(format!("{what}: {}", ours.1));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}
