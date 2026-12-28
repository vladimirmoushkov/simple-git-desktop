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
    common::again_on_both_disks_that_ignore_capitals(&[]);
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

/// (a rename's line has the time of the clock)
fn without_times(log: &str) -> String {
    let line = |line: &str| {
        line.split_once("> ").map_or(line.to_string(), |(who, rest)| {
            format!("{who}> {}", rest.split_once('\t').map_or(rest, |(_, message)| message))
        })
    };
    log.lines().map(line).collect::<Vec<_>>().join("\n")
}

/// All that a rename changes, as Git reads it. (Whether the new name is packed is not part of it.)
fn state(dir: &Path, branch: &str) -> String {
    let own = dir.join(".git");
    [
        branches(dir).join("\n"),
        heads(dir).join("\n"),
        without_times(&read_or_none(own.join("logs/refs/heads").join(branch))),
        without_times(&read_or_none(own.join("logs/HEAD"))),
        without_times(&read_or_none(own.join("worktrees/second/logs/HEAD"))),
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

/// A folder of branches that cannot be opened: refused, by name, only when it lies in the one that would get other capitals.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_opened_stops_a_rename_only_where_the_folder_is_shared() {
    use std::os::unix::fs::PermissionsExt;
    let is_one = one_file("a rename beside a folder that cannot be opened");
    for (shut, new, is_shared) in [
        ("apart", "feature/x", false),
        ("Feature/deep", "feature/x", true),
        ("Feature/deep", "Feature/X", false),
        ("Feature/deep", "Feature/z", false),
    ] {
        let sb = Sandbox::new("respelled_shut");
        let dir = make(&sb, "Feature/x", Kept::Loose, true, false);
        git_ok(&dir, &["branch", &format!("{shut}/in")]);
        let folder = dir.join(".git/refs/heads").join(shut);
        let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        let before = whole(&dir);
        mode(0);
        let is_shut = std::fs::read_dir(&folder).is_err();
        let done = rename(&dir, "Feature/x", new).map_err(|error| format!("{error:#}"));
        mode(0o700);
        if !is_shut {
            return common::not_run("this account opens every folder");
        }
        println!("EVIDENCE|{shut} is shut, Feature/x to {new}|one file for two names: {is_one}|{done:?}");
        if is_shared && is_one {
            assert!(
                done.is_err_and(|text| text.contains("refs/heads/Feature/deep/' cannot be opened")),
                "{shut}, {new}"
            );
            assert_eq!(whole(&dir), before, "{shut}, {new}");
        } else {
            done.unwrap();
            let listed: Vec<String> = branches(&dir).iter().map(|l| l.split(' ').next().unwrap().into()).collect();
            assert!(listed.iter().any(|name| name == new), "{shut}, {new}: {listed:?}");
        }
    }
}

/// A file that is damaged or cannot be read is a branch all the same: no other branch gets its place, and the folder that it
/// is in no other capitals. A lock that was left there and an empty folder are none.
#[cfg(unix)]
#[test]
fn a_branch_that_cannot_be_read_keeps_its_place() {
    use std::os::unix::fs::PermissionsExt;
    let is_one = one_file("a rename beside a branch that cannot be read");
    let taken = if is_one { "Topic" } else { "topic" };
    let mut wrong = Vec::new();
    for how in ["damaged", "no rights"] {
        for (file, action) in [(taken, "rename"), (taken, "create"), ("Feature/y", "respell")] {
            let sb = Sandbox::new("respelled_unread");
            let dir = make(&sb, "Feature/x", Kept::Loose, true, false);
            git_ok(&dir, &["branch", file, "main"]);
            let path = dir.join(".git/refs/heads").join(file);
            if how == "damaged" {
                std::fs::write(&path, "junk\n").unwrap();
            }
            let before = whole(&dir);
            let mode = |mode| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            if how == "no rights" {
                mode(0);
            }
            let done = match action {
                "rename" => rename(&dir, "Feature/x", "topic"),
                "create" => {
                    native_write::create_branch(&native_dated(T0 + 100), &location(&dir), "topic", &Cancel::new())
                }
                _ => rename(&dir, "Feature/x", "feature/x"),
            };
            mode(0o600);
            let same = whole(&dir) == before;
            println!("EVIDENCE|{file}, {how}, {action}|one file for two names: {is_one}|{done:?}, unchanged {same}");
            // (with a file for each name nothing stands in the way of the last one)
            if (action != "respell" || is_one) && (done.is_ok() || !same) {
                wrong.push(format!("{file}, {how}, {action}: {done:?}, unchanged {same}"));
            }
        }
    }
    for left in ["Feature/y.lock", "Feature/y/"] {
        let sb = Sandbox::new("respelled_left");
        let dir = make(&sb, "Feature/x", Kept::Loose, true, false);
        let path = dir.join(".git/refs/heads").join(left);
        if left.ends_with('/') {
            std::fs::create_dir_all(&path).unwrap();
        } else {
            std::fs::write(&path, "").unwrap();
        }
        let done = rename(&dir, "Feature/x", "feature/x");
        println!("EVIDENCE|{left} was left|one file for two names: {is_one}|{done:?}");
        if done.is_err() || !branches(&dir).iter().any(|line| line.starts_with("feature/x ")) {
            wrong.push(format!("{left}: {done:?}, {:?}", branches(&dir)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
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

/// The hook hears what it hears of a rename to any other name, and one that refuses the removal of the old name leaves everything
/// as it was.
#[test]
fn the_hook_hears_the_same_as_of_any_rename_and_can_refuse() {
    if !one_file("the hook of a rename to other capitals") {
        return;
    }
    let calls = |refuse: &str, kept: Kept, new: &str| {
        let sb = Sandbox::new("respelled_hook");
        let dir = make(&sb, "Topic", kept, true, false);
        let note = sb.path("note");
        let script = format!(
            "#!/bin/sh\n{{ echo \"$1\"; cat; }} >> '{}'\n[ \"$1\" != '{refuse}' ]\n",
            note.display().to_string().replace('\\', "/")
        );
        std::fs::create_dir_all(dir.join(".git/hooks")).unwrap();
        common::write_hook(dir.join(".git/hooks/reference-transaction"), &script).unwrap();
        let before = state(&dir, "Topic");
        let is_ok = rename(&dir, "Topic", new).is_ok();
        no_locks(&dir);
        let heard = read_or_none(note).replace(&format!("refs/heads/{new}"), "NEW");
        (is_ok, heard, state(&dir, "Topic") == before)
    };
    for kept in [Kept::Loose, Kept::Packed, Kept::Both] {
        for refuse in ["", "preparing", "prepared"] {
            let (ours, other) = (calls(refuse, kept, "topic"), calls(refuse, kept, "third"));
            assert_eq!((ours.0, &ours.1), (other.0, &other.1), "{kept:?} {refuse:?}");
            assert!(ours.1.contains("refs/heads/Topic"), "{}", ours.1);
            if !refuse.is_empty() {
                assert!(!ours.0 && ours.2, "{kept:?} {refuse}: something was changed");
            }
        }
    }
}

/// Pairs of names that some disk may take for one, each disk by a table of its own: whatever it does, the commit keeps a branch,
/// under the new name when the rename says it is done, under the old one when it is refused, and then nothing in the Git folder has
/// changed. Runs on every disk; prints what Git does beside it.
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
        // (mixed: the file and its log have the accent in one piece, `packed-refs` and HEAD have it in two)
        let has_mixed = is_one && old.contains('\u{301}');
        for (kept, is_mixed) in
            [(Kept::Loose, false), (Kept::Packed, false), (Kept::Both, false), (Kept::Loose, true), (Kept::Both, true)]
        {
            if is_mixed && !has_mixed {
                continue;
            }
            for here in [true, false] {
                let form = if is_mixed { format!("{kept:?} and mixed") } else { format!("{kept:?}") };
                let what = format!("{old:?} to {new:?} (one file: {is_one}), {form}, on it {here}");
                let row = |is_ours: bool| {
                    let sb = Sandbox::new("respelled_letters");
                    let dir = make(&sb, old, kept, here, false);
                    let tip = git_ok(&dir, &["log", "--all", "--format=%H", "-1"]).trim().to_string();
                    if old.contains('\u{301}') {
                        spell_in_two_pieces(&dir, old, !is_mixed);
                    }
                    let fsck = git_try(&dir, &["fsck", "--no-progress", "--no-dangling"]);
                    assert!(fsck.ok(), "{what}: the made state is bad already: {}", fsck.text());
                    let before = whole(&dir);
                    let done = if is_ours {
                        rename(&dir, old, new).map_err(|error| format!("{error:#}"))
                    } else {
                        let out = git_dated_try(&dir, T0 + 100, &["branch", "-m", old, new]);
                        if out.ok() { Ok(()) } else { Err(out.text()) }
                    };
                    let after = whole(&dir);
                    let is_as_before = after == before;
                    // a branch that is stored in two pieces only gets the other spelling, in every place that names it
                    let is_respelled = !is_ours
                        || !has_mixed
                        || is_mixed
                        || done.is_ok() && names_of(&after, old).is_empty() && !names_of(&after, new).is_empty();
                    let listed = branches(&dir);
                    let at_tip: Vec<String> =
                        listed.iter().filter_map(|l| l.strip_suffix(&format!(" {tip}")).map(str::to_string)).collect();
                    let log = [old, new].map(|name| dir.join(".git/logs/refs/heads").join(name).exists());
                    let head = git_try(&dir, &["rev-parse", "HEAD"]);
                    let fsck = git_try(&dir, &["fsck", "--no-progress", "--no-dangling"]);
                    let is_right = is_respelled
                        && at_tip.len() == 1
                        && fsck.ok()
                        && head.ok()
                        && match &done {
                            Ok(()) => is_the_name(&at_tip[0], new),
                            Err(_) => is_the_name(&at_tip[0], old) && is_as_before,
                        };
                    (
                        is_right,
                        format!(
                            "{done:?}, at the tip {at_tip:?}, HEAD ok {}, reflog {log:?}, fsck {}, as before {is_as_before}, old name in {:?}, new name in {:?}",
                            head.ok(),
                            fsck.ok(),
                            names_of(&after, old),
                            names_of(&after, new)
                        ),
                    )
                };
                // (a pair whose row itself fails is counted, and the next ones are asked)
                let [ours, git] = [true, false].map(|is_ours| {
                    let done = catch_unwind(AssertUnwindSafe(|| row(is_ours)));
                    done.unwrap_or_else(|_| (false, "the row itself failed, see above".to_string()))
                });
                println!("PAIR {what}\n  ours {}\n  Git  {}", ours.1, git.1);
                if !ours.0 {
                    wrong.push(format!("{what}: {}", ours.1));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// The files of the Git folder that have `branch` as their name, or in `packed-refs` or HEAD, letter for letter.
fn names_of(files: &[(String, Vec<u8>)], branch: &str) -> Vec<String> {
    let full = format!("refs/heads/{branch}");
    let is_named = |(path, bytes): &&(String, Vec<u8>)| {
        path.ends_with(&full)
            || (path.ends_with("/.git/packed-refs") || path.ends_with("/.git/HEAD"))
                && String::from_utf8_lossy(bytes).lines().any(|line| line.ends_with(&full))
    };
    let shown = |path: &str| path.rsplit_once("/.git/").map_or(path, |(_, name)| name).to_string();
    files.iter().filter(is_named).map(|(path, _)| shown(path)).collect()
}

/// On macOS Git writes the name in one piece, whatever it is given: `packed-refs` and HEAD get `old` as it is here, and with
/// `also_files` the branch's file and its log too.
fn spell_in_two_pieces(dir: &Path, old: &str, also_files: bool) {
    let in_one = old.replace("e\u{301}", "\u{e9}");
    let own = dir.join(".git");
    let head = std::fs::read_to_string(own.join("HEAD")).unwrap();
    std::fs::write(own.join("HEAD"), head.replace(&in_one, old)).unwrap();
    if let Ok(text) = std::fs::read_to_string(own.join("packed-refs")) {
        // (the two spellings have different places in the order)
        let text = text.replace(&in_one, old);
        let (first, mut lines): (Vec<&str>, Vec<&str>) = text.lines().partition(|line| line.starts_with('#'));
        assert!(!lines.iter().any(|line| line.starts_with('^')), "a tag has a second line: {text}");
        lines.sort_by_key(|line| line.split_once(' ').unwrap().1);
        std::fs::write(own.join("packed-refs"), format!("{}\n", [first, lines].concat().join("\n"))).unwrap();
    }
    for folder in ["refs/heads", "logs/refs/heads"] {
        let folder = own.join(folder);
        if also_files && folder.join(&in_one).is_file() {
            // (by way of another name: a disk may keep the old spelling of a file that is renamed to itself)
            std::fs::rename(folder.join(&in_one), folder.join("on-the-way")).unwrap();
            std::fs::rename(folder.join("on-the-way"), folder.join(old)).unwrap();
        }
    }
}

/// The new name, or on macOS the one that `core.precomposeunicode` makes of it.
fn is_the_name(listed: &str, new: &str) -> bool {
    listed == new
        || cfg!(target_os = "macos") && listed.replace("e\u{301}", "\u{e9}") == new.replace("e\u{301}", "\u{e9}")
}

/// The references with their commits, HEAD and what the actions left, with the ids of `names` by name.
fn picture(dir: &Path) -> String {
    let refs = git_ok(dir, &["for-each-ref", "--format=%(refname) %(objectname)"]);
    let packed: Vec<String> = read_or_none(dir.join(".git/packed-refs"))
        .lines()
        .filter(|l| !l.starts_with(['#', '^']))
        .map(str::to_string)
        .collect();
    let head = read_or_none(dir.join(".git/HEAD"));
    let logs = |name: &str| read_or_none(dir.join(".git/logs").join(name)).lines().count();
    let status = git_ok(dir, &["status", "--porcelain=v2", "--branch"]);
    format!("{refs}packed {}\n{head}log of HEAD {}\n{status}", packed.join(", "), logs("HEAD"))
}

type Act = fn(&Git, &RepositoryLocation) -> anyhow::Result<()>;

/// What a person does with the branch `Topic` after `git checkout topic`: HEAD says `topic`, and there is one branch only. Every
/// action goes on with the file that the disk finds, as Git does. Where the branch is only packed, HEAD leads nowhere, and Git
/// begins another branch with a commit and with a rename: refused here, with nothing changed (native_second_branch.rs).
#[test]
fn with_one_branch_only_every_action_goes_on_under_the_typed_name() {
    if !one_file("HEAD in other capitals than its branch") {
        return;
    }
    fn id_of(at: &RepositoryLocation, name: &str) -> String {
        git_try(at.worktree_path.as_ref().unwrap(), &["rev-parse", name]).stdout.trim().to_string()
    }
    fn program(at: &RepositoryLocation, args: &[&str]) -> anyhow::Result<()> {
        let out = git_dated_try(at.worktree_path.as_ref().unwrap(), T0 + 100, args);
        anyhow::ensure!(out.ok(), "{}", out.text());
        Ok(())
    }
    let acts: [(&str, Act); 6] = [
        ("commit", |git, at| git.commit(at, "more", None, None, &Cancel::new())),
        ("undo the last commit", |git, at| git.undo_commit(at, "topic", &id_of(at, "HEAD")).map(|_| ())),
        ("switch away and back", |git, at| {
            git.switch(at, "main", None, &Cancel::new())?;
            git.switch(at, "topic", None, &Cancel::new())
        }),
        ("rename to a third name", |git, at| match git.is_native() {
            true => rename_branch(git, at, "topic", "third", &Cancel::new()),
            false => program(at, &["branch", "-m", "topic", "third"]),
        }),
        ("delete from another branch as Topic", |git, at| {
            git.switch(at, "main", None, &Cancel::new())?;
            git.delete_branch(at, "Topic")
        }),
        ("delete from another branch as topic", |git, at| {
            git.switch(at, "main", None, &Cancel::new())?;
            git.delete_branch(at, "topic")
        }),
    ];
    let mut wrong = Vec::new();
    for kept in [Kept::Loose, Kept::Packed, Kept::Both] {
        for (what, act) in &acts {
            let [ours, git] = [true, false].map(|is_ours| {
                let sb = Sandbox::new("respelled_typed");
                let dir = make(&sb, "Topic", kept, true, false);
                write(&dir, "file.txt", "staged\n");
                if *what == "commit" {
                    git_ok(&dir, &["add", "file.txt"]);
                } else {
                    std::fs::remove_file(dir.join("file.txt")).unwrap();
                }
                // (so that a delete without force goes)
                if what.starts_with("delete") {
                    git_ok(&dir, &["update-ref", "refs/heads/main", "refs/heads/Topic"]);
                }
                std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/topic\n").unwrap();
                let git = if is_ours {
                    native_dated(T0 + 100)
                } else {
                    let mut variables = base_variables();
                    variables.extend(dated(T0 + 100));
                    Git::with_environment(common::git_executable(), variables)
                };
                let before = picture(&dir);
                let done = act(&git, &location(&dir)).map_err(|error| format!("{error:#}"));
                let is_refused = done.as_ref().is_err_and(|error| error.contains("switch to 'Topic' first"));
                let is_unchanged = is_refused && picture(&dir) == before;
                let log = dir.join(".git/logs/refs/heads/Topic").is_file();
                if is_ours && branches(&dir).iter().any(|line| line.starts_with("Topic ")) {
                    assert!(log, "{kept:?} {what}: the reflog of Topic is gone");
                } else if !is_ours {
                    println!("TYPED {kept:?} {what}: Git keeps the reflog of Topic: {log}");
                }
                (done, picture(&dir), is_unchanged)
            });
            let begins_another = kept == Kept::Packed && ["commit", "rename to a third name"].contains(what);
            let is_right = match begins_another {
                true => ours.2,
                false => ours.0.is_ok() == git.0.is_ok() && ours.1 == git.1,
            };
            println!(
                "TYPED {kept:?} {what}: {}\n  ours {:?}\n  Git  {:?}",
                if is_right { "same" } else { "DIFFERS" },
                ours.0,
                git.0
            );
            if !is_right {
                wrong.push(format!("{kept:?} {what}\n ours {:?}\n{}\n Git {:?}\n{}", ours.0, ours.1, git.0, git.1));
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// The first commit of a repository is undone though HEAD has the name in other capitals than the file.
#[test]
fn the_first_commit_is_undone_under_the_typed_name() {
    if !one_file("undo of the first commit under a typed name") {
        return;
    }
    let [typed, plain] = ["topic", "Topic"].map(|typed| {
        let sb = Sandbox::new("respelled_first");
        let dir = sb.path("repo");
        std::fs::create_dir_all(&dir).unwrap();
        git_ok(&dir, &["init", "-q", "--initial-branch=Topic"]);
        git_ok(&dir, &["config", "user.name", COMMITTER.0]);
        git_ok(&dir, &["config", "user.email", COMMITTER.1]);
        write(&dir, "a.txt", "a\n");
        git_ok(&dir, &["add", "."]);
        git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
        std::fs::write(dir.join(".git/HEAD"), format!("ref: refs/heads/{typed}\n")).unwrap();
        let head = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
        native_dated(T0 + 100).undo_commit(&location(&dir), typed, &head).unwrap();
        assert!(branches(&dir).is_empty(), "{typed}: {:?}", branches(&dir));
        no_locks(&dir);
        let has_log = dir.join(".git/logs/refs/heads/Topic").exists();
        (git_ok(&dir, &["status", "--porcelain"]), has_log, std::fs::read_to_string(dir.join("a.txt")).unwrap())
    });
    assert_eq!(typed, plain);
}

/// Two real branches, `Topic` with a file and `topic` packed, or both packed: what is deleted, moved or pruned is the one that was
/// named, and the other keeps its commit and its reflog. (Git deletes both: known difference.)
#[test]
fn of_two_branches_only_the_named_one_goes() {
    if !one_file("two branches with one file") {
        return;
    }
    for prefix in ["refs/heads", "refs/remotes/origin"] {
        for (loose, other) in [("Topic", "topic"), ("topic", "Topic"), ("Feature/x", "feature/x")] {
            for named in [loose, other] {
                for action in ["delete", "rename"] {
                    if prefix != "refs/heads" && action == "rename" {
                        continue;
                    }
                    let what = format!("{prefix}, {loose} has the file, {action} {named}");
                    let sb = Sandbox::new("respelled_two");
                    let dir = make(&sb, "side", Kept::Loose, false, false);
                    let (one, two) = (git_ok(&dir, &["rev-parse", "side"]), git_ok(&dir, &["rev-parse", "main"]));
                    let (one, two) = (one.trim(), two.trim());
                    git_ok(&dir, &["config", "core.logAllRefUpdates", "always"]);
                    git_dated_ok(&dir, T0 + 9, &["update-ref", "-m", "made", &format!("{prefix}/{loose}"), one]);
                    let text = format!("# pack-refs with: peeled fully-peeled sorted \n{two} {prefix}/{other}\n");
                    std::fs::write(dir.join(".git/packed-refs"), text).unwrap();
                    let (stays, tip) = if named == loose { (other, two) } else { (loose, one) };
                    let at = location(&dir);
                    if prefix == "refs/heads" {
                        if action == "delete" {
                            native_write::delete_branch(&native(), &at, named, true, &Cancel::new()).unwrap();
                        } else {
                            rename(&dir, named, "third").unwrap();
                            let third = git_ok(&dir, &["rev-parse", "refs/heads/third"]);
                            assert_eq!(third.trim(), if named == loose { one } else { two }, "{what}");
                        }
                    } else {
                        // the server has the other one only
                        let server = sb.path("server");
                        std::fs::create_dir_all(&server).unwrap();
                        git_ok(&server, &["init", "-q", "--bare", "--initial-branch=main"]);
                        git_ok(&dir, &["remote", "add", "origin", server.to_str().unwrap()]);
                        git_ok(&dir, &["push", "-q", "origin", &format!("{tip}:refs/heads/{stays}")]);
                        // (a push writes the copy as well)
                        if stays == other {
                            git_dated_ok(&dir, T0 + 9, &["update-ref", &format!("{prefix}/{loose}"), one]);
                            let text =
                                format!("# pack-refs with: peeled fully-peeled sorted \n{two} {prefix}/{other}\n");
                            std::fs::write(dir.join(".git/packed-refs"), text).unwrap();
                        }
                        git_ok(&dir, &["config", "fetch.prune", "true"]);
                        native().fetch(&at, &Cancel::new(), None).unwrap();
                    }
                    no_locks(&dir);
                    let list = git_ok(&dir, &["for-each-ref", "--format=%(refname) %(objectname)", prefix]);
                    let found: Vec<&str> = list
                        .lines()
                        .filter(|line| line.to_lowercase().contains(&format!("{prefix}/{}", loose.to_lowercase())))
                        .collect();
                    assert_eq!(found, [format!("{prefix}/{stays} {tip}")], "{what}");
                    if stays == loose {
                        let log = read_or_none(dir.join(".git/logs").join(prefix).join(stays));
                        assert!(log.contains("made"), "{what}: the reflog of {stays}: {log}");
                    }
                }
            }
        }
    }
}
