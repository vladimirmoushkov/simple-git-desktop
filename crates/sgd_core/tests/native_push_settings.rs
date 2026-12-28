//! What the settings of a folder ask of a push into it (`receive.*`, `transfer.*`), with Git as the twin: each pushes the same
//! into a folder of its own. `git init --bare --shared` writes one of them (`receive.denyNonFastForwards`), so a folder that a
//! team shares has it. The rights of what arrives are in `native_shared_repository.rs`.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, RemoteRewrite, network_refused};
use std::path::{Path, PathBuf};
use std::sync::{RwLock, RwLockReadGuard};
use support::*;

const DENIES: &str = "[receive]\n\tdenyNonFastForwards = true\n";

/// A repository of one side, `w`, and the folder it pushes to, `to.git`. The folder has `main` and `side` at the second commit,
/// and a commit beside them. In `w`, `side` and the new branch `topic` are one commit ahead, `main` was written anew from the
/// first commit, and the tag `v1` is on it.
struct Side {
    top: PathBuf,
}

/// The person's own settings are one file for the whole program, as the engine reads one for as long as the process lives. A
/// test that writes it has it for itself.
static PERSON: RwLock<()> = RwLock::new(());

fn as_they_are() -> RwLockReadGuard<'static, ()> {
    PERSON.read().unwrap_or_else(|held| held.into_inner())
}

impl Side {
    fn work(&self) -> PathBuf {
        self.top.join("w")
    }

    fn folder(&self) -> PathBuf {
        self.top.join("to.git")
    }

    fn git(&self, at: &Path, args: &[&str]) -> Out {
        git_dated_try(at, T0, args)
    }

    fn ok(&self, at: &Path, args: &[&str]) -> String {
        let out = self.git(at, args);
        assert!(out.ok(), "{args:?}: {}", out.text());
        out.stdout.trim().to_string()
    }

    /// The references of the folder, and what the repository that pushes knows of them.
    fn references(&self) -> [String; 2] {
        let list = |at: &Path, below: &str| self.ok(at, &["for-each-ref", "--format=%(refname) %(objectname)", below]);
        [list(&self.folder(), "refs/"), list(&self.work(), "refs/remotes")]
    }

    fn append(&self, file: &str, text: &str) {
        let old = std::fs::read_to_string(self.top.join(file)).unwrap_or_default();
        std::fs::write(self.top.join(file), format!("{old}{text}")).unwrap();
    }
}

fn commit(side: &Side, name: &str) {
    write(&side.work(), name, &format!("{name}\n"));
    side.ok(&side.work(), &["add", "-A"]);
    side.ok(&side.work(), &["commit", "-q", "-m", name]);
}

fn side(sandbox: &Sandbox, name: &str, init: &[&str]) -> Side {
    let side = Side { top: sandbox.path(name) };
    std::fs::create_dir_all(&side.top).unwrap();
    let (top, work) = (side.top.clone(), side.work());
    side.ok(&top, &["init", "-q", "-b", "main", "w"]);
    side.ok(&top, &[&["init", "-q", "--bare", "-b", "main"], init, &["to.git"]].concat());
    commit(&side, "one");
    commit(&side, "two");
    side.ok(&work, &["remote", "add", "origin", side.folder().to_str().unwrap()]);
    side.ok(&work, &["push", "-q", "-u", "origin", "main"]);
    side.ok(&work, &["switch", "-q", "-c", "side"]);
    side.ok(&work, &["push", "-q", "-u", "origin", "side"]);
    commit(&side, "three");
    side.ok(&work, &["branch", "-q", "--no-track", "topic"]);
    side.ok(&work, &["switch", "-q", "main"]);
    side.ok(&work, &["reset", "-q", "--hard", "HEAD~1"]);
    commit(&side, "another two");
    side.ok(&work, &["tag", "-a", "-m", "x", "v1"]);
    side
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    /// `side`, one commit further.
    Forward,
    New,
    /// `main`, which was written anew.
    Forced,
}

fn push(theirs: &Side, ours: &Side, what: What, address: &str) -> (Out, anyhow::Result<Vec<String>>) {
    push_as(theirs, ours, what, address, None)
}

