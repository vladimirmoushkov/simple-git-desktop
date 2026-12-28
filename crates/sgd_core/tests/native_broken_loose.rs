//! A file below `refs/` with a good name and content that is no reference: empty (a crash can leave one), nonsense, zeros, a cut
//! id, or the id of an object that is not there. Git 2.56.1 stops a fetch and a pull at it, pushes, reads the status, and leaves
//! the reference out of its lists. A symbolic reference that leads nowhere stops nothing.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, SubmoduleEntry};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

fn copied(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copied(&entry.path(), &target)
        } else {
            _ = std::fs::copy(entry.path(), target).unwrap()
        }
    }
}

fn gits(folder: &Path, args: &[&str]) -> (bool, String, String) {
    let output = common::command().current_dir(folder).args(args).env("LC_ALL", "C").output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
    (output.status.success(), text(&output.stdout), text(&output.stderr))
}

/// `folder/work` with an upstream at `folder/server.git` that has a new commit when `news`. Everything is relative, so a copy
/// is complete.
fn pair(sandbox: &Sandbox, news: bool) -> PathBuf {
    let folder = sandbox.path(&[if news { "news" } else { "same" }]);
    let source = sandbox.init(&format!("source-{news}"));
    sandbox.write(&source, "a.txt", "a\n");
    sandbox.commit(&source, "one");
    run(&source, &["branch", "side"]);
    std::fs::create_dir_all(&folder).unwrap();
    let (server, work) = (folder.join("server.git"), folder.join("work"));
    run(&sandbox.root, &["clone", "-q", "--bare", &source.to_string_lossy(), &server.to_string_lossy()]);
    run(&sandbox.root, &["clone", "-q", &server.to_string_lossy(), &work.to_string_lossy()]);
    run(&work, &["config", "remote.origin.url", "../server.git"]);
    run(&work, &["branch", "side"]);
    if news {
        sandbox.write(&source, "a.txt", "b\n");
        sandbox.commit(&source, "two");
        run(&source, &["push", "-q", &server.to_string_lossy(), "main"]);
    }
    folder
}

/// Every file of the repository but the index, by its place.
fn files(work: &Path) -> BTreeMap<String, Vec<u8>> {
    let (mut found, mut folders) = (BTreeMap::new(), vec![work.join(".git")]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let name = entry.path().strip_prefix(work).unwrap().to_string_lossy().into_owned();
            if entry.path().is_dir() {
                folders.push(entry.path());
            } else if name != ".git/index" {
                found.insert(name, std::fs::read(entry.path()).unwrap());
            }
        }
    }
    found
}

/// What stands in the file, for a commit `id` that is there; and whether Git takes it for damaged.
fn contents(id: &str) -> Vec<(&'static str, String, bool)> {
    let missing = "1".repeat(id.len());
    vec![
        ("empty", String::new(), true),
        ("junk", "junk\n".into(), true),
        ("zeros", "0".repeat(id.len()) + "\n", true),
        ("short", id[1..].to_string() + "\n", true),
        ("long", format!("{id}1\n"), true),
        ("after-a-blank", format!(" {id}\n"), true),
        ("missing", missing + "\n", true),
        ("good", format!("{id}\n"), false),
        ("no-line-end", id.to_string(), false),
        ("other-line-end", format!("{id}\r\n"), false),
        ("more-after-a-blank", format!("{id} more\n"), false),
        ("capitals", id.to_uppercase() + "\n", false),
        ("leads-nowhere", "ref: refs/heads/none\n".into(), false),
    ]
}

const PLACES: [&str; 6] = [
    "refs/heads/broken",
    "refs/remotes/origin/main",
    "refs/remotes/origin/broken",
    "refs/tags/broken",
    "refs/stash",
    "refs/other/broken",
];

