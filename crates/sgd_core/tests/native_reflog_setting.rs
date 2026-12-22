//! Which reflogs a written reference gets a line in, by `core.logAllRefUpdates`: libgit2 beside Git, on copies of one
//! repository. An existing log always gets the line; the setting only decides whether one is made
//! (third_party/libgit2-sys/README.md, patch 19).

mod common;

use common::{Sandbox, run, run_input};
use git2::{ObjectFormat, Repository, Signature, reftable_read_log};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const LOGGED: &str = "refs/heads/logged";
const UNLOGGED: &str = "refs/heads/unlogged";
/// Moved beside HEAD's branch: with a log, without one, and new.
const OTHERS: [&str; 9] = [
    "refs/heads/other-logged",
    "refs/heads/other-unlogged",
    "refs/heads/other-new",
    "refs/remotes/origin/logged",
    "refs/remotes/origin/unlogged",
    "refs/remotes/origin/new",
    "refs/tags/logged",
    "refs/tags/unlogged",
    "refs/tags/new",
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Main,
    Linked,
    Bare,
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_folder(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// `main` and its linked worktree `linked`, HEAD of both without a log; the references whose name says so have one.
fn template(folder: &Path, storage: &str) -> [String; 3] {
    let main = folder.join("main");
    std::fs::create_dir_all(&main).unwrap();
    let storage = format!("--ref-format={storage}");
    run(&main, &["init", "--quiet", "--initial-branch=park", &storage]);
    run(&main, &["config", "--unset", "core.logAllRefUpdates"]); // `git init` writes "true"
    let tree = run_input(&main, "", &["mktree"]).trim().to_string();
    let commit = |text: &str| run(&main, &["commit-tree", "-m", text, &tree]).trim().to_string();
    let ids = [commit("one"), commit("two"), commit("three")];
    let names = || [LOGGED, UNLOGGED].into_iter().chain(OTHERS).filter(|name| !name.ends_with("new"));
    for (setting, unlogged) in [("always", false), ("false", true)] {
        let lines: String = names()
            .filter(|name| name.ends_with("unlogged") == unlogged)
            .map(|name| format!("create {name} {}\n", ids[0]))
            .collect();
        let setting = format!("core.logAllRefUpdates={setting}");
        run_input(&main, &lines, &["-c", &setting, "update-ref", "-m", "first", "--stdin"]);
    }
    let linked = folder.join("linked");
    let linked = linked.to_str().unwrap();
    run(&main, &["-c", "core.logAllRefUpdates=false", "worktree", "add", "--quiet", "--detach", linked, &ids[0]]);
    ids
}

/// Every log with its lines (old, new, message): HEAD's of both worktrees and the shared ones.
fn logs(folder: &Path, storage: &str) -> BTreeMap<String, Vec<String>> {
    let common = folder.join("main").join(".git");
    let own = common.join("worktrees").join("linked");
    let mut all = BTreeMap::new();
    if storage == "files" {
        fn walk(folder: &Path, prefix: &str, all: &mut BTreeMap<String, Vec<String>>) {
            for entry in std::fs::read_dir(folder).into_iter().flatten() {
                let entry = entry.unwrap();
                let name = format!("{prefix}/{}", entry.file_name().to_str().unwrap());
                if entry.file_type().unwrap().is_dir() {
                    walk(&entry.path(), &name, all);
                    continue;
                }
                let text = std::fs::read_to_string(entry.path()).unwrap();
                let line = |line: &str| {
                    let (ids, message) = line.split_once('\t').unwrap_or((line, ""));
                    let mut ids = ids.split(' ');
                    format!("{} {} {message}", ids.next().unwrap(), ids.next().unwrap())
                };
                all.insert(name, text.lines().map(line).collect());
            }
        }
        walk(&common.join("logs"), "main", &mut all);
        walk(&own.join("logs"), "linked", &mut all);
        return all;
    }
    for (place, checkout) in [("main", "main"), ("linked", "linked")] {
        for name in run(&folder.join(checkout), &["reflog", "list"]).lines() {
            if place == "linked" && name != "HEAD" {
                continue; // shared, and in the list of "main"
            }
            let store = if name == "HEAD" && place == "linked" { &own } else { &common };
            let lines = reftable_read_log(store, ObjectFormat::Sha1, name.as_bytes()).unwrap();
            let line = |line: &git2::ReftableLogLine| {
                let message = String::from_utf8_lossy(&line.message);
                format!("{} {} {}", line.old, line.new, message.trim_end())
            };
            all.insert(format!("{place}/{name}"), lines.iter().rev().map(line).collect());
        }
    }
    all
}

/// Moves HEAD's branch and [`OTHERS`], then HEAD itself, detached. libgit2's two ways of writing are both used
/// (its reftable store has no transactions).
fn write_ours(at: &Path, storage: &str, branch: Option<&str>, ids: &[String; 3]) {
    let repo = Repository::open(at).unwrap();
    let [_, two, three] = ids.each_ref().map(|id| git2::Oid::from_str(id).unwrap());
    let names: Vec<&str> = branch.into_iter().chain(OTHERS).collect();
    let (locked, single) = names.split_at(if storage == "files" { 6 } else { 0 });
    if !locked.is_empty() {
        let who = Signature::now("Ada Example", "ada@example.com").unwrap();
        let mut transaction = repo.transaction().unwrap();
        for name in locked {
            transaction.lock_ref(name).unwrap();
        }
        for name in locked {
            transaction.set_target(name, two, Some(&who), "moved").unwrap();
        }
        transaction.commit().unwrap();
    }
    for name in single {
        repo.reference(name, two, true, "moved").unwrap();
    }
    repo.reference("HEAD", three, true, "detached").unwrap();
}

fn write_git(at: &Path, branch: Option<&str>, ids: &[String; 3]) {
    let lines: String = branch.into_iter().chain(OTHERS).map(|name| format!("update {name} {}\n", ids[1])).collect();
    run_input(at, &lines, &["update-ref", "-m", "moved", "--stdin"]);
    run(at, &["update-ref", "--no-deref", "-m", "detached", "HEAD", &ids[2]]);
}

fn compare(storage: &str) {
    let sandbox = Sandbox::new(&format!("reflog_setting_{storage}"));
    let start = sandbox.path(&["start"]);
    let ids = template(&start, storage);
    let before = logs(&start, storage);
    assert!(
        before.keys().all(|name| name.ends_with("/logged") || name.ends_with("other-logged")),
        "only the references named so have a log: {before:?}"
    );
    assert_eq!(before.len(), 4);

    let mut wrong = Vec::new();
    let mut cases = 0;
    for place in [Place::Main, Place::Linked, Place::Bare] {
        for setting in [None, Some("false"), Some("true"), Some("always")] {
            for branch in [LOGGED, UNLOGGED] {
                for head_logged in [true, false] {
                    let case = format!("{place:?}, {setting:?}, HEAD on {branch}, HEAD has a log: {head_logged}");
                    let side = |name: &str| -> PathBuf {
                        let folder = sandbox.path(&[&format!("{cases}-{name}")]);
                        copy_folder(&start, &folder);
                        let main = folder.join("main");
                        let linked = folder.join("linked");
                        run(&main, &["worktree", "repair", linked.to_str().unwrap()]);
                        let at = if place == Place::Linked { linked } else { main.clone() };
                        let args: &[&str] = if head_logged {
                            &["-c", "core.logAllRefUpdates=always", "symbolic-ref", "-m", "first", "HEAD", branch]
                        } else {
                            &["-c", "core.logAllRefUpdates=false", "symbolic-ref", "HEAD", branch]
                        };
                        run(&at, args);
                        let head = if place == Place::Linked { "linked/HEAD" } else { "main/HEAD" };
                        assert_eq!(logs(&folder, storage).contains_key(head), head_logged, "{case}");
                        let config = main.join(".git").join("config");
                        let mut text = std::fs::read_to_string(&config).unwrap();
                        if place == Place::Bare {
                            text += "[core]\n\tbare = true\n";
                        }
                        if let Some(setting) = setting {
                            text += &format!("[core]\n\tlogAllRefUpdates = {setting}\n");
                        }
                        std::fs::write(&config, text).unwrap();
                        folder
                    };
                    let at = |folder: &Path| match place {
                        Place::Main => folder.join("main"),
                        Place::Linked => folder.join("linked"),
                        Place::Bare => folder.join("main").join(".git"),
                    };
                    let (git_side, our_side) = (side("git"), side("ours"));
                    // a single write to a reftable store puts this line in the main worktree's log (known: patch 9, whose
                    // batch does it right), so there HEAD's branch stays where it is
                    let moved = (storage == "files" || place != Place::Linked).then_some(branch);
                    write_git(&at(&git_side), moved, &ids);
                    write_ours(&at(&our_side), storage, moved, &ids);
                    let (theirs, ours) = (logs(&git_side, storage), logs(&our_side, storage));
                    // what the comparison is about happened: an existing log got a line under every setting
                    assert_eq!(theirs["main/refs/tags/logged"].len(), 2, "{case}");
                    let names: std::collections::BTreeSet<_> = theirs.keys().chain(ours.keys()).collect();
                    for name in names {
                        if theirs.get(name) != ours.get(name) {
                            let (theirs, ours) = (theirs.get(name), ours.get(name));
                            wrong.push(format!("{case}: {name}\n  Git  {theirs:?}\n  ours {ours:?}"));
                        }
                    }
                    cases += 1;
                    common::try_delete(&git_side);
                    common::try_delete(&our_side);
                }
            }
        }
    }
    assert_eq!(cases, 48);
    assert!(wrong.is_empty(), "{} logs differ:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn an_existing_log_gets_the_line_whatever_the_setting_says() {
    compare("files");
}

#[test]
fn an_existing_log_in_a_reftable_store_gets_the_line_too() {
    common::require_git_at_least(2, 48);
    compare("reftable");
}

/// HEAD is looked at for every reference; a branch of HEAD that cannot be read stops no other one, as in Git.
#[test]
fn an_unreadable_branch_of_head_stops_no_other_reference() {
    let sandbox = Sandbox::new("reflog_setting_broken");
    let start = sandbox.path(&["start"]);
    let ids = template(&start, "files");
    let main = start.join("main");
    run(&main, &["symbolic-ref", "HEAD", LOGGED]);
    std::fs::write(main.join(".git").join(LOGGED), "no id\n").unwrap();
    run(&main, &["update-ref", "refs/tags/by-git", &ids[1]]);
    let repo = Repository::open(&main).unwrap();
    let id = git2::Oid::from_str(&ids[1]).unwrap();
    for name in ["refs/tags/by-us", "refs/heads/by-us"] {
        repo.reference(name, id, false, "made").unwrap();
        assert_eq!(run(&main, &["rev-parse", name]).trim(), ids[1]);
    }
}

/// A transaction reads HEAD once: its branch among others, new or not, and a detached HEAD, which has none.
#[test]
fn one_transaction_moves_heads_branch_among_others() {
    let sandbox = Sandbox::new("reflog_setting_transaction");
    let start = sandbox.path(&["start"]);
    let ids = template(&start, "files");
    for (case, head) in [("branch", LOGGED), ("unborn", "refs/heads/other-new"), ("detached", "")] {
        let sides = ["git", "ours"].map(|side| {
            let folder = sandbox.path(&[&format!("{case}-{side}")]);
            copy_folder(&start, &folder);
            let main = folder.join("main");
            if head.is_empty() {
                run(&main, &["update-ref", "--no-deref", "-m", "first", "HEAD", &ids[0]]);
            } else {
                run(&main, &["symbolic-ref", "HEAD", head]);
            }
            folder
        });
        let names = || [LOGGED, UNLOGGED].into_iter().chain(OTHERS);
        let lines: String = names().map(|name| format!("update {name} {}\n", ids[1])).collect();
        run_input(&sides[0].join("main"), &lines, &["update-ref", "-m", "moved", "--stdin"]);
        let repo = Repository::open(sides[1].join("main")).unwrap();
        let who = Signature::now("Ada Example", "ada@example.com").unwrap();
        let mut transaction = repo.transaction().unwrap();
        for name in names() {
            transaction.lock_ref(name).unwrap();
            let id = git2::Oid::from_str(&ids[1]).unwrap();
            transaction.set_target(name, id, Some(&who), "moved").unwrap();
        }
        transaction.commit().unwrap();
        let (theirs, ours) = (logs(&sides[0], "files"), logs(&sides[1], "files"));
        assert_eq!(ours, theirs, "{case}");
        let moved = |line: &String| line.ends_with(" moved");
        let of_head = theirs.get("main/HEAD").is_some_and(|lines| lines.iter().any(moved));
        assert_eq!(of_head, !head.is_empty(), "{case}");
    }
}