/// Git's answer, and that of the engine with what it said when all went. `variables`: those that both have beside the usual
/// ones; None: as it comes.
fn push_as(
    theirs: &Side,
    ours: &Side,
    what: What,
    address: &str,
    variables: Option<&[(&str, &str)]>,
) -> (Out, anyhow::Result<Vec<String>>) {
    let branch = match what {
        What::Forward => "side",
        What::New => "topic",
        What::Forced => "main",
    };
    for side in [theirs, ours] {
        side.ok(&side.work(), &["switch", "-q", branch]);
        side.ok(&side.work(), &["remote", "set-url", "origin", side.top.join(address).to_str().unwrap()]);
    }
    let (at, id) = (location(&ours.work()), |name: &str| ours.ok(&ours.work(), &["rev-parse", name]));
    let engine = native_with(variables.unwrap_or_default());
    let git = |args: &[&str]| match variables {
        None => theirs.git(&theirs.work(), args),
        Some(all) => {
            let all: Vec<_> = all.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
            git_try_env(&theirs.work(), &all, args)
        }
    };
    if what != What::Forced {
        let git = git(&["push", "origin", branch]);
        return (git, engine.push_noticing(&at, branch, Some("origin"), None, &Cancel::new(), None));
    }
    let known = theirs.ok(&theirs.work(), &["rev-parse", "origin/main"]);
    let lease = format!("--force-with-lease=refs/heads/main:{known}");
    let git = git(&["push", &lease, "origin", "main"]);
    let rewrite = RemoteRewrite {
        branch: "main".into(),
        local_commit: id("HEAD"),
        remote: "origin".into(),
        remote_ref: "refs/heads/main".into(),
        expected_remote_commit: id("refs/remotes/origin/main"),
        push_url: ours.top.join(address).to_str().unwrap().to_string(),
    };
    (git, engine.rewrite_remote_noticing(&at, &rewrite, None, &Cancel::new(), None))
}

enum Answer {
    /// It goes, as with Git.
    Goes,
    /// Git rejects it too, with these words among others.
    Rejected(&'static [&'static str]),
    /// The setting has a value that Git can't read either: its words.
    Wrong(&'static str),
    /// By the name of the setting, before anything is sent. Whether it goes with Git.
    Refused(&'static str, bool),
}
use Answer::{Goes, Refused, Rejected, Wrong};
use What::{Forced, Forward, New};

const NOT_FORWARD: Answer = Rejected(&[
    "remote: error: denying non-fast-forward refs/heads/main (you should pull first)",
    " ! [remote rejected] main -> main (non-fast-forward)\n",
]);
const IN_USE: Answer = Rejected(&[" ! [remote rejected] side -> side (branch is currently checked out)\n"]);

/// Pushes on both sides after `prepare`, and says what is not as it should be.
fn compare(
    name: &str,
    init: &[&str],
    prepare: &dyn Fn(&Side),
    what: What,
    address: &str,
    answer: &Answer,
) -> (Vec<String>, Vec<String>) {
    let sandbox = Sandbox::new("push-settings");
    let [theirs, ours] = ["theirs", "ours"].map(|name| side(&sandbox, name, init));
    prepare(&theirs);
    prepare(&ours);
    let before = ours.references();
    assert_eq!(theirs.references(), before, "{name}");
    let (git, done) = push(&theirs, &ours, what, address);
    let error = done.as_ref().err().map(|error| format!("{error:#}")).unwrap_or_default();
    let mut wrong = Vec::new();
    let mut check = |is_right: bool, what: &str| {
        if !is_right {
            wrong.push(format!("{name}: {what}\n  Git: {}\n  ours: {done:?}", git.text()));
        }
    };
    let goes_with_git = matches!(answer, Goes | Refused(_, true));
    check(git.ok() == goes_with_git, "Git does something else than this test says");
    check(done.is_ok() == matches!(answer, Goes), "the end");
    if let Refused(setting, _) = answer {
        let named = done.as_ref().err().and_then(network_refused).map(|refusal| refusal.setting.clone());
        check(named.as_deref() == Some(setting), "the name");
        check(ours.references() == before, "a reference moved");
    } else {
        check(ours.references() == theirs.references(), "the references");
    }
    match answer {
        Rejected(words) => {
            for words in *words {
                check(git.stderr.contains(words) && format!("{error}\n").contains(words), words);
            }
        }
        // (Git says which file it was in the middle)
        Wrong(words) => {
            check(words.split("...").all(|part| git.stderr.contains(part) && error.contains(part)), words);
            check(ours.references() == before && error.contains("Nothing was sent"), "it began");
        }
        _ => {}
    }
    let packs = ours.folder().join("objects").join("pack");
    let left = std::fs::read_dir(ours.folder().join("objects")).unwrap().flatten();
    let left = left.filter(|entry| entry.file_name().to_string_lossy().starts_with("tmp")).count();
    check(left == 0 && packs.is_dir(), "something is left in the folder");
    (wrong, done.unwrap_or_default())
}

fn in_the_folder(lines: &str) -> impl Fn(&Side) + '_ {
    move |side| side.append("to.git/config", lines)
}

