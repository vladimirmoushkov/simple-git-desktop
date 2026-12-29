//! Windows: another program holds `packed-refs` or a remote-tracking branch's file open and shares nothing (an editor, a virus
//! scanner). Held for a moment, a fetch waits and succeeds; held for good, it is refused, and nothing has changed. The same moment
//! for `HEAD`, the configuration and the index, with reads and small writes.
#![cfg(windows)]

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::rename_branch;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::*;

/// As long as a virus scanner looks at a small file.
const MOMENT: Duration = Duration::from_millis(30);

/// Longer than libgit2 waits by itself, and shorter than an operation does.
const LONGER: Duration = Duration::from_millis(400);

/// Opens the file without sharing it, and closes it after `time` on a thread of its own.
fn hold(file: &Path, time: Duration) -> std::thread::JoinHandle<()> {
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(file).unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(time);
        drop(held);
    })
}

/// A clone whose references are packed, but `main` and `origin/main`, which have files of their own; the server is ahead.
fn behind(sandbox: &Sandbox) -> PathBuf {
    let (server, clone) = (sandbox.path("server"), sandbox.path("clone"));
    std::fs::create_dir_all(&server).unwrap();
    git_ok(&server, &["init", "-q", "--initial-branch=main"]);
    write(&server, "f", "one\n");
    git_ok(&server, &["add", "f"]);
    git_dated_ok(&server, T0, &["commit", "-q", "-m", "one"]);
    git_ok(server.parent().unwrap(), &["clone", "-q", "server", "clone"]);
    git_ok(&clone, &["pack-refs", "--all"]);
    write(&server, "f", "two\n");
    git_dated_ok(&server, T0 + 60, &["commit", "-q", "-a", "-m", "two"]);
    let id = git_ok(&clone, &["rev-parse", "HEAD"]);
    for name in ["refs/heads/main", "refs/remotes/origin/main"] {
        let file = clone.join(".git").join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, &id).unwrap();
    }
    clone
}

