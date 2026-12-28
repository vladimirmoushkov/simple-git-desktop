//! The server renamed `Topic` to `topic`, and here one file answers for both names (Windows, macOS; on Linux in a folder that ignores
//! capitals). The copy goes from the old name to the new one: at no step, also when the process dies there, are both gone. Git
//! 2.56.1 does it in a plain fetch, and refuses it with `--atomic`, which our Fetch is otherwise like.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::set_failpoint;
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
    let sb = Sandbox::new("fetch_respelled_probe");
    std::fs::write(sb.path("a"), "").unwrap();
    let is_one = sb.path("A").exists();
    if !is_one {
        common::not_run(&format!("{what}: this disk has two files for two names"));
    }
    is_one
}

fn read_or_none(path: PathBuf) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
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

const NAMES: [(&str, &str); 2] = [("Topic", "topic"), ("Feature/x", "feature/x")];

/// A server that has renamed `old` to `new`, with one more commit when it `moved`, and a clone from before that: the remote's HEAD,
/// and the upstream of the local branch `mine`, which is checked out, name `old`.
fn renamed_on_the_server(sb: &Sandbox, old: &str, new: &str, moved: bool) -> (PathBuf, PathBuf) {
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
    git_ok(&server, &["update-ref", &format!("refs/heads/{old}"), "main~1"]);
    git_ok(&dir, &["remote", "add", "origin", server.to_str().unwrap()]);
    git_dated_ok(&dir, T0 + 5, &["fetch", "-q", "origin"]);
    git_ok(&dir, &["symbolic-ref", "refs/remotes/origin/HEAD", &format!("refs/remotes/origin/{old}")]);
    git_dated_ok(&dir, T0 + 6, &["checkout", "-q", "-b", "mine", &format!("refs/remotes/origin/{old}")]);
    for (key, value) in [
        ("branch.mine.remote", "origin"),
        ("branch.mine.merge", &*format!("refs/heads/{old}")),
        ("fetch.prune", "true"),
    ] {
        git_ok(&dir, &["config", key, value]);
    }
    git_ok(&server, &["update-ref", "-d", &format!("refs/heads/{old}")]);
    git_ok(&server, &["update-ref", &format!("refs/heads/{new}"), if moved { "main" } else { "main~1" }]);
    (server, dir)
}

fn copies(dir: &Path) -> Vec<String> {
    let text = git_ok(dir, &["for-each-ref", "--format=%(refname:lstrip=3) %(objectname)", "refs/remotes/origin"]);
    text.lines().filter(|line| !line.starts_with("main ") && !line.starts_with("HEAD ")).map(str::to_string).collect()
}

fn no_locks(dir: &Path) {
    fn look(folder: &Path) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.ends_with(".lock") && name != "packed-refs.new", "{} is left", entry.path().display());
            if entry.file_type().unwrap().is_dir() {
                look(&entry.path());
            }
        }
    }
    look(&dir.join(".git"));
}