fn all(cases: impl IntoIterator<Item = Vec<String>>) {
    let wrong: Vec<String> = cases.into_iter().flatten().collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The folder of a team, as the documentation of `git init` says to make it.
#[test]
fn a_folder_that_a_team_shares_takes_a_push() {
    let _person = as_they_are();
    let shared = &["--shared"][..];
    all([
        compare("one commit more", shared, &|_| (), Forward, "to.git", &Goes).0,
        compare("a new branch", shared, &|_| (), New, "to.git", &Goes).0,
        compare("with force", shared, &|_| (), Forced, "to.git", &NOT_FORWARD).0,
    ]);
}

/// Of a branch that may not move so and a tag that goes with it, the tag goes, and the person hears of both.
#[test]
fn a_tag_goes_beside_a_branch_that_is_rejected() {
    let _person = as_they_are();
    let sandbox = Sandbox::new("push-settings-tag");
    let [theirs, ours] = ["theirs", "ours"].map(|name| {
        let side = side(&sandbox, name, &["--shared"]);
        side.ok(&side.work(), &["config", "push.followTags", "true"]);
        side
    });
    let before = ours.references();
    let (git, done) = push(&theirs, &ours, Forced, "to.git");
    let error = format!("{:#}", done.unwrap_err());
    assert!(git.stderr.contains("[new tag]") && error.contains("1 tag was pushed: v1."), "{error}");
    let Rejected(words) = NOT_FORWARD else { unreachable!() };
    for words in words {
        assert!(git.stderr.contains(words) && error.contains(words), "{words}\nGit: {}\nours: {error}", git.text());
    }
    let after = ours.references();
    assert!(before[0].contains("refs/heads/main ") && before[1].contains("refs/remotes/origin/main "), "{before:?}");
    assert_eq!(after, theirs.references());
    assert_eq!(after[1], before[1], "what is known of the folder's branches moved");
    let tag = ours.ok(&ours.work(), &["rev-parse", "v1"]);
    assert_eq!(after[0], format!("{}\nrefs/tags/v1 {tag}", before[0]));
}

#[test]
fn a_branch_only_moves_forward_where_the_folder_says_so() {
    let _person = as_they_are();
    let values = [
        ("true", DENIES, NOT_FORWARD),
        ("no value", "[receive]\n\tdenyNonFastForwards\n", NOT_FORWARD),
        ("a number", "[receive]\n\tdenyNonFastForwards = 2\n", NOT_FORWARD),
        ("empty", "[receive]\n\tdenyNonFastForwards =\n", Goes),
        ("false", "[receive]\n\tdenyNonFastForwards = false\n", Goes),
        ("false, true", "[receive]\n\tdenyNonFastForwards = false\n\tdenynonfastforwards = true\n", NOT_FORWARD),
        ("true, false", "[receive]\n\tdenyNonFastForwards = true\n\tdenyNonFastForwards = false\n", Goes),
        (
            "wrong, false",
            "[receive]\n\tdenyNonFastForwards = maybe\n\tdenyNonFastForwards = false\n",
            Wrong("fatal: bad boolean config value 'maybe' for 'receive.denynonfastforwards'"),
        ),
    ];
    let values =
        values.map(|(name, lines, answer)| compare(name, &[], &in_the_folder(lines), Forced, "to.git", &answer).0);
    type Place = (&'static str, fn(&Side), &'static str, Answer);
    let places: [Place; 7] = [
        (
            "another file",
            |side| {
                side.append("more", DENIES);
                side.append("to.git/config", "[include]\n\tpath = ../more\n");
            },
            "to.git",
            NOT_FORWARD,
        ),
        (
            "the file of the main worktree",
            |side| {
                side.append("to.git/config", "[extensions]\n\tworktreeConfig = true\n");
                side.append("to.git/config.worktree", DENIES);
            },
            "to.git",
            NOT_FORWARD,
        ),
        ("a worktree's own, by the folder", |side| worktree_says(side, "true"), "to.git", Goes),
        ("a worktree's own, by the worktree", |side| worktree_says(side, "true"), "wt", NOT_FORWARD),
        (
            "a worktree says no, by the worktree",
            |side| {
                side.append("to.git/config", DENIES);
                worktree_says(side, "false");
            },
            "wt",
            Goes,
        ),
        (
            "a branch that is another name for one",
            |side| {
                side.ok(&side.folder(), &["update-ref", "refs/heads/real", "refs/heads/main"]);
                side.ok(&side.folder(), &["symbolic-ref", "refs/heads/main", "refs/heads/real"]);
                side.append("to.git/config", DENIES);
            },
            "to.git",
            NOT_FORWARD,
        ),
        ("the repository that pushes", |side| side.append("w/.git/config", DENIES), "to.git", Goes),
    ];
    let places =
        places.map(|(name, prepare, address, answer)| compare(name, &[], &prepare, Forced, address, &answer).0);
    // what the folder has instead of a commit counts
    let id = |side: &Side, name: &str| side.ok(&side.work(), &["rev-parse", name]);
    let bring = |side: &Side| drop(side.ok(&side.work(), &["push", "-q", "origin", "main:refs/keep/main"]));
    let histories = [
        compare(
            "a replaced commit",
            &[],
            &|side| {
                bring(side);
                side.ok(&side.folder(), &["replace", "--graft", &id(side, "main"), &id(side, "origin/main")]);
                side.append("to.git/config", DENIES);
            },
            Forced,
            "to.git",
            &Goes,
        ),
        compare(
            "a graft",
            &[],
            &|side| {
                bring(side);
                std::fs::create_dir_all(side.folder().join("info")).unwrap();
                side.append("to.git/info/grafts", &format!("{} {}\n", id(side, "main"), id(side, "origin/main")));
                side.append("to.git/config", DENIES);
            },
            Forced,
            "to.git",
            &Goes,
        ),
    ];
    all(values.into_iter().chain(places).chain(histories.map(|(wrong, _)| wrong)));
}

fn worktree_says(side: &Side, value: &str) {
    side.append("to.git/config", "[extensions]\n\tworktreeConfig = true\n");
    side.ok(&side.folder(), &["worktree", "add", "-q", "../wt", "side"]);
    side.ok(&side.top.join("wt"), &["config", "--worktree", "receive.denyNonFastForwards", value]);
}

/// Another program moves the branch between the list and the write: the push is judged by the list, and what the other one did
/// stays. A `pre-push` hook is that program.
#[cfg(unix)]
#[test]
fn a_branch_that_moves_meanwhile_stays() {
    let _person = as_they_are();
    let meanwhile = |to: &'static str| {
        move |side: &Side| {
            side.append("to.git/config", DENIES);
            side.ok(&side.work(), &["push", "-q", "origin", "main:refs/keep/main"]);
            let (git, folder) = (common::git_executable(), side.folder());
            let script =
                format!("#!/bin/sh\nunset GIT_DIR\n'{}' -C '{}' update-ref {to}\n", git.display(), folder.display());
            common::write_hook(side.work().join(".git/hooks/pre-push"), script).unwrap();
        }
    };
    all([
        // (from there the push would be a step forward)
        compare(
            "to the first commit",
            &[],
            &meanwhile("refs/heads/main refs/heads/main~1"),
            Forced,
            "to.git",
            &NOT_FORWARD,
        )
        .0,
        compare(
            "to another one",
            &[],
            &meanwhile("refs/heads/side refs/keep/main"),
            Forward,
            "to.git",
            &Rejected(&[" ! [remote rejected] side -> side ("]),
        )
        .0,
    ]);
}

