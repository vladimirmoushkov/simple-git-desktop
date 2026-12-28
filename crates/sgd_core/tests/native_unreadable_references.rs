//! A reference that is there and cannot be read is never "no such reference": a fetch would take the branch for a new one and
//! overwrite what the refspec forbids to overwrite. Git's fetch ends there and changes nothing, and so does ours: with a
//! `packed-refs` that cannot be read, also when that begins in the middle of the fetch (on Windows another program can hold the
//! file), and with a file below `refs/` that is empty, has no id or cannot be opened.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::{rename_branch, set_failpoint};
use sgd_core::{Cancel, RepositoryLocation};
use std::path::{Path, PathBuf};
use support::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Way {
    Fetch,
    /// The fetch inside a pull.
    Pull,
}

/// A server that rewrote `main`, deleted `gone` and has two new branches, and a clone that has both as they were. `rule`: the fetch refspec.
fn rewritten(sandbox: &Sandbox, rule: &str, hook: bool, prune: bool) -> PathBuf {
    let (server, clone) = (sandbox.path("server"), sandbox.path("clone"));
    std::fs::create_dir_all(&server).unwrap();
    git_ok(&server, &["init", "-q", "--initial-branch=main"]);
    write(&server, "f", "one\n");
    git_ok(&server, &["add", "f"]);
    git_dated_ok(&server, T0, &["commit", "-q", "-m", "one"]);
    git_ok(&server, &["branch", "gone"]);
    git_ok(server.parent().unwrap(), &["clone", "-q", "server", "clone"]);
    git_ok(&clone, &["config", "remote.origin.fetch", rule]);
    git_ok(&clone, &["config", "fetch.prune", if prune { "true" } else { "false" }]);
    git_ok(&clone, &["pack-refs", "--all"]);
    git_ok(&server, &["branch", "-D", "gone"]);
    git_dated_ok(&server, T0 + 60, &["commit", "-q", "--amend", "-m", "rewritten"]);
    git_ok(&server, &["branch", "a-new-one"]);
    git_ok(&server, &["branch", "new"]);
    if hook {
        let file = clone.join(".git/hooks/reference-transaction");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    clone
}

fn references(d: &Path) -> String {
    git_ok(d, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

fn ours(at: &RepositoryLocation, way: Way) -> Result<(), String> {
    let git = native();
    match way {
        Way::Fetch => git.fetch(at, &Cancel::new(), None),
        Way::Pull => git.pull_with_progress(at, None, &Cancel::new(), None).map(|_| ()),
    }
    .map_err(|error| format!("{error:#}"))
}

/// Puts a folder in the place of `packed-refs`, which nobody can read as a file; the answer takes it away again.
fn hide(clone: &Path) -> impl Fn() + use<> {
    let (file, aside) = (clone.join(".git/packed-refs"), clone.join(".git/aside"));
    std::fs::rename(&file, &aside).unwrap();
    std::fs::create_dir(&file).unwrap();
    move || {
        assert!(file.is_dir(), "nothing was written in its place");
        std::fs::remove_dir(&file).unwrap();
        std::fs::rename(&aside, &file).unwrap();
    }
}

/// Git stops at a `packed-refs` that is a folder. Not on Windows: Git for Windows (2.56 on GitHub's computers) takes it for no
/// file, fetches, and writes every branch as a new one. The engine must stop there, too, or it would do the same.
fn git_stops(clone: &Path, what: &str) {
    if cfg!(unix) {
        let theirs = git_try(clone, &["fetch", "--atomic"]);
        assert!(!theirs.ok() && theirs.text().contains("packed-refs"), "{what}: {}", theirs.text());
    }
}

const RULES: [&str; 2] = ["refs/heads/*:refs/remotes/origin/*", "+refs/heads/*:refs/remotes/origin/*"];

/// Every rule, way, hook and prune.
fn cases() -> Vec<(&'static str, Way, bool, bool)> {
    let mut cases = Vec::new();
    for rule in RULES {
        for way in [Way::Fetch, Way::Pull] {
            for (hook, prune) in [(false, false), (false, true), (true, false), (true, true)] {
                cases.push((rule, way, hook, prune));
            }
        }
    }
    cases
}

#[test]
fn a_fetch_that_cannot_read_packed_refs_changes_nothing() {
    let mut failures = Vec::new();
    for (rule, way, hook, prune) in cases() {
        for from_the_start in [true, false] {
            let what = format!("{rule}, {way:?}, hook {hook}, prune {prune}, from the start {from_the_start}");
            let sandbox = Sandbox::new("unreadable_packed");
            let clone = rewritten(&sandbox, rule, hook, prune);
            let before = references(&clone);
            let answer = if from_the_start {
                // (a repository that was opened before: the first look is that of the write)
                let at = location(&clone);
                let back = hide(&clone);
                git_stops(&clone, &what);
                let answer = ours(&at, way);
                back();
                answer
            } else {
                let back = std::rc::Rc::new(std::cell::RefCell::new(None));
                let (at_step, folder) = (back.clone(), clone.clone());
                set_failpoint(Some(Box::new(move |step: &str| {
                    if step == "fetch:references" {
                        *at_step.borrow_mut() = Some(hide(&folder));
                    }
                    None
                })));
                let answer = ours(&location(&clone), way);
                set_failpoint(None);
                back.borrow_mut().take().expect("the step was met")();
                answer
            };
            if !answer.as_ref().is_err_and(|error| error.contains("packed-refs")) {
                failures.push(format!("{what}: {answer:?}"));
            }
            if references(&clone) != before {
                failures.push(format!("{what}: references were written"));
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn a_fetch_beside_a_reference_file_that_cannot_be_read_changes_nothing() {
    let name = "refs/remotes/origin/main";
    // (a pull prunes before it writes, as Git does)
    let others = |clone: &Path| -> Vec<String> {
        let all = references(clone);
        all.lines().filter(|line| !line.contains(name) && !line.contains("/gone ")).map(str::to_string).collect()
    };
    let mut failures = Vec::new();
    for (rule, way, hook, prune) in cases() {
        for damage in ["empty", "no id", "closed"] {
            let what = format!("{rule}, {way:?}, hook {hook}, prune {prune}, {damage}");
            let sandbox = Sandbox::new("unreadable_loose");
            let clone = rewritten(&sandbox, rule, hook, prune);
            let id = git_ok(&clone, &["rev-parse", name]);
            let Some((file, text)) = damaged(&clone, name, damage, &id) else { continue };
            let before = others(&clone);
            assert!(!git_try(&clone, &["fetch", "--atomic"]).ok(), "{what}: Git");
            let answer = ours(&location(&clone), way);
            if !answer.as_ref().is_err_and(|error| error.contains(name)) {
                failures.push(format!("{what}: {answer:?}"));
            }
            if others(&clone) != before {
                failures.push(format!("{what}: other references were written"));
            }
            open(&file);
            if std::fs::read_to_string(&file).unwrap() != text {
                failures.push(format!("{what}: overwritten"));
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// Under the locks the fetch looks again: at each reference, or at all of them at once when there are many.
#[test]
fn packed_refs_that_cannot_be_read_under_the_locks_stop_the_fetch_before_it_writes() {
    for many in [false, true] {
        for (way, hook) in [(Way::Fetch, false), (Way::Fetch, true), (Way::Pull, false), (Way::Pull, true)] {
            let what = format!("many {many}, {way:?}, hook {hook}");
            let sandbox = Sandbox::new("unreadable_locked");
            let clone = rewritten(&sandbox, RULES[1], hook, false);
            if many {
                let server = sandbox.path("server");
                let id = git_ok(&server, &["rev-parse", "main"]);
                for number in 0..120 {
                    std::fs::write(server.join(format!(".git/refs/heads/n{number}")), &id).unwrap();
                }
            }
            let before = references(&clone);
            let back = std::rc::Rc::new(std::cell::RefCell::new(None));
            let (at_step, folder) = (back.clone(), clone.clone());
            set_failpoint(Some(Box::new(move |step: &str| {
                if step == "fetch:locked" {
                    *at_step.borrow_mut() = Some(hide(&folder));
                }
                None
            })));
            let answer = ours(&location(&clone), way);
            set_failpoint(None);
            back.borrow_mut().take().unwrap_or_else(|| panic!("{what}: the step was not met"))();
            let error = answer.expect_err(&what);
            assert!(error.contains("packed-refs"), "{what}: {error}");
            assert_eq!(references(&clone), before, "{what}");
        }
    }
}

/// The link to the remote's default branch, which every fetch looks at: Git writes nothing, whatever `followRemoteHEAD` says.
#[test]
fn a_fetch_beside_a_damaged_remote_head_writes_nothing() {
    let name = "refs/remotes/origin/HEAD";
    let others = |clone: &Path| -> Vec<String> {
        references(clone).lines().filter(|line| !line.contains(name)).map(str::to_string).collect()
    };
    let mut failures = Vec::new();
    for follow in ["create", "always", "never"] {
        for (way, hook) in [(Way::Fetch, false), (Way::Fetch, true), (Way::Pull, false), (Way::Pull, true)] {
            for damage in ["empty", "no id", "closed"] {
                let what = format!("{follow}, {way:?}, hook {hook}, {damage}");
                let sandbox = Sandbox::new("unreadable_head");
                let clone = rewritten(&sandbox, RULES[1], hook, false);
                git_ok(&clone, &["config", "remote.origin.followRemoteHEAD", follow]);
                let before = others(&clone);
                let Some((file, text)) = damaged(&clone, name, damage, "ref: refs/remotes/origin/main\n") else {
                    continue;
                };
                let arguments: &[&str] = if way == Way::Fetch { &["fetch", "--atomic"] } else { &["fetch"] };
                assert!(!git_try(&clone, arguments).ok(), "{what}: Git");
                assert_eq!(others(&clone), before, "{what}: Git");
                let answer = ours(&location(&clone), way);
                if !answer.as_ref().is_err_and(|error| error.contains(name)) {
                    failures.push(format!("{what}: {answer:?}"));
                }
                if others(&clone) != before {
                    failures.push(format!("{what}: references were written"));
                }
                open(&file);
                if std::fs::read_to_string(&file).unwrap() != text {
                    failures.push(format!("{what}: overwritten"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// Neither is damage: a name whose folder is a reference (and the other way round), and a link that leads nowhere.
#[test]
fn a_name_in_the_way_and_a_link_that_leads_nowhere_are_told_as_git_tells_them() {
    for (there, new) in [("a", "a/b"), ("a/b", "a")] {
        for packed in [false, true] {
            for (way, hook) in [(Way::Fetch, false), (Way::Fetch, true), (Way::Pull, false), (Way::Pull, true)] {
                let what = format!("{there} there, {new} new, packed {packed}, {way:?}, hook {hook}");
                let sandbox = Sandbox::new("in_the_way");
                let clone = rewritten(&sandbox, RULES[1], hook, false);
                let name = format!("refs/remotes/origin/{there}");
                git_ok(&clone, &["update-ref", &name, "HEAD"]);
                if packed {
                    git_ok(&clone, &["pack-refs", "--all"]);
                }
                git_ok(&sandbox.path("server"), &["branch", new]);
                let before = references(&clone);
                let error = ours(&location(&clone), way).expect_err(&what);
                assert!(error.contains("exists; cannot create 'refs/remotes/origin/"), "{what}: {error}");
                assert!(!error.contains("cannot be read"), "{what}: {error}");
                let theirs = git_try(&clone, &["fetch", "--atomic"]);
                assert!(
                    theirs.text().contains("exists; cannot create 'refs/remotes/origin/"),
                    "{what}: {}",
                    theirs.text()
                );
                assert!(references(&clone).contains(&name), "{what}");
                if way == Way::Fetch {
                    assert_eq!(references(&clone), before, "{what}");
                }
            }
        }
    }
    let sandbox = Sandbox::new("leads_nowhere");
    let clone = rewritten(&sandbox, RULES[1], false, false);
    let file = clone.join(".git/refs/remotes/origin/other");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "ref: refs/remotes/origin/none\n").unwrap();
    git_ok(&sandbox.path("server"), &["branch", "other"]);
    ours(&location(&clone), Way::Fetch).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "ref: refs/remotes/origin/none\n");
    assert!(!clone.join(".git/refs/remotes/origin/none").exists());
}

/// Gives the reference a file that cannot be read, and what it holds. None: here everything can be read.
fn damaged(clone: &Path, name: &str, damage: &str, id: &str) -> Option<(PathBuf, String)> {
    let file = clone.join(".git").join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let text = match damage {
        "empty" => "",
        "no id" => "no id\n",
        _ => id,
    };
    std::fs::write(&file, text).unwrap();
    (damage != "closed" || close(&file)).then(|| (file, text.to_string()))
}

/// Takes the right to read the file; false when that keeps nobody from reading it (Windows, the superuser).
fn close(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    std::fs::read(file).is_err()
}

fn open(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let _ = file;
}

/// A branch that is only in a `packed-refs` that cannot be read is not called missing when it is deleted, renamed or switched to,
/// and no new one gets its name. Git names the file, and nothing is changed.
#[test]
fn a_packed_branch_is_not_called_missing_when_packed_refs_cannot_be_read() {
    let sandbox = Sandbox::new("unreadable_packed_branch");
    let work = sandbox.path("work");
    std::fs::create_dir_all(&work).unwrap();
    git_ok(&work, &["init", "-q", "--initial-branch=main"]);
    write(&work, "f", "one\n");
    git_ok(&work, &["add", "f"]);
    git_dated_ok(&work, T0, &["commit", "-q", "-m", "one"]);
    git_ok(&work, &["branch", "late"]);
    git_ok(&work, &["pack-refs", "--all"]);
    // (`main` has a file of its own then)
    write(&work, "f", "two\n");
    git_dated_ok(&work, T0 + 60, &["commit", "-q", "-a", "-m", "two"]);
    let (git, at, cancel) = (native(), location(&work), Cancel::new());
    let (before, file) = (references(&work), work.join(".git/packed-refs"));
    let mut failures = Vec::new();
    let mut cases = 0;
    for damage in ["a folder", "closed"] {
        for (operation, theirs) in [
            ("delete", &["branch", "-d", "late"][..]),
            ("rename", &["branch", "-m", "late", "later"]),
            ("switch", &["switch", "late"]),
            ("new branch", &["branch", "late"]),
        ] {
            let back: Box<dyn Fn()> = match damage {
                "a folder" => Box::new(hide(&work)),
                _ if close(&file) => Box::new(|| open(&file)),
                // (nobody can be kept from reading it here)
                _ => continue,
            };
            cases += 1;
            if cfg!(unix) {
                let theirs = git_try(&work, theirs);
                assert!(!theirs.ok() && theirs.text().contains("packed-refs"), "{operation}: {}", theirs.text());
            }
            let answer = match operation {
                "delete" => git.delete_branch(&at, "late"),
                "rename" => rename_branch(&git, &at, "late", "later", &cancel),
                "switch" => git.switch(&at, "late", None, &cancel),
                _ => git.create_branch(&at, "late"),
            };
            back();
            let answer = answer.map_err(|error| format!("{error:#}"));
            let is_named =
                answer.as_ref().is_err_and(|said| said.contains("packed-refs") && !said.contains("not found"));
            let head = git_ok(&work, &["symbolic-ref", "HEAD"]);
            if !is_named
                || references(&work) != before
                || head.trim() != "refs/heads/main"
                || !lock_files(&work).is_empty()
            {
                failures.push(format!("{operation}, {damage}: {answer:?}, {head}, {:?}", lock_files(&work)));
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
    assert!(cases >= 4, "{cases}");
}

/// Beside negative rules, with one branch to delete that they do not cover (`gone`), one they keep, and a local branch under the
/// server's name: nothing goes while `packed-refs`, or one that would go, cannot be read.
#[test]
fn a_prune_beside_negative_rules_deletes_nothing_when_a_reference_cannot_be_read() {
    let mut failures = Vec::new();
    for way in [Way::Fetch, Way::Pull] {
        for hook in [false, true] {
            for (case, damage) in [("packed-refs", None), ("an empty file", Some("")), ("no id", Some("junk\n"))] {
                let what = format!("{case}, {way:?}, hook {hook}");
                let sandbox = Sandbox::new("unreadable_negative");
                let clone = rewritten(&sandbox, "+refs/heads/*:refs/remotes/origin/*", hook, true);
                for rule in ["+refs/heads/kept:refs/heads/kept", "^refs/heads/kept"] {
                    git_ok(&clone, &["config", "--add", "remote.origin.fetch", rule]);
                }
                git_ok(&sandbox.path("server"), &["branch", "kept"]);
                git_ok(&clone, &["branch", "kept"]);
                git_ok(&clone, &["update-ref", "refs/remotes/origin/kept", "HEAD"]);
                git_ok(&clone, &["update-ref", "refs/remotes/origin/also-gone", "HEAD"]);
                git_ok(&clone, &["pack-refs", "--all"]);
                let before = references(&clone);
                let at = location(&clone);
                let broken = clone.join(".git/refs/remotes/origin/gone");
                let answer = match damage {
                    None => {
                        let back = hide(&clone);
                        git_stops(&clone, &what);
                        let answer = ours(&at, way);
                        back();
                        answer
                    }
                    Some(text) => {
                        write(&clone, ".git/refs/remotes/origin/gone", text);
                        let theirs = git_try(&clone, &["fetch", "--atomic"]);
                        assert!(!theirs.ok(), "{what}: {}", theirs.text());
                        let answer = ours(&at, way);
                        std::fs::remove_file(&broken).unwrap();
                        answer
                    }
                };
                let named = if damage.is_some() { "refs/remotes/origin/gone" } else { "packed-refs" };
                if !answer.as_ref().is_err_and(|error| error.contains(named)) {
                    failures.push(format!("{what}: {answer:?}"));
                }
                if references(&clone) != before {
                    failures.push(format!("{what}: references changed"));
                }
                // and with everything readable, only the one that no rule keeps
                ours(&at, Way::Fetch).unwrap();
                let after = references(&clone);
                assert!(!after.contains("origin/gone ") && !after.contains("origin/also-gone "), "{what}: {after}");
                assert!(after.contains("refs/heads/kept ") && after.contains("origin/kept "), "{what}: {after}");
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// All of this on a disk where one file can have two names: there a fetch compares the names before it writes.
#[test]
fn where_capitals_do_not_count() {
    common::again_where_capitals_do_not_count(&[]);
}