/// What names the old spelling stays as it is, as after Git's fetch, and leads on to the new branch. The reflog is a new one with
/// one line.
#[test]
fn what_names_the_old_capitals_still_finds_the_branch() {
    if !one_file("the upstream and the remote's HEAD after a rename on the server") {
        return;
    }
    let mut wrong = Vec::new();
    for (old, new) in NAMES {
        for moved in [false, true] {
            let [ours, git] = [true, false].map(|is_ours| {
                let sb = Sandbox::new("fetch_respelled_names");
                let (_, dir) = renamed_on_the_server(&sb, old, new, moved);
                if is_ours {
                    native_dated(T0 + 10).fetch(&location(&dir), &Cancel::new(), None).unwrap();
                } else {
                    git_dated_ok(&dir, T0 + 10, &["fetch", "-q", "origin"]);
                }
                no_locks(&dir);
                let log = read_or_none(dir.join(".git/logs/refs/remotes/origin").join(new));
                let ids: Vec<String> = log.lines().map(|line| line[..81].to_string()).collect();
                format!(
                    "{:?}\nHEAD {} {}\nupstream {} {}\n{}log {ids:?}",
                    copies(&dir),
                    git_ok(&dir, &["symbolic-ref", "refs/remotes/origin/HEAD"]).trim(),
                    git_try(&dir, &["rev-parse", "refs/remotes/origin/HEAD"]).text().trim(),
                    git_ok(&dir, &["config", "branch.mine.merge"]).trim(),
                    git_try(&dir, &["rev-parse", "mine@{upstream}"]).text().trim(),
                    git_ok(&dir, &["status", "--porcelain=v2", "--branch"]),
                )
            });
            if ours != git {
                wrong.push(format!("{old} to {new}, new commit {moved}\n ours {ours}\n Git  {git}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// A pull prunes as well, by Git's plain fetch.
#[test]
fn a_pull_that_prunes_keeps_the_new_name() {
    if !one_file("a pull after a rename on the server") {
        return;
    }
    for (old, new) in NAMES {
        for moved in [false, true] {
            let what = format!("{old} to {new}, new commit {moved}");
            let sb = Sandbox::new("fetch_respelled_pull");
            let (server, dir) = renamed_on_the_server(&sb, old, new, moved);
            git_ok(&dir, &["config", "branch.mine.merge", &format!("refs/heads/{new}")]);
            let tip = git_ok(&server, &["rev-parse", &format!("refs/heads/{new}")]).trim().to_string();
            native_dated(T0 + 10).pull(&location(&dir), None).unwrap();
            assert_eq!(copies(&dir), [format!("{new} {tip}")], "{what}");
            assert_eq!(git_ok(&dir, &["rev-parse", "HEAD"]).trim(), tip, "{what}");
            no_locks(&dir);
        }
    }
}

/// Wherever it stops, one of the two names has a commit of the branch, and the next fetch ends right.
#[test]
fn a_fetch_that_stops_at_any_step_leaves_a_name() {
    if !one_file("a fetch that stops between the two names") {
        return;
    }
    for (old, new) in NAMES {
        for step in ["prune:both", "prune:files", "prune:old", "prune:loose"] {
            for (moved, dies) in [(false, true), (true, true), (false, false), (true, false)] {
                let what = format!("{old} to {new}, new commit {moved}, {step}, dies {dies}");
                let sb = Sandbox::new("fetch_respelled_stops");
                let (server, dir) = renamed_on_the_server(&sb, old, new, moved);
                let tip = git_ok(&server, &["rev-parse", &format!("refs/heads/{new}")]).trim().to_string();
                let before = git_ok(&dir, &["rev-parse", "mine"]).trim().to_string();
                let hits = std::rc::Rc::new(std::cell::Cell::new(0));
                let seen = hits.clone();
                set_failpoint(Some(Box::new(move |at| {
                    (at == step).then(|| {
                        seen.set(seen.get() + 1);
                        dies
                    })
                })));
                let fetch = || native_dated(T0 + 10).fetch(&location(&dir), &Cancel::new(), None);
                let outcome = catch_unwind(AssertUnwindSafe(fetch));
                set_failpoint(None);
                assert!(hits.get() > 0, "{what}: the step is not there");
                assert_eq!(outcome.is_err(), dies, "{what}");
                // (the file at the end is an extra: without it the branch is there all the same)
                let is_said = outcome.is_err() || outcome.unwrap().is_err() || step == "prune:loose";
                assert!(is_said, "{what}");
                let left = copies(&dir);
                let is_one_of_them = |line: &String| {
                    *line == format!("{new} {tip}")
                        || *line == format!("{old} {before}")
                        || *line == format!("{old} {tip}")
                };
                assert!(!left.is_empty() && left.iter().all(is_one_of_them), "{what}: {left:?}");
                fetch().unwrap_or_else(|error| panic!("{what}, again: {error:#}"));
                assert_eq!(copies(&dir), [format!("{new} {tip}")], "{what}, after the next fetch");
                no_locks(&dir);
            }
        }
    }
}

/// What another program writes to the old name after this fetch chose to prune it is not deleted, on any disk.
#[test]
fn a_prune_deletes_only_what_it_has_seen() {
    for (old, new) in [("Topic", "other"), ("Topic", "topic")] {
        let sb = Sandbox::new("fetch_respelled_meanwhile");
        let (_, dir) = renamed_on_the_server(&sb, old, new, false);
        let mine = git_dated_ok(&dir, T0 + 7, &["commit-tree", "-m", "meanwhile", "HEAD^{tree}"]).trim().to_string();
        let (there, id) = (dir.clone(), mine.clone());
        set_failpoint(Some(Box::new(move |at| {
            if at == "fetch:references" {
                git_ok(&there, &["update-ref", &format!("refs/remotes/origin/{old}"), &id]);
            }
            None
        })));
        let done = native_dated(T0 + 10).fetch(&location(&dir), &Cancel::new(), None);
        set_failpoint(None);
        done.unwrap();
        let left = copies(&dir);
        assert!(left.contains(&format!("{old} {mine}")), "{new}: {left:?}");
        assert!(left.iter().any(|line| line.starts_with(&format!("{new} "))), "{new}: {left:?}");
        let log = read_or_none(dir.join(".git/logs/refs/remotes/origin").join(old));
        let last = log.lines().last().unwrap_or_default().split(' ').nth(1).unwrap_or_default();
        assert_eq!(last, mine, "{new}: the log of {old} has a line of its own only: {log}");
        // the next one has seen it
        native_dated(T0 + 11).fetch(&location(&dir), &Cancel::new(), None).unwrap();
        let left = copies(&dir);
        assert!(left.len() == 1 && left[0].starts_with(&format!("{new} ")), "{new}: {left:?}");
        no_locks(&dir);
    }
}

/// Without prune nothing is deleted. A later fetch with prune takes the old name only.
#[test]
fn a_prune_that_comes_later_takes_the_old_name_only() {
    if !one_file("a prune after a fetch without one") {
        return;
    }
    for (old, new) in NAMES {
        for moved in [false, true] {
            let what = format!("{old} to {new}, new commit {moved}");
            let sb = Sandbox::new("fetch_respelled_later");
            let (server, dir) = renamed_on_the_server(&sb, old, new, moved);
            let tip = git_ok(&server, &["rev-parse", &format!("refs/heads/{new}")]).trim().to_string();
            git_ok(&dir, &["config", "fetch.prune", "false"]);
            let first = native_dated(T0 + 10).fetch(&location(&dir), &Cancel::new(), None);
            println!("LATER {what}: {:?} {:?}", first.map(|_| ()).map_err(|error| format!("{error:#}")), copies(&dir));
            assert!(!copies(&dir).is_empty(), "{what}");
            git_ok(&dir, &["config", "fetch.prune", "true"]);
            native_dated(T0 + 11).fetch(&location(&dir), &Cancel::new(), None).unwrap();
            assert_eq!(copies(&dir), [format!("{new} {tip}")], "{what}");
            no_locks(&dir);
        }
    }
}

/// What a version that deleted both names leaves, or that could not write the new one (the old name with the old commit, for good):
/// the next fetch puts it right, and the one after that changes nothing.
#[test]
fn what_an_older_version_left_is_put_right() {
    if !one_file("what an older version left") {
        return;
    }
    for (old, new) in NAMES {
        for is_gone in [true, false] {
            for has_folder in [false, true] {
                let what = format!("{old} to {new}, gone {is_gone}, folder {has_folder}");
                let sb = Sandbox::new("fetch_respelled_older");
                let (server, dir) = renamed_on_the_server(&sb, old, new, true);
                let tip = git_ok(&server, &["rev-parse", "main"]).trim().to_string();
                if is_gone {
                    git_ok(&dir, &["update-ref", "-d", &format!("refs/remotes/origin/{old}")]);
                    assert!(copies(&dir).is_empty(), "{what}");
                }
                if has_folder && let Some((folder, _)) = old.split_once('/') {
                    for root in ["refs", "logs/refs"] {
                        std::fs::create_dir_all(dir.join(".git").join(root).join("remotes/origin").join(folder))
                            .unwrap();
                    }
                }
                // An empty folder in the old capitals gives the branch its name, for Git as well; the fetch after that puts it right.
                let gets_the_folder = is_gone && has_folder && old.contains('/');
                if gets_the_folder {
                    let twin = Sandbox::new("fetch_respelled_older_git");
                    let (_, git) = renamed_on_the_server(&twin, old, new, true);
                    git_ok(&git, &["update-ref", "-d", &format!("refs/remotes/origin/{old}")]);
                    std::fs::create_dir_all(git.join(".git/refs/remotes/origin").join(old).parent().unwrap()).unwrap();
                    git_dated_ok(&git, T0 + 10, &["fetch", "-q", "origin"]);
                    assert_eq!(copies(&git), [format!("{old} {tip}")], "{what}: Git");
                }
                for n in 0..2 {
                    native_dated(T0 + 10 + n).fetch(&location(&dir), &Cancel::new(), None).unwrap();
                    let listed = if gets_the_folder && n == 0 { old } else { new };
                    assert_eq!(copies(&dir), [format!("{listed} {tip}")], "{what}, fetch {n}");
                    assert_eq!(git_ok(&dir, &["rev-parse", "mine@{upstream}"]).trim(), tip, "{what}, fetch {n}");
                    no_locks(&dir);
                }
            }
        }
    }
}

/// Beside two ordinary branches: what a failure left out and what it did is what the message says.
#[test]
fn a_failure_says_what_was_written_of_the_others() {
    if !one_file("a failure beside other branches") {
        return;
    }
    for (old, new) in NAMES {
        for step in ["delete-ref:packed-lock", "prune:both", "prune:files", "prune:old", "prune:loose"] {
            for is_pull in [false, true] {
                let what = format!("{old} to {new}, {step}, pull {is_pull}");
                let sb = Sandbox::new("fetch_respelled_others");
                let (server, dir) = renamed_on_the_server(&sb, old, new, true);
                let wanted = [new, "plain", "zebra"];
                for name in &wanted[1..] {
                    git_ok(&server, &["update-ref", &format!("refs/heads/{name}"), "main"]);
                }
                git_ok(&dir, &["config", "branch.mine.merge", &format!("refs/heads/{new}")]);
                let tip = git_ok(&server, &["rev-parse", "main"]).trim().to_string();
                set_failpoint(Some(Box::new(move |at| (at == step).then_some(false))));
                let git = native_dated(T0 + 10);
                let done = if is_pull {
                    git.pull(&location(&dir), None)
                } else {
                    git.fetch(&location(&dir), &Cancel::new(), None).map(|_| ())
                };
                set_failpoint(None);
                let left = copies(&dir);
                println!("OTHERS {what}: {left:?}\n  {:?}", done.as_ref().map_err(|error| format!("{error:#}")));
                if step == "prune:loose" {
                    done.unwrap();
                    assert_eq!(left.len(), 3, "{what}: {left:?}");
                    continue;
                }
                let said = format!("{:#}", done.unwrap_err());
                if step == "delete-ref:packed-lock" {
                    assert!(left.len() == 1 && left[0].starts_with(&format!("{old} ")), "{what}: {left:?} {said}");
                } else {
                    let line = |start: &str| {
                        let line = said.lines().find_map(|line| line.strip_prefix(start));
                        line.unwrap_or_else(|| panic!("{what}: {said}")).to_string()
                    };
                    let (up, open, there) = (
                        line("The references that are up to date: "),
                        line("The references not written: "),
                        line("The references to prune that are still there: "),
                    );
                    for name in wanted {
                        let is_there = left.contains(&format!("{name} {tip}"));
                        let full = format!("refs/remotes/origin/{name}");
                        assert_eq!(
                            (up.contains(&full), open.contains(&full)),
                            (is_there, !is_there),
                            "{what}: {left:?} {said}"
                        );
                    }
                    let is_there = left.iter().any(|line| line.starts_with(&format!("{old} ")));
                    assert_eq!(there.contains(&format!("origin/{old}")), is_there, "{what}: {left:?} {said}");
                }
                native_dated(T0 + 11).fetch(&location(&dir), &Cancel::new(), None).unwrap();
                assert_eq!(copies(&dir).len(), 3, "{what}, after the next fetch");
                no_locks(&dir);
            }
        }
    }
}

/// With a `reference-transaction` hook that name is left out and named, and its old copy stays. Everything else is fetched.
#[test]
fn with_a_hook_only_that_name_is_left_out() {
    if !one_file("the hook and a rename on the server") {
        return;
    }
    for (old, new) in NAMES {
        let sb = Sandbox::new("fetch_respelled_hook");
        let (server, dir) = renamed_on_the_server(&sb, old, new, true);
        git_ok(&server, &["update-ref", "refs/heads/plain", "main"]);
        git_dated_ok(&dir, T0 + 6, &["update-ref", "refs/remotes/origin/gone", "mine"]);
        let hook = dir.join(".git/hooks/reference-transaction");
        common::write_hook(&hook, "#!/bin/sh\ncat >>\"$(dirname \"$0\")/../heard\"\n").unwrap();
        let before = copies(&dir).into_iter().find(|line| line.starts_with(&format!("{old} "))).unwrap();
        let tip = git_ok(&server, &["rev-parse", "main"]).trim().to_string();
        let said = std::cell::RefCell::new(String::new());
        let hear = |progress: Progress| {
            if let Some(detail) = progress.detail {
                said.borrow_mut().push_str(&detail);
            }
        };
        native_dated(T0 + 10).fetch_with_progress(&location(&dir), Some(&hear), &Cancel::new(), None).unwrap();
        assert!(said.borrow().contains(&format!("Not fetched: refs/remotes/origin/{new}. ")), "{}", said.borrow());
        let mut wanted = vec![before, format!("plain {tip}")];
        wanted.sort();
        let mut left = copies(&dir);
        left.sort();
        assert_eq!(left, wanted);
        let heard = read_or_none(dir.join(".git/heard"));
        assert!(heard.contains("origin/plain") && heard.contains("origin/gone"), "{heard}");
        assert!(!heard.contains(&format!("origin/{new}")) && !heard.contains(&format!("origin/{old}")), "{heard}");
        // without the hook the next fetch does the rest
        std::fs::remove_file(&hook).unwrap();
        native_dated(T0 + 11).fetch(&location(&dir), &Cancel::new(), None).unwrap();
        assert!(copies(&dir).contains(&format!("{new} {tip}")) && copies(&dir).len() == 2, "{:?}", copies(&dir));
        no_locks(&dir);
    }
}

/// A folder of references that cannot be opened stops a fetch only when it matters: a branch that comes would be in it, at
/// it or above it where one file answers for two names, or the fetch prunes. Then nothing is changed, and the words name the
/// folder. Every other fetch goes on, as Git's does.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_opened_stops_a_fetch_only_when_it_matters() {
    use std::os::unix::fs::PermissionsExt;
    let mut wrong = Vec::new();
    // what is new at the server, the folder that is shut, whether the fetch prunes
    let rows = [
        ("nothing", "refs/heads/shut", false),
        ("a commit", "refs/heads/shut", false),
        ("a commit", "refs/remotes/origin/shut", false),
        ("a commit", "refs/tags/shut", false),
        ("the branch other", "refs/heads/shut", false),
        ("a history", "refs/heads/shut", false),
        ("the branch SHUT/new", "refs/remotes/origin/shut", false),
        ("the branch SHUT", "refs/remotes/origin/shut", false),
        ("the branch SHUT", "refs/remotes/origin/shut/deep", false),
        ("the branch SHUT-not", "refs/remotes/origin/shut", false),
        ("nothing", "refs/heads/shut", true),
        ("a commit", "refs/heads/shut", true),
    ];
    let probe = Sandbox::new("fetch_shut_folder_probe");
    std::fs::write(probe.path("a"), "").unwrap();
    let is_one = probe.path("A").exists();
    for (news, shut, prunes) in rows {
        let [ours, git] = [true, false].map(|is_ours| {
            let sb = Sandbox::new("fetch_shut_folder");
            let (server, dir) = (sb.path("server"), sb.path("repo"));
            for repo in [&server, &dir] {
                std::fs::create_dir_all(repo).unwrap();
                git_ok(repo, &["init", "-q", "--initial-branch=main"]);
                git_ok(repo, &["config", "user.name", COMMITTER.0]);
                git_ok(repo, &["config", "user.email", COMMITTER.1]);
            }
            git_dated_ok(&server, T0, &["commit", "-q", "--allow-empty", "-m", "one"]);
            git_ok(&dir, &["remote", "add", "origin", server.to_str().unwrap()]);
            git_ok(&dir, &["fetch", "-q", "origin"]);
            git_ok(&dir, &["update-ref", &format!("{shut}/in"), "origin/main"]);
            if prunes {
                git_ok(&dir, &["update-ref", "refs/remotes/origin/gone", "origin/main"]);
                git_ok(&dir, &["config", "fetch.prune", "true"]);
            }
            match news {
                "nothing" => {}
                "a history" => _ = git_ok(&server, &["switch", "-q", "--orphan", "new"]),
                _ => {
                    if let Some(name) = news.strip_prefix("the branch ") {
                        git_ok(&server, &["switch", "-q", "-c", name]);
                    }
                }
            }
            if news != "nothing" {
                git_dated_ok(&server, T0 + 1, &["commit", "-q", "--allow-empty", "-m", "two"]);
            }
            let before = git_ok(&dir, &["for-each-ref"]);
            let folder = dir.join(".git").join(shut);
            let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
            mode(0);
            let is_shut = std::fs::read_dir(&folder).is_err();
            let done = if is_ours {
                native_dated(T0 + 10).fetch(&location(&dir), &Cancel::new(), None).map_err(|error| format!("{error:#}"))
            } else {
                let out = git_dated_try(&dir, T0 + 10, &["fetch", "origin"]);
                if out.ok() { Ok(()) } else { Err(out.text()) }
            };
            mode(0o700);
            let after = git_ok(&dir, &["for-each-ref"]);
            (is_shut, done, before != after, after)
        });
        if !ours.0 {
            return common::not_run("this account opens every folder");
        }
        println!(
            "EVIDENCE|{news}, {shut}, prunes {prunes}|one file for two names: {is_one}|ours {:?}, changed {}|Git {:?}, changed {}",
            ours.1, ours.2, git.1, git.2
        );
        // (above the folder, at it or in it)
        let is_near = is_one && ["the branch SHUT", "the branch SHUT/new"].contains(&news);
        let is_right = if prunes || is_near {
            let branch = news.strip_prefix("the branch ").filter(|_| is_near).unwrap_or_default();
            let is_named =
                |text: &String| text.contains(shut) && text.contains(branch) && !text.contains("unable to access");
            ours.1.as_ref().is_err_and(is_named) && !ours.2
        } else {
            ours.1.is_ok() && git.1.is_ok() && ours.3 == git.3 && ours.2 == (news != "nothing")
        };
        if !is_right {
            wrong.push(format!("{news}, {shut}, prunes {prunes}: ours {ours:?}, Git {git:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What lies where the file of a branch would be, and is none: `topic` from the server comes, as with Git. And a file of
/// `Topic` that cannot be read, or is damaged: it stays as it is.
#[cfg(unix)]
#[test]
fn what_is_in_the_place_of_a_new_branch_counts_only_as_a_branch() {
    use std::os::unix::fs::PermissionsExt;
    let mut wrong = Vec::new();
    for there in ["Topic.lock", "topic.lock~", "Topic/", "Topic/deep/", "Topic/x.lock", "damaged", "no rights"] {
        let [ours, git] = [true, false].map(|is_ours| {
            let sb = Sandbox::new("fetch_in_the_place");
            let (server, dir) = (sb.path("server"), sb.path("repo"));
            for repo in [&server, &dir] {
                std::fs::create_dir_all(repo).unwrap();
                git_ok(repo, &["init", "-q", "--initial-branch=main"]);
                git_ok(repo, &["config", "user.name", COMMITTER.0]);
                git_ok(repo, &["config", "user.email", COMMITTER.1]);
            }
            git_dated_ok(&server, T0, &["commit", "-q", "--allow-empty", "-m", "one"]);
            git_ok(&dir, &["remote", "add", "origin", server.to_str().unwrap()]);
            git_ok(&dir, &["fetch", "-q", "origin"]);
            git_ok(&server, &["switch", "-q", "-c", "topic"]);
            git_dated_ok(&server, T0 + 1, &["commit", "-q", "--allow-empty", "-m", "two"]);
            let place = dir.join(".git/refs/remotes/origin");
            let file = place.join(if there.contains(' ') || there == "damaged" { "Topic" } else { there });
            std::fs::create_dir_all(if there.ends_with('/') { &file } else { file.parent().unwrap() }).unwrap();
            let content =
                if there == "damaged" { "junk\n".to_string() } else { git_ok(&dir, &["rev-parse", "origin/main"]) };
            if !there.ends_with('/') {
                std::fs::write(&file, &content).unwrap();
            }
            let mode = |mode| std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
            if there == "no rights" {
                mode(0);
            }
            let done = if is_ours {
                native_dated(T0 + 10).fetch(&location(&dir), &Cancel::new(), None).map_err(|error| format!("{error:#}"))
            } else {
                let out = git_dated_try(&dir, T0 + 10, &["fetch", "origin"]);
                if out.ok() { Ok(()) } else { Err(out.text()) }
            };
            if there == "no rights" {
                mode(0o600);
            }
            let is_kept = there.ends_with('/') || std::fs::read_to_string(&file).is_ok_and(|now| now == content);
            (done, is_kept, git_ok(&dir, &["for-each-ref"]))
        });
        println!("EVIDENCE|{there}|ours {:?}, kept {}|Git {:?}, kept {}", ours.0, ours.1, git.0, git.1);
        if (ours.0.is_ok(), ours.1, &ours.2) != (git.0.is_ok(), git.1, &git.2) || !ours.1 {
            wrong.push(format!("{there}: ours {ours:?}, Git {git:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