#[test]
fn a_branch_that_a_worktree_uses_is_treated_as_the_folder_says() {
    let _person = as_they_are();
    let with = |value: &'static str| {
        move |side: &Side| {
            side.append("to.git/config", &format!("[receive]\n\tdenyCurrentBranch{value}\n"));
            side.ok(&side.folder(), &["worktree", "add", "-q", "../wt", "side"]);
        }
    };
    let mut wrong = Vec::new();
    for (value, answer) in [
        (" = refuse", IN_USE),
        (" = TRUE", IN_USE),
        ("", IN_USE),
        (" = Ignore", Goes),
        (" = false", Goes),
        (" =", Goes),
        (" = warn", Goes),
        (" = updateInstead", Refused("receive.denyCurrentBranch", true)),
        (" = maybe", Wrong("fatal: bad boolean config value 'maybe' for 'receive.denycurrentbranch'")),
    ] {
        let name = format!("denyCurrentBranch{value}");
        let (used, said) = compare(&name, &[], &with(value), Forward, "to.git", &answer);
        wrong.extend(used);
        let warns = said.iter().any(|line| line.contains("updating the current branch") && line.contains("side"));
        assert_eq!((warns, said.len()), (value == " = warn", warns as usize), "{name}: {said:?}");
        // nothing of it counts for a branch that no worktree uses, also when the folder's HEAD names it
        if !matches!(answer, Wrong(_)) {
            wrong.extend(compare(&format!("{name}, another"), &[], &with(value), New, "to.git", &Goes).0);
            let plain = format!("[receive]\n\tdenyCurrentBranch{value}\n");
            wrong.extend(compare(&format!("{name}, HEAD"), &[], &in_the_folder(&plain), Forced, "to.git", &Goes).0);
        }
    }
    // (the worktree counts more than the way the branch moves)
    let both = |side: &Side| {
        side.append("to.git/config", DENIES);
        side.ok(&side.folder(), &["symbolic-ref", "HEAD", "refs/heads/none"]);
        side.ok(&side.folder(), &["worktree", "add", "-q", "../wt", "main"]);
    };
    let used = Rejected(&[" ! [remote rejected] main -> main (branch is currently checked out)\n"]);
    wrong.extend(compare("used, and not forward", &[], &both, Forced, "to.git", &used).0);
    let both = |side: &Side| {
        both(side);
        side.append("to.git/config", "[receive]\n\tdenyCurrentBranch = ignore\n");
    };
    wrong.extend(compare("ignored, and not forward", &[], &both, Forced, "to.git", &NOT_FORWARD).0);
    all([wrong]);
}