#[test]
fn a_fetch_and_a_pull_stop_as_gits_do_and_write_nothing() {
    let sandbox = Sandbox::new("broken_loose_fetch");
    let mut failures = Vec::new();
    let mut stopped = 0;
    for news in [true, false] {
        let folder = pair(&sandbox, news);
        let id = run(&folder.join("work"), &["rev-parse", "HEAD"]).trim().to_string();
        for (at, place) in PLACES.iter().enumerate() {
            for (name, content, damaged) in contents(&id) {
                for operation in ["fetch", "pull"] {
                    // (a tracking reference that is symbolic is not written, and Git merges what it fetched all the same: ours
                    // finds nothing to merge then, and stops with nothing changed)
                    if (operation, *place, name) == ("pull", "refs/remotes/origin/main", "leads-nowhere") {
                        continue;
                    }
                    let case = format!("{operation}, {place}, {name}, new commits: {news}");
                    let [theirs, ours] = ["git", "ours"].map(|side| {
                        let copy = sandbox.path(&[&format!("{news}-{at}-{name}-{operation}-{side}")]);
                        copied(&folder, &copy);
                        let file = copy.join("work/.git").join(place);
                        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                        std::fs::write(file, &content).unwrap();
                        copy
                    });
                    let work = theirs.join("work");
                    let arguments: &[&str] =
                        if operation == "pull" { &["pull", "-q", "--ff-only"] } else { &["fetch", "-q"] };
                    let (done, _, error) = gits(&work, arguments);
                    if done == damaged {
                        failures.push(format!("{case}: Git itself: {done}, {error}"));
                    }
                    let git = native();
                    let location = git.open(&ours.join("work")).unwrap();
                    let before = files(&ours.join("work"));
                    let answer = match operation {
                        "pull" => git.pull(&location, None),
                        _ => git.fetch(&location, &Cancel::new(), None),
                    };
                    let said = answer.as_ref().err().map(|error| format!("{error:#}")).unwrap_or_default();
                    if done != answer.is_ok() {
                        failures.push(format!("{case}: Git {done} ({error}), ours: {said:?}"));
                    } else if !done {
                        stopped += 1;
                        let first = error.lines().next().unwrap_or_default();
                        if !said.starts_with(first) {
                            failures.push(format!("{case}: Git says {first:?}, ours {said:?}"));
                        }
                        if files(&ours.join("work")) != before {
                            failures.push(format!("{case}: something was written"));
                        }
                    } else {
                        let listed = |copy: &Path| gits(&copy.join("work"), &["for-each-ref"]);
                        if listed(&theirs) != listed(&ours) {
                            failures.push(format!("{case}: {:?}\n  {:?}", listed(&theirs), listed(&ours)));
                        }
                    }
                    std::fs::remove_dir_all(&theirs).unwrap();
                    std::fs::remove_dir_all(&ours).unwrap();
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
    assert_eq!(stopped, 2 * 6 * 7 * 2);
}

/// The commits that no remote branch has: as many as Git counts. Where Git ends at a bad object, so does the engine, with
/// the name that Git says.
fn only_here(git: &Git, theirs: &Path, ours: &Path) -> Option<String> {
    let (counted, number, error) = gits(theirs, &["rev-list", "--count", "HEAD", "--not", "--remotes"]);
    let named = error.strip_prefix("fatal: bad object ").map(|name| format!("fatal: bad object refs/remotes/{name}: "));
    match git.list_unpublished_commits(&git.open(ours).unwrap(), 9) {
        Ok(list) if counted && list.count.to_string() == number => None,
        Err(why) if !counted && named.is_some_and(|named| why.to_string().starts_with(&named)) => None,
        answer => Some(format!("only here: Git {number:?} {error:?}, ours {:?}", answer.map(|list| list.count))),
    }
}

/// The number that a removal of a submodule shows, for a checkout that is on no branch: Git's, and none where Git ends.
fn lost_with_the_checkout(git: &Git, theirs: &Path, ours: &Path) -> Option<String> {
    let entry = SubmoduleEntry {
        path: "work".into(),
        recorded: String::new(),
        directory: ours.to_path_buf(),
        git_directory: Some(ours.join(".git")),
        head: None,
        branch: None,
        stamp: None,
        linked: false,
    };
    let arguments = ["rev-list", "--count", "HEAD", "--not", "--branches", "--tags", "--remotes"];
    let (counted, number, error) = gits(theirs, &arguments);
    let count = git.count_unreferenced_commits(&entry, &Cancel::new()).unwrap();
    (count.map(|count| count.to_string()) != counted.then(|| number.clone()))
        .then(|| format!("lost with the checkout: Git {number:?} {error:?}, ours {count:?}"))
}

#[test]
fn a_push_the_status_and_the_lists_go_on_as_gits_do() {
    let sandbox = Sandbox::new("broken_loose_rest");
    let folder = pair(&sandbox, false);
    let id = run(&folder.join("work"), &["rev-parse", "HEAD"]).trim().to_string();
    let mut failures = Vec::new();
    for (at, place) in PLACES.iter().enumerate() {
        // (one that leads to itself, too)
        let round = ("goes-round", format!("ref: {place}\n"), false);
        for (name, content, _) in contents(&id).into_iter().chain([round]) {
            let case = format!("{place}, {name}");
            let [theirs, ours] = ["git", "ours"].map(|side| {
                let copy = sandbox.path(&[&format!("{at}-{name}-{side}")]);
                copied(&folder, &copy);
                let work = copy.join("work");
                sandbox.write(&work, "new.txt", "new\n");
                // (the same commit on both sides)
                run(&work, &["-c", "user.name=t", "-c", "user.email=t@example.com", "add", "."]);
                let commit = common::command()
                    .current_dir(&work)
                    .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "mine"])
                    .envs([("GIT_AUTHOR_DATE", "1700000000 +0000"), ("GIT_COMMITTER_DATE", "1700000000 +0000")])
                    .status()
                    .unwrap();
                assert!(commit.success());
                let file = work.join(".git").join(place);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, &content).unwrap();
                copy
            });
            let (theirs, ours) = (theirs.join("work"), ours.join("work"));
            let git = native();
            let location = git.open(&ours).unwrap();
            let (_, status, _) = gits(&theirs, &["status", "--porcelain=v2", "--branch"]);
            let apart = |ahead: i64, behind: i64| format!("# branch.ab +{ahead} -{behind}");
            match git.status(&location) {
                Ok(ours) => {
                    let has = status.lines().find(|line| line.starts_with("# branch.ab")).map(str::to_string);
                    let mine = apart(ours.ahead as i64, ours.behind as i64);
                    if has.as_deref().is_some_and(|has| has != mine) || (has.is_none() && mine != apart(0, 0)) {
                        failures.push(format!("{case}, status: Git {has:?}, ours {mine}"));
                    }
                }
                Err(error) => failures.push(format!("{case}, status: {error:#}")),
            }
            let (_, listed, _) = gits(&theirs, &["for-each-ref", "--format=%(refname:short) %(symref)", "refs/heads/"]);
            let listed: Vec<&str> = listed
                .lines()
                .filter_map(|line| line.trim_end().split_once(' ').map_or(Some(line.trim()), |_| None))
                .collect();
            match git.branches(&location) {
                Ok(branches) => {
                    let names: Vec<&str> = branches.iter().map(|branch| branch.name.as_str()).collect();
                    if names != listed {
                        failures.push(format!("{case}, branches: Git {listed:?}, ours {names:?}"));
                    }
                }
                Err(error) => failures.push(format!("{case}, branches: Git {listed:?}, ours: {error:#}")),
            }
            if let Err(error) = git.list_branch_tips(&location) {
                failures.push(format!("{case}, tips: {error:#}"));
            }
            if let Err(error) = git.read_branch_details(&location, &Cancel::new()) {
                failures.push(format!("{case}, details: {error:#}"));
            }
            if let Some(failure) = only_here(&git, &theirs, &ours) {
                failures.push(format!("{case}, {failure}"));
            }
            // (a reference that leads to itself: "not known", where Git warns and counts)
            if let Some(failure) = lost_with_the_checkout(&git, &theirs, &ours).filter(|_| name != "goes-round") {
                failures.push(format!("{case}, {failure}"));
            }
            let (pushed, _, error) = gits(&theirs, &["push", "-q", "origin", "main"]);
            let answer = git.push(&location, "main", None, None);
            let [at_theirs, at_ours] =
                [&theirs, &ours].map(|work| gits(&work.parent().unwrap().join("server.git"), &["rev-parse", "main"]).1);
            if pushed != answer.is_ok() || at_theirs != at_ours {
                failures.push(format!("{case}, push: Git {pushed} ({error}), ours {answer:?}; {at_theirs} {at_ours}"));
            }
            let [in_theirs, in_ours] =
                [&theirs, &ours].map(|work| std::fs::read_to_string(work.join(".git").join(place)).unwrap_or_default());
            // (the upstream's own file, when it cannot be read: the next test)
            let unread = ["empty", "junk", "short", "long", "after-a-blank"].contains(&name);
            if in_theirs != in_ours && !(unread && *place == "refs/remotes/origin/main") {
                failures.push(format!("{case}, the file after the push: Git {in_theirs:?}, ours {in_ours:?}"));
            }
            std::fs::remove_dir_all(theirs.parent().unwrap()).unwrap();
            std::fs::remove_dir_all(ours.parent().unwrap()).unwrap();
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// `packed-refs` has an older line for the name of a damaged file. The file hides it: Git leaves the reference out of its lists and
/// ends a count at it. So it is on a disk that takes `Side` and `side` for one name, and where libgit2 makes the list, which
/// has the packed line then (a name with an accent on such a disk).
#[test]
fn a_damaged_file_hides_the_packed_line_of_its_name() {
    let sandbox = Sandbox::new("broken_loose_packed");
    let folder = pair(&sandbox, false);
    let mut failures = Vec::new();
    let mut ended = 0;
    for (one_name, other) in [(false, "other"), (true, "other"), (true, "\u{fc}ber")] {
        for place in ["refs/heads/side", "refs/remotes/origin/main", "refs/tags/v1"] {
            for (name, content) in [("empty", ""), ("junk", "junk\n"), ("good", "")] {
                let case = format!("{place}, {name}, one file for two names: {one_name}, beside {other}");
                let copy = sandbox.path(&["copy"]);
                copied(&folder, &copy);
                let work = copy.join("work");
                sandbox.write(&work, "new.txt", "new\n");
                sandbox.commit(&work, "mine");
                run(&work, &["branch", other, "HEAD~1"]);
                run(&work, &["tag", "v1"]);
                run(&work, &["config", "core.ignorecase", if one_name { "true" } else { "false" }]);
                run(&work, &["pack-refs", "--all"]);
                assert!(!work.join(".git").join(place).exists(), "{case}: it is packed");
                if name != "good" {
                    let file = work.join(".git").join(place);
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(file, content).unwrap();
                }
                let git = native();
                let location = git.open(&work).unwrap();
                let listed = |folders: &[&str]| -> Vec<String> {
                    let mut arguments = vec!["for-each-ref", "--format=%(refname) %(objectname)"];
                    arguments.extend(folders);
                    let mut lines: Vec<String> = gits(&work, &arguments).1.lines().map(str::to_string).collect();
                    lines.retain(|line| !line.starts_with("refs/remotes/origin/HEAD "));
                    lines
                };
                let tips = git.list_branch_tips(&location).unwrap();
                let mut shown: Vec<String> = tips.iter().map(|tip| format!("{} {}", tip.reference, tip.tip)).collect();
                shown.sort();
                let theirs = listed(&["refs/heads/", "refs/remotes/"]);
                if shown != theirs {
                    failures.push(format!("{case}, tips: Git {theirs:?}, ours {shown:?}"));
                }
                failures.extend(only_here(&git, &work, &work).map(|failure| format!("{case}, {failure}")));
                failures.extend(lost_with_the_checkout(&git, &work, &work).map(|failure| format!("{case}, {failure}")));
                ended +=
                    usize::from(!gits(&work, &["rev-list", "HEAD", "--not", "--branches", "--tags", "--remotes"]).0);
                std::fs::remove_dir_all(&copy).unwrap();
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
    assert_eq!(ended, 3 * 3 * 2, "Git ends at each damaged one");
}

/// The file of the tracking branch cannot be read: the push is done and reported so, and the file stays as it was, byte for byte.
#[test]
fn a_push_leaves_a_tracking_file_that_cannot_be_read_as_it_is() {
    let sandbox = Sandbox::new("broken_loose_tracking");
    let folder = pair(&sandbox, false);
    let id = run(&folder.join("work"), &["rev-parse", "HEAD"]).trim().to_string();
    let mut cases: Vec<(&str, String, bool)> = contents(&id)
        .into_iter()
        .filter(|(name, _, damaged)| *damaged && !["zeros", "missing"].contains(name))
        .map(|(name, content, _)| (name, content, false))
        .collect();
    // (on Windows no mode closes a file: it would be read, and rightly written)
    if cfg!(unix) {
        cases.push(("closed", format!("{id}\n"), true));
    }
    let mut failures = Vec::new();
    for (name, content, closed) in cases {
        for side in ["Git", "ours"] {
            let copy = sandbox.path(&[&format!("{name}-{side}")]);
            copied(&folder, &copy);
            let work = copy.join("work");
            sandbox.write(&work, "new.txt", "new\n");
            sandbox.commit(&work, "mine");
            let mine = run(&work, &["rev-parse", "HEAD"]).trim().to_string();
            let file = work.join(".git/refs/remotes/origin/main");
            std::fs::write(&file, &content).unwrap();
            let may = |_mode: u32| {
                #[cfg(unix)]
                std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(_mode)).unwrap();
            };
            if closed {
                may(0o000);
            }
            let done = if side == "Git" {
                let (done, _, said) = gits(&work, &["push", "-q", "origin", "main"]);
                if done { Ok(()) } else { Err(said) }
            } else {
                let git = native();
                let location = git.open(&work).unwrap();
                git.push(&location, "main", None, None).map(drop).map_err(|error| format!("{error:#}"))
            };
            may(0o644);
            if let Err(said) = done {
                failures.push(format!("{name}, {side}: not reported as done: {said}"));
            }
            if gits(&copy.join("server.git"), &["rev-parse", "main"]).1 != mine {
                failures.push(format!("{name}, {side}: the server has not got it"));
            }
            let after = std::fs::read(&file).unwrap_or_default();
            if after != content.as_bytes() {
                failures.push(format!("{name}, {side}: the file is now {:?}", String::from_utf8_lossy(&after)));
            }
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// The tracking reference is symbolic: a push leaves the file as it is, and moves the remote-tracking reference it leads to. Git
/// also moves a local branch it leads to; ours does not, since the branch can have commits of its own.
#[test]
fn a_push_writes_through_a_symbolic_tracking_reference() {
    let sandbox = Sandbox::new("broken_loose_symbolic");
    let folder = pair(&sandbox, false);
    let mut failures = Vec::new();
    for (index, (target, as_git)) in [
        ("refs/remotes/origin/other", true),
        ("refs/remotes/origin/none", true),
        ("refs/heads/side", false),
        ("refs/heads/none", false),
    ]
    .iter()
    .enumerate()
    {
        let [theirs, ours] = ["git", "ours"].map(|side| {
            let copy = sandbox.path(&[&format!("{index}-{side}")]);
            copied(&folder, &copy);
            let work = copy.join("work");
            run(&work, &["update-ref", "refs/remotes/origin/other", "HEAD"]);
            sandbox.write(&work, "new.txt", "new\n");
            sandbox.commit(&work, "mine");
            std::fs::write(work.join(".git/refs/remotes/origin/main"), format!("ref: {target}\n")).unwrap();
            #[cfg(unix)]
            {
                let hook = work.join(".git/hooks/reference-transaction");
                std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
                std::fs::write(&hook, "#!/bin/sh\n{ echo \"[$1]\"; cat; } >> told\n").unwrap();
                common::make_executable(&hook).unwrap();
            }
            work
        });
        let ids = |work: &Path, name: &str| gits(work, &["rev-parse", "--verify", "-q", name]).1;
        let (head, before) = (ids(&ours, "HEAD"), ids(&ours, target));
        let (pushed, _, said) = gits(&theirs, &["push", "-q", "origin", "main"]);
        let git = native();
        let answer = git.push(&git.open(&ours).unwrap(), "main", None, None);
        if !pushed || answer.is_err() || ids(&ours.parent().unwrap().join("server.git"), "main") != head {
            failures.push(format!("{target}: Git {pushed} {said}, ours {answer:?}"));
        }
        for work in [&theirs, &ours] {
            let file = std::fs::read_to_string(work.join(".git/refs/remotes/origin/main")).unwrap();
            if file != format!("ref: {target}\n") {
                failures.push(format!("{target}: {} has {file:?}", work.display()));
            }
        }
        // (what the hook was told; nothing where ours moves nothing)
        let [told_theirs, told_ours] =
            [&theirs, &ours].map(|work| std::fs::read_to_string(work.join("told")).unwrap_or_default());
        let expected = if *as_git { told_theirs.replace(&ids(&theirs, "HEAD"), &head) } else { String::new() };
        if told_ours != expected || (cfg!(unix) && !told_theirs.contains(&format!("{target}\n"))) {
            failures.push(format!("{target}, the hook: Git {told_theirs:?}, ours {told_ours:?}"));
        }
        if ids(&theirs, target) != ids(&theirs, "HEAD") {
            failures.push(format!("{target}: Git itself did not move it"));
        }
        let expected = if *as_git { &head } else { &before };
        if ids(&ours, target) != *expected {
            failures.push(format!("{target}: ours has {:?}, not {expected:?}", ids(&ours, target)));
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// The current branch itself is damaged. For some of these Git 2.56.1 pushes a deletion of the server's branch: ours sends nothing.
#[test]
fn a_damaged_current_branch_is_not_fetched_into_or_pushed() {
    let sandbox = Sandbox::new("broken_loose_current");
    let folder = pair(&sandbox, true);
    let id = run(&folder.join("work"), &["rev-parse", "HEAD"]).trim().to_string();
    let mut failures = Vec::new();
    for (name, content, _) in contents(&id).into_iter().filter(|(_, _, damaged)| *damaged) {
        let copy = sandbox.path(&[name]);
        copied(&folder, &copy);
        let work = copy.join("work");
        std::fs::write(work.join(".git/refs/heads/main"), &content).unwrap();
        let on_the_server = || gits(&copy.join("server.git"), &["for-each-ref"]);
        let (git, server) = (native(), on_the_server());
        let answers = |git: &Git| -> anyhow::Result<Vec<(&'static str, anyhow::Result<()>)>> {
            let location = git.open(&work)?;
            Ok(vec![
                ("fetch", git.fetch(&location, &Cancel::new(), None).map(drop)),
                ("pull", git.pull(&location, None).map(drop)),
                ("push", git.push(&location, "main", None, None).map(drop)),
            ])
        };
        let before = files(&work);
        match answers(&git) {
            Ok(answers) => {
                for (what, answer) in answers {
                    match answer {
                        Ok(()) => failures.push(format!("{name}, {what}: it went on")),
                        Err(error) => println!("{name}, {what}: {error:#}"),
                    }
                }
            }
            Err(error) => println!("{name}, open: {error:#}"),
        }
        if files(&work) != before {
            failures.push(format!("{name}: something was written"));
        }
        if on_the_server() != server {
            failures.push(format!("{name}: the server changed"));
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// A file that may not be read is no missing one: Git's fetch stops at it too, and so does the count of what only this
/// repository has.
#[cfg(unix)]
#[test]
fn a_reference_that_may_not_be_read_stops_a_fetch_as_gits() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("broken_loose_mode");
    let folder = pair(&sandbox, true);
    let work = folder.join("work");
    let id = run(&work, &["rev-parse", "HEAD"]);
    for place in PLACES {
        let file = work.join(".git").join(place);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, &id).unwrap();
        let may = |mode| std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        may(0o000);
        if std::fs::read(&file).is_ok() {
            println!("not run: this user reads every file");
            return;
        }
        let git = native();
        let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err().to_string();
        let (done, _, theirs) = gits(&work, &["fetch", "-q"]);
        let first = theirs.lines().next().unwrap_or_default();
        assert!(!done && error.starts_with(first), "{place}: Git {done} {theirs:?}, ours {error:?}");
        assert_eq!(only_here(&git, &work, &work), None, "{place}");
        may(0o644);
        if place != "refs/remotes/origin/main" {
            std::fs::remove_file(&file).unwrap();
        }
    }
}

/// A tag in the way of a push of the branch: one to an object that is missing or damaged, by itself or through annotated tags,
/// and a symbolic one that leads nowhere. Git pushes the branch and leaves such a tag out. With `push.followTags` it ends at an
/// annotated tag whose commit, or whose inner tag, is damaged, and so does the engine, with the tag's name.
#[test]
fn a_push_and_a_tag_whose_object_cannot_be_had_end_as_with_git() {
    const KINDS: [&str; 17] = [
        "commit missing",
        "commit damaged",
        "commit of another",
        "blob missing",
        "blob missing, a tag to it",
        "blob damaged, a tag to it",
        "tree damaged, a tag to it",
        "tag to missing",
        "tag to damaged",
        "tag to damaged, older",
        "tag to damaged, there under its name",
        "tag to another",
        "tag to a tag to missing",
        "tag to a tag to damaged",
        "tag to a damaged tag",
        "tag damaged",
        "nowhere",
    ];
    let sandbox = Sandbox::new("broken_loose_tags");
    let folder = pair(&sandbox, false);
    let work = folder.join("work");
    sandbox.write(&work, "new.txt", "new\n");
    sandbox.commit(&work, "mine");
    let (mut failures, mut stopped) = (Vec::new(), Vec::new());
    for (number, kind) in KINDS.into_iter().enumerate() {
        for follow in ["false", "true"] {
            let case = format!("{kind}, push.followTags={follow}");
            let copy = sandbox.path(&[&format!("tag-{number}-{follow}")]);
            copied(&folder, &copy);
            let work = copy.join("work");
            run(&work, &["config", "push.followTags", follow]);
            run(&work, &["config", "user.name", "t"]);
            run(&work, &["config", "user.email", "t@example.com"]);
            let made = |arguments: &[&str]| run(&work, arguments).trim().to_string();
            // (a good one goes along, or not, as with Git)
            made(&["tag", "-a", "-m", "good", "good", "HEAD"]);
            let commit = made(&["commit-tree", "-p", "HEAD", "-m", "beside", "HEAD^{tree}"]);
            let place = |id: &str| work.join(".git/objects").join(&id[..2]).join(&id[2..]);
            let spoiled = |id: &str, content: Option<&[u8]>| {
                let file = place(id);
                std::fs::rename(&file, file.with_extension("aside")).unwrap();
                if let Some(content) = content {
                    std::fs::write(&file, content).unwrap();
                }
            };
            let junk: Option<&[u8]> = Some(b"junk\n");
            let other = std::fs::read(place(&made(&["rev-parse", "HEAD"]))).unwrap();
            let tag = |content: String| std::fs::write(work.join(".git/refs/tags/broken"), content).unwrap();
            let annotated = |name: &str, target: &str| {
                made(&["tag", "-a", "-m", name, name, target]);
                made(&["rev-parse", &format!("refs/tags/{name}")])
            };
            let nested = || {
                let inner = annotated("inner", &commit);
                annotated("broken", &inner);
                made(&["tag", "-d", "inner"]);
                inner
            };
            sandbox.write(&work, "beside/beside.txt", "beside\n");
            let blob = made(&["hash-object", "-w", "beside/beside.txt"]);
            match kind {
                "commit missing" | "commit damaged" | "commit of another" => {
                    tag(format!("{commit}\n"));
                    let content = if kind.ends_with("damaged") { junk } else { Some(&other[..]) };
                    spoiled(&commit, content.filter(|_| !kind.ends_with("missing")));
                }
                "blob missing" => {
                    tag(format!("{blob}\n"));
                    spoiled(&blob, None);
                }
                "blob missing, a tag to it" | "blob damaged, a tag to it" => {
                    annotated("broken", &blob);
                    spoiled(&blob, junk.filter(|_| kind.starts_with("blob damaged")));
                }
                "tree damaged, a tag to it" => {
                    made(&["add", "beside"]);
                    let tree = made(&["write-tree"]);
                    made(&["reset", "-q"]);
                    annotated("broken", &tree);
                    spoiled(&tree, junk);
                }
                "tag to missing" | "tag to damaged" | "tag to another" => {
                    annotated("broken", &commit);
                    let content = if kind.ends_with("damaged") { junk } else { Some(&other[..]) };
                    spoiled(&commit, content.filter(|_| !kind.ends_with("missing")));
                }
                // (between what the server has and what is pushed)
                "tag to damaged, older" => {
                    let older = made(&["rev-parse", "HEAD"]);
                    annotated("broken", &older);
                    made(&["-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "newer"]);
                    spoiled(&older, junk);
                }
                "tag to damaged, there under its name" => {
                    annotated("broken", &commit);
                    run(&copy.join("server.git"), &["tag", "broken", "main"]);
                    spoiled(&commit, junk);
                }
                "tag to a tag to missing" => {
                    nested();
                    spoiled(&commit, None);
                }
                "tag to a tag to damaged" => {
                    nested();
                    spoiled(&commit, junk);
                }
                "tag to a damaged tag" => spoiled(&nested(), junk),
                "tag damaged" => spoiled(&annotated("broken", "HEAD"), junk),
                "nowhere" => tag("ref: refs/heads/none\n".into()),
                _ => unreachable!("{kind}"),
            }
            let theirs = copy.join("theirs");
            copied(&work, &theirs);
            copied(&copy.join("server.git"), &copy.join("server-theirs.git"));
            run(&theirs, &["config", "remote.origin.url", "../server-theirs.git"]);
            let (pushed, _, error) = gits(&theirs, &["push", "-q", "origin", "main"]);
            let git = native();
            let answer = git.push(&git.open(&work).unwrap(), "main", None, None);
            let there = |server: &str| gits(&copy.join(server), &["for-each-ref"]).1;
            let (at_theirs, at_ours) = (there("server-theirs.git"), there("server.git"));
            if (kind, follow) == ("tag to a damaged tag", "false") {
                // A known difference: Git's pack writer looks through every annotated tag of the repository, also for a push
                // that takes none along, and ends there. The branch is whole, and goes.
                assert!(!pushed && error.contains("is corrupt"), "{case}: Git pushes now: {error}");
                assert!(answer.is_ok() && !at_ours.contains("refs/tags"), "{case}: {answer:?}, {at_ours}");
                continue;
            }
            if pushed != answer.is_ok() || at_theirs != at_ours {
                failures.push(format!(
                    "{case}: Git {pushed} ({error}), ours {answer:?}\n  Git's server {at_theirs}\n  ours {at_ours}"
                ));
            }
            if pushed {
                assert_eq!(at_theirs.contains("refs/tags/good"), follow == "true", "{case}");
                continue;
            }
            if let Err(error) = &answer
                && !kind.ends_with("older")
            {
                let said = format!("{error:#}");
                if !said.contains("the tag 'broken'") || !said.contains("cannot be read") {
                    failures.push(format!("{case}: the tag is not named: {said}"));
                }
            }
            stopped.push(case);
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
    println!("Git stops: {stopped:?}");
    assert!(stopped.iter().any(|case| case == "tag to damaged, push.followTags=true"), "{stopped:?}");
}