fn references(d: &Path) -> String {
    git_ok(d, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

#[test]
fn a_fetch_waits_for_a_file_held_for_a_moment_and_is_refused_when_it_stays_held() {
    let mut wrong = Vec::new();
    for name in ["packed-refs", "refs/remotes/origin/main"] {
        for (time, works) in [(MOMENT, true), (Duration::from_secs(8), false)] {
            let sandbox = Sandbox::new("held_fetch");
            let clone = behind(&sandbox);
            let before = references(&clone);
            let (git, at) = (native(), location(&clone));
            let holder = hold(&clone.join(".git").join(name), time);
            let answer = git.fetch(&at, &Cancel::new(), None).map_err(|error| format!("{error:#}"));
            holder.join().unwrap();
            let (same, locks) = (references(&clone) == before, lock_files(&clone));
            evidence("held references", format!("fetch, {name}, {time:?}: {answer:?}"));
            // (a file that is only held is not damaged)
            let said = answer.as_ref().err().map_or("", String::as_str);
            let is_named = works || said.contains(name) && said.contains("another pro") && !said.contains("damaged");
            if answer.is_ok() != works || same == works || !is_named || !locks.is_empty() {
                wrong.push(format!("{name}, {time:?}: {answer:?}, references unchanged: {same}, {locks:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Each file of the Git folder, held when the operation begins.
#[test]
fn reads_and_writes_wait_for_a_file_held_for_a_moment() {
    let mut wrong = Vec::new();
    let names = ["packed-refs", "refs/heads/main", "refs/remotes/origin/main", "HEAD", "config", "index"];
    for (name, time) in names.into_iter().flat_map(|name| [(name, MOMENT), (name, LONGER)]) {
        for operation in ["open", "status", "branches", "details", "tips", "new branch", "switch", "stage", "commit"] {
            let sandbox = Sandbox::new("held_moment");
            let clone = behind(&sandbox);
            git_ok(&clone, &["config", "user.name", COMMITTER.0]);
            git_ok(&clone, &["config", "user.email", COMMITTER.1]);
            write(&clone, "f", "mine\n");
            git_ok(&clone, &["add", "f"]);
            let (git, at, cancel) = (native(), location(&clone), Cancel::new());
            let mut changes = Vec::new();
            match operation {
                "switch" => drop(git_ok(&clone, &["branch", "side"])),
                "stage" => {
                    write(&clone, "f", "mine, and more\n");
                    changes = native().status(&at).unwrap().changes;
                }
                _ => {}
            }
            let holder = hold(&clone.join(".git").join(name), time);
            let answer = match operation {
                "open" => git.open(&clone).map(drop),
                "status" => git.status(&at).map(|status| assert_eq!(status.changes.len(), 1)),
                "branches" => git.read_inventory(&at, None).map(drop),
                "details" => git.read_branch_details(&at, &cancel).map(|details| {
                    let follows = &details.tracking["main"];
                    assert_eq!((follows.upstream.as_str(), follows.ahead), ("origin/main", Some(0)));
                }),
                "tips" => git.list_branch_tips(&at).map(|tips| assert_eq!(tips.len(), 2)),
                // (as the app asks for a write: `native_write` alone is without the wait that comes before it)
                "new branch" => git.create_branch(&at, "new"),
                "switch" => git.switch(&at, "side", None, &cancel),
                "stage" => git.stage(&at, &changes),
                _ => git.commit(&at, "mine", None, None, &cancel),
            };
            holder.join().unwrap();
            let (answer, locks) = (answer.map_err(|error| format!("{error:#}")), lock_files(&clone));
            evidence("held references", format!("{operation}, {name}, {time:?}: {answer:?}"));
            if answer.is_err() || !locks.is_empty() {
                wrong.push(format!("{operation}, {name}, {time:?}: {answer:?}, {locks:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The file of `origin/topic` is held from the moment the push begins to send, for a time or until the push has ended. The
/// remote has the commits then: the push waits for the file, and when it stays held, it goes well all the same and says what is
/// not noted here.
#[test]
fn a_push_waits_for_the_reference_it_notes_and_says_so_when_it_stays_held() {
    let mut wrong = Vec::new();
    for time in [Some(MOMENT), Some(LONGER), None] {
        let sandbox = Sandbox::new("held_push");
        let clone = behind(&sandbox);
        // (a push into a repository with a working tree is refused)
        git_ok(clone.parent().unwrap(), &["clone", "-q", "--bare", "server", "bare.git"]);
        git_ok(&clone, &["remote", "set-url", "origin", sandbox.path("bare.git").to_str().unwrap()]);
        git_ok(&clone, &["switch", "-q", "-c", "topic"]);
        git_ok(&clone, &["push", "-q", "--set-upstream", "origin", "topic"]);
        write(&clone, "f", "three\n");
        git_dated_ok(&clone, T0 + 120, &["commit", "-q", "-a", "-m", "three"]);
        let file = clone.join(".git/refs/remotes/origin/topic");
        let before = std::fs::read_to_string(&file).unwrap();
        let (until_the_end, end) = std::sync::mpsc::channel::<()>();
        let end = std::cell::Cell::new(Some(end));
        let holder = std::cell::RefCell::new(None);
        let progress = |progress: sgd_core::Progress| {
            if progress.phase == "Writing objects" {
                holder.borrow_mut().get_or_insert_with(|| {
                    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
                    let end = end.take().unwrap();
                    std::thread::spawn(move || {
                        // (it ends when the other side is dropped, too)
                        let _ = end.recv_timeout(time.unwrap_or(Duration::from_secs(60)));
                        drop(held);
                    })
                });
            }
        };
        let at = location(&clone);
        let said = native().push_noticing(&at, "topic", None, Some(&progress), &Cancel::new(), None);
        let said = said.map_err(|error| format!("{error:#}"));
        drop(until_the_end);
        let Some(holder) = holder.take() else {
            wrong.push(format!("{time:?}: the push ended before it sent anything: {said:?}"));
            continue;
        };
        holder.join().unwrap();
        evidence("held references", format!("push, {time:?}: {said:?}"));
        let id = head_id(&clone);
        let there = git_ok(&sandbox.path("bare.git"), &["rev-parse", "topic"]);
        let noted = std::fs::read_to_string(&file).unwrap();
        let is_right = match (&said, time.is_some()) {
            (Ok(said), true) => said.is_empty() && noted.trim() == id,
            (Ok(said), false) => {
                said.len() == 1 && said[0].contains("could not note it for origin/topic (") && noted == before
            }
            (Err(_), _) => false,
        };
        if !is_right || there.trim() != id || !lock_files(&clone).is_empty() {
            wrong.push(format!("{time:?}: {said:?}, noted {noted:?}, {:?}", lock_files(&clone)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The file of a branch that is not checked out: no list goes on without the branch, as if it were deleted, and afterwards it
/// is there again.
#[test]
fn a_list_never_leaves_out_a_branch_that_is_held() {
    let mut wrong = Vec::new();
    for name in ["refs/heads/side", "refs/remotes/origin/main"] {
        let sandbox = Sandbox::new("held_other_branch");
        let clone = behind(&sandbox);
        git_ok(&clone, &["branch", "side"]);
        let (git, at, cancel) = (native(), location(&clone), Cancel::new());
        let parts = sgd_core::BranchParts { details: true, tips: true };
        let good = git.read_branches(&at, parts, &cancel).unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(clone.join(".git").join(name)).unwrap();
        let mut answers = vec![
            ("all parts", git.read_branches(&at, parts, &cancel).map(drop)),
            ("details", git.read_branch_details(&at, &cancel).map(drop)),
            ("tips", git.list_branch_tips(&at).map(drop)),
        ];
        if name.starts_with("refs/heads/") {
            answers.push(("branches", git.read_inventory(&at, None).map(drop)));
        }
        for (part, answer) in answers {
            evidence("held references", format!("another branch, {part}, {name}: {answer:?}"));
            if !answer.is_err_and(|error| sgd_core::busy(&error).is_some_and(|busy| busy.reason.contains(name))) {
                wrong.push(format!("{part}, {name}"));
            }
        }
        // the first opening has no older list: it opens as far as it can
        let first = native();
        let at_first = first.open(&clone).unwrap();
        let shown = first.status(&at_first).or_else(|error| first.status_without_changes(&at_first, error)).unwrap();
        evidence("held references", format!("another branch, first opening, {name}: {shown:?}"));
        assert_eq!((shown.branch.as_deref(), shown.upstream.as_deref()), (Some("main"), Some("origin/main")), "{name}");
        drop(held);
        let again = git.read_branches(&at, parts, &cancel).unwrap();
        assert_eq!((again.tips, again.details), (good.tips, good.details), "{name}");
        assert_eq!(again.inventory.branches, good.inventory.branches, "{name}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A branch whose file is damaged for good is left out, as Git does. One that is only held beside it is waited for, and as
/// long as it is held there is no list without it, and no count of what would be lost. (libgit2 makes the list with a name
/// like `\u{fc}ber` in it.)
#[test]
fn a_damaged_branch_is_left_out_of_a_list_and_a_held_one_is_waited_for() {
    use sgd_core::kept_commits::count_kept_commits;
    let mut wrong = Vec::new();
    for name in ["side", "\u{fc}ber"] {
        let sandbox = Sandbox::new("held_beside_damaged");
        let clone = behind(&sandbox);
        for branch in [name, "broken", "feature/x"] {
            git_ok(&clone, &["branch", branch]);
        }
        let place = clone.join(".git").join("refs").join("heads");
        std::fs::write(place.join("broken"), "junk\n").unwrap();
        let (at, cancel) = (location(&clone), Cancel::new());
        let list = || {
            let found =
                native().read_inventory(&at, None).map_err(|error| (sgd_core::busy(&error).is_some(), error))?;
            Ok::<_, (bool, anyhow::Error)>(found.branches.iter().map(|one| one.name.clone()).collect::<Vec<_>>())
        };
        let mut all = vec!["feature/x".to_string(), "main".to_string(), name.to_string()];
        all.sort();
        let mut check = |what: &str, answer: Result<Vec<String>, (bool, anyhow::Error)>, right: bool| {
            evidence("held references", format!("beside a damaged one, {name}, {what}: {answer:?}"));
            if !right {
                wrong.push(format!("{name}, {what}: {answer:?}"));
            }
        };
        let answer = list();
        let right = answer.as_ref().is_ok_and(|found| *found == all);
        check("nothing is held", answer, right);

        for time in [MOMENT, LONGER] {
            let holder = hold(&place.join(name), time);
            let answer = list();
            holder.join().unwrap();
            let right = answer.as_ref().is_ok_and(|found| *found == all);
            check(&format!("held for {time:?}"), answer, right);
        }

        let share_nothing = |path: &Path, flags: u32| {
            std::fs::OpenOptions::new().read(true).share_mode(0).custom_flags(flags).open(path).unwrap()
        };
        let held = share_nothing(&place.join(name), 0);
        let answer = list();
        let right = answer.as_ref().is_err_and(|(is_busy, error)| *is_busy && format!("{error:#}").contains(name));
        check("held for good", answer, right);
        let entry = sgd_core::SubmoduleEntry {
            path: "clone".into(),
            recorded: String::new(),
            directory: clone.clone(),
            git_directory: Some(clone.join(".git")),
            head: None,
            branch: None,
            stamp: None,
            linked: false,
        };
        // (a damaged one ends the counts, too)
        std::fs::remove_file(place.join("broken")).unwrap();
        let counts = || {
            [
                count_kept_commits(&clone.join(".git"), 9, &cancel).map(|count| format!("{count:?}")).ok(),
                native().count_unreferenced_commits(&entry, &cancel).ok().flatten().map(|count| count.to_string()),
            ]
        };
        let shown = |counts: &[Option<String>; 2]| Ok(counts.iter().flatten().cloned().collect());
        let while_held = counts();
        drop(held);
        check("the counts of what would be lost", shown(&while_held), while_held == [None, None]);
        let free = counts();
        check("the counts, free again", shown(&free), free.iter().all(Option::is_some));

        // a whole folder of branches (FILE_FLAG_BACKUP_SEMANTICS opens one): all of them or no list
        let held = share_nothing(&place.join("feature"), 0x0200_0000);
        let is_shut = std::fs::read_dir(place.join("feature")).is_err();
        let answer = list();
        drop(held);
        let right = answer.as_ref().map_or(is_shut, |found| *found == all);
        check(&format!("the folder is held, and cannot be listed: {is_shut}"), answer, right);
        let answer = list();
        let right = answer.as_ref().is_ok_and(|found| *found == all);
        check("free again", answer, right);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `Topic` and `topic` have one file here. A branch whose file is held when the names are compared is a branch as well: what
/// the server calls `topic` is not written over it, no local branch gets its place, and its folder no other capitals.
#[test]
fn a_held_branch_is_not_written_over_by_one_that_differs_only_in_capitals() {
    let mut wrong = Vec::new();
    for time in [MOMENT, LONGER, Duration::from_secs(8)] {
        for (held, what) in [
            ("refs/remotes/origin/Topic", "fetch"),
            ("refs/heads/Topic", "new branch"),
            ("refs/heads/Topic", "rename"),
            ("refs/heads/Feature/y", "respell"),
        ] {
            let sandbox = Sandbox::new("held_other_capitals");
            let clone = behind(&sandbox);
            git_ok(&sandbox.path("server"), &["branch", "topic"]);
            for name in
                ["refs/remotes/origin/Topic", "refs/heads/Topic", "refs/heads/Feature/x", "refs/heads/Feature/y"]
            {
                git_ok(&clone, &["update-ref", name, "HEAD"]);
            }
            let file = clone.join(".git").join(held);
            assert!(file.with_file_name(file.file_name().unwrap().to_ascii_lowercase()).exists(), "one file for both");
            let before = references(&clone);
            let own = before.lines().find(|line| line.starts_with(&format!("{held} "))).unwrap().to_string();
            let (git, at, cancel) = (native(), location(&clone), Cancel::new());
            let holder = hold(&file, time);
            let answer = match what {
                "fetch" => git.fetch(&at, &cancel, None),
                "new branch" => git.create_branch(&at, "topic"),
                "rename" => rename_branch(&git, &at, "Feature/x", "topic", &cancel),
                _ => rename_branch(&git, &at, "Feature/x", "feature/x", &cancel),
            };
            holder.join().unwrap();
            let (answer, after) = (answer.map_err(|error| format!("{error:#}")), references(&clone));
            evidence("held references", format!("other capitals, {what}, {held}, {time:?}: {answer:?}, then {after}"));
            let is_kept = after.lines().any(|line| line == own);
            // (a fetch may give `topic` a place where both names have one)
            if !is_kept || what != "fetch" && (answer.is_ok() || after != before) || !lock_files(&clone).is_empty() {
                wrong.push(format!("{what}, {held}, {time:?}: {answer:?}, {after}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The same files held until the operation has answered: it is refused and has changed nothing, or it did not need the file. A refusal
/// names the file and says that another program holds it, and nothing that followed from that.
#[test]
fn a_file_that_stays_held_is_not_called_damaged() {
    let mut wrong = Vec::new();
    for name in ["packed-refs", "refs/heads/main", "HEAD", "config", "index"] {
        for operation in
            ["open", "status", "branches", "all parts", "details", "tips", "new branch", "switch", "commit"]
        {
            let sandbox = Sandbox::new("held_for_good");
            let clone = behind(&sandbox);
            git_ok(&clone, &["config", "user.name", COMMITTER.0]);
            git_ok(&clone, &["config", "user.email", COMMITTER.1]);
            git_ok(&clone, &["branch", "side"]);
            write(&clone, "f", "mine\n");
            git_ok(&clone, &["add", "f"]);
            let before = references(&clone);
            let (git, at, cancel) = (native(), location(&clone), Cancel::new());
            let held =
                std::fs::OpenOptions::new().read(true).share_mode(0).open(clone.join(".git").join(name)).unwrap();
            let mut shown = String::new();
            let begun = std::time::Instant::now();
            let answer = match operation {
                "open" => git.open(&clone).map(drop),
                "status" => git.status(&at).map(|status| shown = format!("{status:?}")),
                "branches" => git.read_inventory(&at, None).map(|found| shown = format!("{:?}", found.branches)),
                "all parts" => {
                    let parts = sgd_core::BranchParts { details: true, tips: true };
                    git.read_branches(&at, parts, &cancel).map(drop)
                }
                "details" => git.read_branch_details(&at, &cancel).map(drop),
                "tips" => git.list_branch_tips(&at).map(drop),
                "new branch" => git.create_branch(&at, "new"),
                "switch" => git.switch_noticing(&at, "side", None, &cancel).map(drop),
                _ => git.commit(&at, "mine", None, None, &cancel),
            };
            let took = begun.elapsed();
            // an open goes on with the branch when only the index or packed-refs is held; any other held file keeps the refusal
            if operation == "status" {
                let since = std::time::Instant::now();
                let say = |what: &str, said: String| {
                    evidence(
                        "held references",
                        format!("for an open, {name}: {what} after {:?}: {said}", since.elapsed()),
                    );
                    said
                };
                // each read is one more question to the repository that the engine keeps open: none may forget the held file
                let mut is_right = true;
                for read in ["second status", "third status"] {
                    let answer = git.status_or_refusal(&at);
                    let said = say(read, format!("{answer:?}"));
                    is_right &= answer.is_err_and(|error| sgd_core::busy(&error).is_some() && said.contains(name));
                }
                let error = git.status_or_refusal(&at).err().unwrap_or_else(|| anyhow::anyhow!("a status that worked"));
                let shown = git.status_without_changes(&at, error);
                say("without changes", format!("{shown:?}"));
                is_right &= match (name, shown) {
                    ("index" | "packed-refs", Ok(shown)) => {
                        shown.branch.as_deref() == Some("main")
                            && shown.head.is_some()
                            && shown.upstream.as_deref() == Some("origin/main")
                            && shown.changes.is_empty()
                            && shown.refused.is_some_and(|why| why.contains(&format!("holds {name}")))
                    }
                    ("index" | "packed-refs", Err(_)) => false,
                    (_, shown) => shown.is_err_and(|error| sgd_core::busy(&error).is_some()),
                };
                // the same steps in a repository that was not open before
                let new = native();
                let error = new.status_or_refusal(&at).err().unwrap_or_else(|| anyhow::anyhow!("a status that worked"));
                say("without changes, newly opened", format!("{:?}", new.status_without_changes(&at, error)));
                if !is_right {
                    wrong.push(format!("the status for an open, {name}"));
                }
            }
            drop(held);
            // what the engine kept open knows all references again
            if git.list_branch_tips(&at).unwrap() != native().list_branch_tips(&at).unwrap() {
                wrong.push(format!("{operation}, {name}: other branches than a new engine reads"));
            }
            let (answer, locks) = (answer.map_err(|error| format!("{error:#}")), lock_files(&clone));
            evidence("held references", format!("for good: {operation}, {name}, {took:?}: {answer:?} {shown}"));
            let said = answer.as_ref().err().map_or("", String::as_str);
            let reasons = "damaged,bad object,corrupt,not there,does not exist,not found,no such,unborn,replace refs,format of,\
                           cannot be read,layout,os error";
            let is_false = reasons.split(',').any(|word| said.to_lowercase().contains(word))
                || answer.is_err() && !(said.contains(name) && said.to_lowercase().contains("another program"));
            let is_same = answer.is_ok() || references(&clone) == before;
            // (a commit that took the held branch for a new one has no parent)
            let commits = git_ok(&clone, &["rev-list", "--count", "HEAD"]);
            let is_whole = commits.trim() == if operation == "commit" && answer.is_ok() { "2" } else { "1" };
            if is_false || !is_same || !is_whole || !locks.is_empty() {
                wrong.push(format!("{operation}, {name}: {answer:?}, {commits:?}, unchanged: {is_same}, {locks:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Git writes `packed-refs` anew, and another program holds it before the engine, which has read the older one, asks again.
/// The branch `late` is only in there: it is never missing or "not found". Every operation waits, and when the file stays held,
/// it is refused by the file's name and has changed nothing.
#[test]
fn a_branch_that_is_only_in_a_held_packed_refs_is_not_missing() {
    let mut wrong = Vec::new();
    for time in [Some(MOMENT), Some(LONGER), None] {
        for operation in
            ["look", "status", "status on it", "branches", "details", "tips", "new branch", "switch", "delete"]
        {
            let sandbox = Sandbox::new("held_packed_branch");
            let clone = behind(&sandbox);
            let (git, cancel) = (native(), Cancel::new());
            let at = git.open(&clone).unwrap();
            git.status(&at).unwrap();
            git.list_branch_tips(&at).unwrap();
            git_ok(&clone, &["branch", "late"]);
            git_ok(&clone, &["pack-refs", "--all"]);
            if operation == "status on it" {
                git_ok(&clone, &["symbolic-ref", "HEAD", "refs/heads/late"]);
            }
            assert!(!clone.join(".git/refs/heads/late").exists(), "it is only packed");
            let (before, id) = (references(&clone), head_id(&clone));
            let file = clone.join(".git/packed-refs");
            let holder = time.map(|time| hold(&file, time));
            let held =
                time.is_none().then(|| std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap());
            let branch = if operation == "status on it" { "late" } else { "main" };
            let mut is_whole = true;
            let answer = match operation {
                // (libgit2 by itself does not wait as long as an operation does)
                "look" => {
                    let found = git2::Repository::open(&clone).and_then(|repo| {
                        let id = repo.find_reference("refs/heads/late")?.target();
                        is_whole = id.is_some();
                        Ok(())
                    });
                    is_whole &= found.as_ref().err().is_none_or(|error| error.code() == git2::ErrorCode::Locked);
                    found.map_err(anyhow::Error::from)
                }
                "status" | "status on it" => git.status(&at).map(|status| {
                    is_whole = status.branch.as_deref() == Some(branch) && status.head.as_deref() == Some(id.as_str());
                }),
                "branches" => git
                    .read_inventory(&at, None)
                    .map(|found| is_whole = found.branches.iter().any(|branch| branch.name == "late")),
                "details" => git.read_branch_details(&at, &cancel).map(drop),
                "tips" => git
                    .list_branch_tips(&at)
                    .map(|tips| is_whole = tips.iter().any(|tip| tip.reference == "refs/heads/late")),
                "new branch" => git.create_branch(&at, "late"),
                "switch" => git.switch(&at, "late", None, &cancel),
                _ => git.delete_branch(&at, "late"),
            };
            drop(held);
            if let Some(holder) = holder {
                holder.join().unwrap();
            }
            let (answer, after) = (answer.map_err(|error| format!("{error:#}")), references(&clone));
            let head = git_ok(&clone, &["symbolic-ref", "HEAD"]);
            evidence("held references", format!("a packed branch, {operation}, {time:?}: {answer:?}, {head}, {after}"));
            let said = answer.as_ref().err().map_or("", String::as_str).to_lowercase();
            let is_named = operation == "look" || said.contains("packed-refs") && said.contains("another program");
            let is_right = match (time, operation) {
                (_, "look") => is_whole,
                // (there is one, held or not)
                (Some(_), "new branch") => said.contains("already exists") && after == before,
                (Some(_), "switch") => answer.is_ok() && head.trim() == "refs/heads/late" && after == before,
                (Some(_), "delete") => answer.is_ok() && !after.contains("late"),
                (Some(_), _) => answer.is_ok() && is_whole,
                (None, _) => answer.is_err() && is_named && after == before && head.trim().ends_with(branch),
            };
            if !is_right || said.contains("not found") || !lock_files(&clone).is_empty() {
                wrong.push(format!("{operation}, {time:?}: {answer:?}, {head}, {after}, {:?}", lock_files(&clone)));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A clone writes the settings of its first branch through libgit2. When another program holds the file at that moment, and lets
/// it go before the new one takes its place, the settings that were there are all kept, whatever the answer is. A refusal
/// changes nothing and leaves no lock.
#[test]
fn a_setting_that_is_written_while_the_file_is_held_leaves_the_others() {
    let mut wrong = Vec::new();
    let mut refused = 0;
    for milliseconds in [0, 30, 60, 90, 120, 150, 180, 210, 240, 270, 300, 400] {
        let sandbox = Sandbox::new("held_config");
        let clone = behind(&sandbox);
        let file = clone.join(".git/config");
        let mut config = git2::Config::open(&file).unwrap();
        let before = std::fs::read_to_string(&file).unwrap();
        assert!(before.contains("[remote \"origin\"]"), "{before}");
        let holder = hold(&file, Duration::from_millis(milliseconds));
        let answer = config.set_str("branch.side.remote", "origin");
        holder.join().unwrap();
        let after = std::fs::read_to_string(&file).unwrap();
        evidence("held references", format!("a setting, {milliseconds} ms: {answer:?}, {} bytes", after.len()));
        refused += usize::from(answer.is_err());
        let is_right = match &answer {
            Ok(()) => after.starts_with(&before) && after.contains("[branch \"side\"]"),
            Err(_) => after == before,
        };
        if !is_right || !lock_files(&clone).is_empty() {
            wrong.push(format!("{milliseconds} ms: {answer:?}, {after}, {:?}", lock_files(&clone)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!((1..12).contains(&refused), "some of them were refused, not all: {refused}");
}

/// What History and the sync card ask, in words.
const QUESTIONS: [&str; 8] =
    ["history", "files", "tips", "outgoing", "unpublished", "unpushed", "on the upstream", "pending"];

fn ask(git: &sgd_core::Git, at: &sgd_core::RepositoryLocation, id: &str, what: &str) -> anyhow::Result<String> {
    fn said<T: std::fmt::Debug>(answer: anyhow::Result<T>) -> anyhow::Result<String> {
        answer.map(|answer| format!("{answer:?}"))
    }
    match what {
        "history" => said(git.history_page(at, "main", 0, 9).map(|page| page.items)),
        "files" => said(git.commit_files(at, "main", None)),
        "tips" => said(git.read_sync_tips(at)),
        "outgoing" => said(git.list_outgoing_commits(at, 9)),
        "unpublished" => said(git.list_unpublished_commits(at, 9)),
        "unpushed" => said(git.list_unpushed_commits(at, 9)),
        "on the upstream" => said(git.is_on_upstream(at, id)),
        _ => said(git.read_pending_tip(at, id, true, &Cancel::new())),
    }
}

/// History and the commits that are not pushed: a file that is held for less than a second is waited for, one that stays held
/// is named, and neither makes a pushed commit an unpushed one or the other way round.
#[test]
fn a_held_file_never_changes_what_is_not_pushed() {
    let mut wrong = Vec::new();
    for name in ["packed-refs", "refs/heads/main", "refs/remotes/origin/main", "HEAD", "config"] {
        let sandbox = Sandbox::new("held_history");
        let clone = behind(&sandbox);
        write(&clone, "f", "mine\n");
        git_dated_ok(&clone, T0 + 90, &["commit", "-q", "-a", "-m", "mine"]);
        let id = head_id(&clone);
        let at = location(&clone);
        let good: Vec<String> = QUESTIONS.iter().map(|what| ask(&native(), &at, &id, what).unwrap()).collect();
        assert!(good[3].contains("mine") && good[4].contains("mine") && good[6] == "Some(false)", "{good:?}");
        for (what, good) in QUESTIONS.into_iter().zip(&good) {
            // (each with an engine that remembers nothing, and the file held anew)
            let git = native();
            let holder = hold(&clone.join(".git").join(name), LONGER);
            let begun = std::time::Instant::now();
            let answer = ask(&git, &at, &id, what);
            let took = begun.elapsed();
            holder.join().unwrap();
            evidence("held references", format!("{what}, {name}, {LONGER:?}, {took:?}: {answer:?}"));
            if !answer.as_ref().is_ok_and(|answer| answer == good) {
                wrong.push(format!("{what}, {name}: {answer:?} for {good}"));
            }
            let git = native();
            let held =
                std::fs::OpenOptions::new().read(true).share_mode(0).open(clone.join(".git").join(name)).unwrap();
            let begun = std::time::Instant::now();
            let answer = ask(&git, &at, &id, what);
            let took = begun.elapsed();
            drop(held);
            evidence("held references", format!("for good: {what}, {name}, {took:?}: {answer:?}"));
            let is_right = match &answer {
                Ok(answer) => answer == good,
                Err(error) => sgd_core::busy(error).is_some_and(|busy| busy.reason.contains(name)),
            };
            let again = ask(&git, &at, &id, what);
            if !is_right || !again.as_ref().is_ok_and(|again| again == good) {
                wrong.push(format!("for good: {what}, {name}: {answer:?}, then {again:?}, for {good}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The references in tables: the list of them or one that it names. A read waits as long as for `HEAD`, and says the
/// file when it stays held.
#[test]
fn a_read_waits_for_a_table_that_is_held_for_a_moment() {
    let sandbox = Sandbox::new("held_tables");
    let folder = sandbox.path("repo");
    std::fs::create_dir_all(&folder).unwrap();
    git_ok(&folder, &["init", "-q", "--initial-branch=main", "--ref-format=reftable"]);
    write(&folder, "f", "one\n");
    git_ok(&folder, &["add", "f"]);
    git_dated_ok(&folder, T0, &["commit", "-q", "-m", "one"]);
    write(&folder, "f", "two\n");
    git_dated_ok(&folder, T0 + 60, &["stash", "push", "-q"]);
    let at = location(&folder);
    let store = at.common_directory.join("reftable");
    type Read = fn(&sgd_core::Git, &sgd_core::RepositoryLocation) -> anyhow::Result<bool>;
    let reads: [(&str, Read); 5] = [
        ("branches", |git, at| Ok(git.read_inventory(at, None)?.branches.len() == 1)),
        ("worktrees", |git, at| Ok(git.worktrees(at)?.iter().all(|one| !one.is_locked))),
        ("status", |git, at| Ok(git.status(at)?.branch.as_deref() == Some("main"))),
        ("history", |git, at| Ok(git.history_page(at, "main", 0, 5)?.items.len() == 1)),
        ("stashes", |git, at| Ok(git.stashes(at)?.len() == 1)),
    ];
    let mut wrong = Vec::new();
    for (what, read) in reads {
        for is_list in [true, false] {
            let list = std::fs::read_to_string(store.join("tables.list")).unwrap();
            let name = if is_list { "tables.list" } else { list.lines().next().unwrap() };
            let holder = hold(&store.join(name), LONGER);
            let answer = read(&native(), &at);
            holder.join().unwrap();
            if !matches!(answer, Ok(true)) {
                wrong.push(format!("{what}, {name} held for a moment: {answer:?}"));
            }
            let holder = hold(&store.join(name), Duration::from_secs(4));
            let answer = read(&native(), &at);
            let is_told =
                answer.as_ref().is_err_and(|error| format!("{error:#}").contains(&format!("reftable/{name}")));
            holder.join().unwrap();
            if !is_told {
                wrong.push(format!("{what}, {name} held for good: {answer:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