/// The settings that are about something else than such a push, or that are off.
#[test]
fn what_does_not_concern_the_push_stops_nothing() {
    let _person = as_they_are();
    let lines = "[receive]\n\tdenyDeletes = true\n\tdenyDeleteCurrent = warn\n\tautogc = false\n\tkeepAlive = 1\n\
                 \tunpackLimit = 1\n\tadvertiseAtomic = false\n\tadvertisePushOptions = true\n\tcertNonceSlop = 5\n\
                 \tfsckObjects = false\n\tupdateServerInfo = false\n\tmaxInputSize = 0\n\tshallowUpdate = true\n\
                 [transfer]\n\tfsckObjects = true\n\tunpackLimit = 1\n\tcredentialsInUrl = die\n";
    all([Forward, New, Forced]
        .map(|what| compare(&format!("{what:?}"), &[], &in_the_folder(lines), what, "to.git", &Goes).0));
}

/// Git reads all of them for each push, so a value that it can't read stops each.
#[test]
fn a_value_that_cannot_be_read_stops_the_push() {
    let _person = as_they_are();
    let flag = "fatal: bad boolean config value 'maybe' for '...'";
    let number = "fatal: bad numeric config value 'many' for '...invalid unit";
    let cases = [
        ("[receive]\n\tdenyDeletes = maybe\n", flag),
        ("[receive]\n\tdenyDeleteCurrent = maybe\n", flag),
        ("[receive]\n\tautogc = maybe\n", "fatal: bad boolean config value 'maybe' for 'receive.autogc'"),
        ("[receive]\n\tadvertiseAtomic = maybe\n", flag),
        ("[receive]\n\tadvertisePushOptions = maybe\n", flag),
        ("[receive]\n\tfsckObjects = maybe\n", flag),
        ("[receive]\n\tshallowUpdate = maybe\n", flag),
        ("[receive]\n\tupdateServerInfo = maybe\n", flag),
        ("[transfer]\n\tfsckObjects = maybe\n", "fatal: bad boolean config value 'maybe' for 'transfer.fsckobjects'"),
        ("[receive]\n\tkeepAlive = many\n", number),
        ("[receive]\n\tcertNonceSlop = many\n", number),
        ("[receive]\n\tunpackLimit = many\n", number),
        (
            "[receive]\n\tunpackLimit = -1\n",
            "fatal: bad numeric config value '-1' for 'receive.unpacklimit'...invalid unit",
        ),
        ("[receive]\n\tmaxInputSize = many\n", number),
        ("[transfer]\n\tunpackLimit = many\n", number),
        ("[receive]\n\thideRefs\n", "missing value for 'receive.hiderefs'"),
        ("[transfer]\n\thideRefs\n", "missing value for 'transfer.hiderefs'"),
    ];
    all(cases.map(|(lines, words)| compare(lines, &[], &in_the_folder(lines), Forward, "to.git", &Wrong(words)).0));
}

/// What Git would do and the engine does not: said by its name, with the place of the setting, and nothing is sent.
#[test]
fn what_is_not_followed_is_refused_by_name() {
    let _person = as_they_are();
    let cases = [
        ("[receive]\n\tfsckObjects = true\n", "receive.fsckObjects", true),
        ("[transfer]\n\tfsckObjects\n", "transfer.fsckObjects", true),
        ("[receive]\n\tupdateServerInfo = true\n", "receive.updateServerInfo", true),
        ("[receive]\n\tmaxInputSize = 10\n", "receive.maxInputSize", false),
        ("[receive]\n\tmaxInputSize = 99999999999\n", "receive.maxInputSize", true),
        ("[receive]\n\tprocReceiveRefs = refs/for\n", "receive.procreceiverefs", true),
        ("[receive]\n\tcertNonceSeed = x\n", "receive.certnonceseed", true),
        ("[receive \"fsck\"]\n\tmissingEmail = ignore\n", "receive.fsck.missingemail", true),
        ("[receive]\n\tsomethingNew = true\n", "receive.somethingnew", true),
    ];
    all(cases.map(|(lines, name, goes)| {
        compare(lines, &[], &in_the_folder(lines), Forward, "to.git", &Refused(name, goes)).0
    }));
}

/// What the person's own settings say counts too, for Git and for the engine. The message says whose settings it was, so that
/// the person knows whom to ask.
#[test]
fn the_settings_of_the_person_count_too() {
    let _alone = PERSON.write().unwrap_or_else(|held| held.into_inner());
    const CHECKS: &str = "[transfer]\n\tfsckObjects = true\n";
    set_global(DENIES);
    let mut wrong = compare("the person's", &[], &|_| (), Forced, "to.git", &NOT_FORWARD).0;
    let folder_says_no = in_the_folder("[receive]\n\tdenyNonFastForwards = false\n");
    wrong.extend(compare("the folder's counts more", &[], &folder_says_no, Forced, "to.git", &Goes).0);
    set_global(CHECKS);
    let refused = Refused("transfer.fsckObjects", true);
    wrong.extend(compare("the person's checks", &[], &|_| (), Forward, "to.git", &refused).0);

    let sandbox = Sandbox::new("push-settings-place");
    let side = side(&sandbox, "ours", &[]);
    side.ok(&side.work(), &["switch", "-q", "side"]);
    let says = |words: &str, file: &str| {
        let error = native().push(&location(&side.work()), "side", Some("origin"), None).unwrap_err().to_string();
        println!("EVIDENCE|{}", error.replace(&sandbox.path("").display().to_string(), ""));
        assert!(error.contains(words) && error.contains(file), "{error}");
    };
    says("in your own Git settings", "global.gitconfig");
    set_global("");
    side.append("to.git/config", CHECKS);
    says("in its own settings", "config");
    all([wrong]);
}

/// The lines of the folder's logs without their times: the log, the values, who it was, the message.
fn logs(side: &Side) -> Vec<String> {
    fn walk(at: &Path, name: &str, lines: &mut Vec<String>) {
        for entry in std::fs::read_dir(at).into_iter().flatten().map(|entry| entry.unwrap()) {
            let name = format!("{name}{}", entry.file_name().to_string_lossy());
            if entry.path().is_dir() {
                walk(&entry.path(), &format!("{name}/"), lines);
                continue;
            }
            for line in std::fs::read_to_string(entry.path()).unwrap().lines() {
                let (who, message) = line.split_once('\t').unwrap_or((line, "(no message)"));
                let who = who.rsplitn(3, ' ').last().unwrap();
                lines.push(format!("{name} {who}|{message}"));
            }
        }
    }
    let mut lines = Vec::new();
    walk(&side.folder().join("logs"), "", &mut lines);
    lines.sort();
    lines
}

/// Where the folder keeps logs, a push writes who it was, by the settings of the folder and of the person and by the variables,
/// and "push". The settings of the repository that pushes do not count there.
#[test]
fn the_logs_of_the_folder_say_who_pushed() {
    let _alone = PERSON.write().unwrap_or_else(|held| held.into_inner());
    const LOGS: &str = "[core]\n\tlogAllRefUpdates = always\n";
    const FOLDER: &str = "[core]\n\tlogAllRefUpdates = true\n[user]\n\tname = Folder\n\temail = folder@example.com\n";
    const PERSON_IS: &str = "[user]\n\tname = Person\n\temail = person@example.com\n";
    const NAME: (&str, &str) = ("GIT_COMMITTER_NAME", "Variable");
    const EMAIL: (&str, &str) = ("GIT_COMMITTER_EMAIL", "variable@example.com");
    // (what the person's file says, what is added to the folder's, the variables, who it is; nobody: the account has to do)
    type Case =
        (&'static str, What, &'static str, &'static str, &'static [(&'static str, &'static str)], Option<&'static str>);
    const AS_PERSON: &str = "Person <person@example.com>|push";
    let person = Some(AS_PERSON);
    let cases: [Case; 13] = [
        ("one commit more", Forward, PERSON_IS, LOGS, &[], person),
        ("a new branch", New, PERSON_IS, LOGS, &[], person),
        ("with force, and a tag", Forced, PERSON_IS, LOGS, &[], person),
        ("the folder's name", Forward, PERSON_IS, FOLDER, &[], Some("Folder <folder@example.com>|push")),
        ("the variables", Forward, PERSON_IS, FOLDER, &[NAME, EMAIL], Some("Variable <variable@example.com>|push")),
        ("only variables", Forward, "", LOGS, &[NAME, EMAIL], Some("Variable <variable@example.com>|push")),
        ("one variable", Forward, PERSON_IS, LOGS, &[NAME], Some("Variable <person@example.com>|push")),
        (
            "the committer",
            Forward,
            "[user]\n\tname = Person\n\temail = person@example.com\n[committer]\n\tname = Committer\n",
            LOGS,
            &[],
            Some("Committer <person@example.com>|push"),
        ),
        (
            "signs",
            Forward,
            "[user]\n\tname = \" <A> B\\n. \"\n\temail = \"<a@example.com>\"\n",
            LOGS,
            &[],
            Some("A B. <a@example.com>|push"),
        ),
        ("nobody", Forward, "", LOGS, &[], None),
        ("nobody, and no guess wanted", Forward, "[user]\n\tuseConfigOnly = true\n", LOGS, &[], None),
        ("an empty variable", Forward, PERSON_IS, LOGS, &[("GIT_COMMITTER_NAME", "")], None),
        ("no logs", Forward, PERSON_IS, "", &[], person),
    ];
    let mut wrong = Vec::new();
    for (name, what, global, folder, variables, who) in cases {
        set_global(global);
        let sandbox = Sandbox::new("push-logs");
        let [theirs, ours] = ["theirs", "ours"].map(|name| {
            let side = side(&sandbox, name, &[]);
            side.append("to.git/config", folder);
            side.ok(&side.work(), &["config", "push.followTags", "true"]);
            side.append("w/.git/config", "[user]\n\tname = Own\n\temail = own@example.com\n");
            side
        });
        let (git, done) = push_as(&theirs, &ours, what, "to.git", Some(variables));
        assert!(git.ok() && done.is_ok(), "{name}\nGit: {}\nours: {done:?}", git.text());
        let [git, done] = [logs(&theirs), logs(&ours)];
        let count = if folder.is_empty() { 0 } else { [1, 1, 3][what as usize] };
        assert_eq!(git.len(), count, "{name}: {git:?}");
        let is_right = match who {
            Some(who) => {
                assert!(git.iter().all(|line| line.ends_with(who)), "{name}: {git:?}");
                git == done
            }
            // (Git takes the full name of the account and the name of the computer, whatever they are, the engine what it takes
            // for a fetch)
            None => {
                let without = |lines: &[String]| -> Vec<String> {
                    lines.iter().map(|line| line.splitn(4, ' ').take(3).collect::<Vec<_>>().join(" ")).collect()
                };
                let who = |line: &'_ String| line.splitn(4, ' ').nth(3).unwrap().to_string();
                let says = |who: String| who.ends_with("|push") && !who.contains("Own");
                assert!(git.iter().map(who).all(says), "{name}: Git: {git:#?}");
                let is_named = |who: String| says(who.clone()) && !who.starts_with('<') && !who.contains("unknown <");
                without(&git) == without(&done) && done.iter().map(who).all(is_named)
            }
        };
        if !is_right {
            wrong.push(format!("{name}\n  Git: {git:#?}\n  ours: {done:#?}"));
        }
    }

    // a log that is there gets its line whatever the setting says
    set_global(PERSON_IS);
    let sandbox = Sandbox::new("push-logs-kept");
    let [theirs, ours] = ["theirs", "ours"].map(|name| {
        let side = side(&sandbox, name, &[]);
        std::fs::create_dir_all(side.folder().join("logs/refs/heads")).unwrap();
        std::fs::write(side.folder().join("logs/refs/heads/side"), "").unwrap();
        side
    });
    let (git, done) = push_as(&theirs, &ours, Forward, "to.git", Some(&[]));
    assert!(git.ok() && done.is_ok(), "Git: {}\nours: {done:?}", git.text());
    let [git, done] = [logs(&theirs), logs(&ours)];
    assert!(git.len() == 1 && git[0].ends_with(AS_PERSON), "{git:?}");
    if git != done {
        wrong.push(format!("a log that is there\n  Git: {git:#?}\n  ours: {done:#?}"));
    }
    set_global("");
    all([wrong]);
}

#[test]
fn a_hidden_reference_takes_no_push() {
    let _person = as_they_are();
    let hidden = |lines: &'static str, is_hidden: bool| {
        let name = if lines.starts_with("[transfer]") { "transfer.hideRefs" } else { "receive.hideRefs" };
        (lines, if is_hidden { Refused(name, false) } else { Goes })
    };
    let cases = [
        hidden("[receive]\n\thideRefs = refs/heads\n", true),
        hidden("[receive]\n\thideRefs = refs/heads//\n", true),
        hidden("[transfer]\n\thideRefs = refs/heads/side\n", true),
        hidden("[transfer]\n\thideRefs = ^refs/heads/side\n", true),
        hidden("[receive]\n\thideRefs = refs/heads/si\n", false),
        hidden("[receive]\n\thideRefs = refs/heads/side/more\n", false),
        hidden("[receive]\n\thideRefs = REFS/heads/side\n", false),
        hidden("[receive]\n\thideRefs = refs//heads\n", false),
        hidden("[receive]\n\thideRefs =\n", false),
        hidden("[receive]\n\thideRefs = ^!refs/heads/side\n", false),
        hidden("[receive]\n\thideRefs = refs/heads\n\thideRefs = !refs/heads/side\n", false),
        hidden("[receive]\n\thideRefs = !refs/heads/side\n\thideRefs = refs/heads\n", true),
        hidden("[transfer]\n\thideRefs = refs/heads\n[receive]\n\thideRefs = !^refs/heads/side\n", false),
    ];
    let cases = cases.map(|(lines, answer)| compare(lines, &[], &in_the_folder(lines), Forward, "to.git", &answer).0);
    // a tag that goes with the branch and would be hidden there: nothing is sent. (Git sends the branch and says it failed.)
    let sandbox = Sandbox::new("push-settings-hidden");
    let side = side(&sandbox, "ours", &[]);
    side.append("to.git/config", "[transfer]\n\thideRefs = refs/tags\n");
    side.ok(&side.work(), &["config", "push.followTags", "true"]);
    side.ok(&side.work(), &["switch", "-q", "side"]);
    side.ok(&side.work(), &["tag", "-a", "-m", "x", "v2"]);
    let before = side.references();
    let error = native().push(&location(&side.work()), "side", Some("origin"), None).unwrap_err();
    assert_eq!(network_refused(&error).unwrap_or_else(|| panic!("{error:#}")).setting, "transfer.hideRefs");
    assert!(error.to_string().contains("refs/tags/v2"), "{error:#}");
    assert_eq!(side.references(), before);
    all(cases);
}

/// `receive.shallowUpdate` lets a history arrive that is cut off, and the folder gets the cut. That is not done here.
#[test]
fn a_cut_history_goes_only_where_nothing_is_cut() {
    let _person = as_they_are();
    let sandbox = Sandbox::new("push-settings-shallow");
    for (value, refused) in [("true", true), ("false", false)] {
        let side = side(&sandbox, value, &[]);
        side.append("to.git/config", &format!("[receive]\n\tshallowUpdate = {value}\n"));
        let from = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, side.folder().display());
        side.ok(&side.top, &["clone", "-q", "--depth=1", "--branch=side", &from.replace('\\', "/"), "cut"]);
        let cut = side.top.join("cut");
        side.ok(&cut, &["remote", "set-url", "origin", side.folder().to_str().unwrap()]);
        write(&cut, "more", "more\n");
        side.ok(&cut, &["add", "-A"]);
        side.ok(&cut, &["commit", "-q", "-m", "more"]);
        let done = native().push(&location(&cut), "side", Some("origin"), None);
        match refused {
            true => assert_eq!(network_refused(&done.unwrap_err()).unwrap().setting, "receive.shallowUpdate"),
            false => done.unwrap(),
        }
    }
}
