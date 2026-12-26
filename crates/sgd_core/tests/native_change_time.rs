//! A file whose size and modification time are the ones the index has, though something was done to it: an edit whose times
//! were put back, the same with another file moved in its place, and the two of them with the text as it was. Which of them
//! stop a merge, a fast-forward, a cherry-pick, a switch, a stash apply and the ways back from a stop, with
//! `core.trustctime` on and off and both values of `core.checkStat`: Git itself is asked in each case, and the engine loses
//! no edit in any of them. The sheet with the runs: artifacts/nogit/design/change-time-behaviour.md.
//!
//! The change is made in a later second than the index; for the same second see native_integrate_racy.rs.
#![cfg(unix)]

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use std::path::Path;
use std::time::{Duration, SystemTime};
use support::*;

const ACTIONS: [&str; 8] =
    ["merge", "fast-forward", "pick", "switch", "stash", "merge abort", "pick abort", "pick skip"];
/// What was done to the file, and whether that is an edit.
const WAYS: [(&str, bool); 4] = [("edited", true), ("replaced", true), ("linked", false), ("copied", false)];
const SETTINGS: [(bool, &str); 4] = [(true, "default"), (true, "minimal"), (false, "default"), (false, "minimal")];

struct Case {
    action: &'static str,
    way: &'static str,
    is_edit: bool,
    trust_ctime: bool,
    check_stat: &'static str,
    pair: Pair,
    _sandbox: Sandbox,
}

impl Case {
    fn name(&self) -> String {
        let Case { action, way, trust_ctime, check_stat, .. } = self;
        format!("{action}, {way}, core.trustctime {trust_ctime}, core.checkStat {check_stat}")
    }

    fn goes_back(&self) -> bool {
        self.action.starts_with("merge ") || self.action.starts_with("pick ")
    }

    /// Whether Git's index shows that something was done to the file.
    fn shows(&self) -> bool {
        let another_file = matches!(self.way, "replaced" | "copied");
        self.check_stat == "default" && (self.trust_ctime || another_file)
    }
}

fn commit(d: &Path, time: i64, message: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, time, &["commit", "-q", "-m", message]);
}

fn old_time(path: &Path) {
    let time = SystemTime::UNIX_EPOCH + Duration::new(1_672_531_200, 123_456_789);
    std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
}

/// Both copies right before the change to `f`, which `side` changed too and which is older than the index.
fn case(
    action: &'static str,
    (way, is_edit): (&'static str, bool),
    (trust_ctime, check_stat): (bool, &'static str),
) -> Case {
    let sandbox = Sandbox::new("change_time");
    let pair = Pair::empty(&sandbox);
    pair.both(|d| {
        git_ok(d, &["config", "core.trustctime", if trust_ctime { "true" } else { "false" }]);
        git_ok(d, &["config", "core.checkStat", check_stat]);
        write(d, "f", "base\n");
        write(d, "k", "k\n");
        commit(d, T0, "one");
        git_ok(d, &["switch", "-q", "-c", "side"]);
        write(d, "f", "side\n");
        write(d, "k", "side k\n");
        commit(d, T0 + 60, "side");
        git_ok(d, &["switch", "-q", "main"]);
        match action {
            "merge" | "pick" => {
                write(d, "m", "main\n");
                commit(d, T0 + 120, "main");
            }
            "stash" => {
                write(d, "f", "side\n");
                git_dated_ok(d, T0 + 90, &["stash", "push", "-q"]);
            }
            "merge abort" | "pick abort" | "pick skip" => {
                // (`k` conflicts, and `f` is merged)
                write(d, "k", "main k\n");
                commit(d, T0 + 120, "main");
                let how = if action == "merge abort" { "merge" } else { "cherry-pick" };
                assert!(!git_dated_try(d, T0 + 180, &[how, "side"]).ok(), "fixture: a stop");
                assert_eq!(read(d, "f"), "side\n", "fixture");
            }
            _ => {}
        }
        old_time(&d.join("f"));
        git_try(d, &["update-index", "-q", "--refresh"]);
    });
    Case { action, way, is_edit, trust_ctime, check_stat, pair, _sandbox: sandbox }
}

fn change(d: &Path, way: &str) {
    let (f, other) = (d.join("f"), d.join("other"));
    match way {
        "edited" => std::fs::write(&f, "mine\n").unwrap(),
        "replaced" => std::fs::write(&other, "mine\n").unwrap(),
        "copied" => std::fs::write(&other, std::fs::read(&f).unwrap()).unwrap(),
        _ => {
            std::fs::hard_link(&f, &other).unwrap();
            std::fs::remove_file(&other).unwrap();
        }
    }
    if other.exists() {
        old_time(&other);
        std::fs::rename(&other, &f).unwrap();
    }
    old_time(&f);
}

fn by_git(case: &Case) -> Out {
    let args: &[&str] = match case.action {
        "merge" | "fast-forward" => &["merge", "-q", "--no-edit", "side"],
        "pick" => &["cherry-pick", "side"],
        "switch" => &["switch", "-q", "side"],
        "stash" => &["stash", "apply", "-q"],
        "merge abort" => &["merge", "--abort"],
        "pick abort" => &["cherry-pick", "--abort"],
        _ => &["cherry-pick", "--skip"],
    };
    git_dated_try(&case.pair.git, T0 + 600, args)
}

/// The engine's answer. An abort of a merge that names `f` to the person as what it would lose has not lost it.
fn by_engine(case: &Case) -> Result<(), String> {
    let git = native_dated(T0 + 600);
    let d = &case.pair.native;
    let at = git.open(d).unwrap();
    let cancel = sgd_core::Cancel::new();
    let done = match case.action {
        "merge" | "fast-forward" => {
            sgd_core::native_write::merge_branch(&git, &at, "main", &head_id(d), "side", None, &cancel).map(drop)
        }
        "pick" => {
            let side = git_ok(d, &["rev-parse", "side"]).trim().to_string();
            git.cherry_pick(&at, &[side], &sgd_core::CherryPickOptions::default(), None, &cancel).map(drop)
        }
        "switch" => git.switch(&at, "side", None, &cancel).map(drop),
        "stash" => {
            let stash = git.stashes(&at).unwrap().remove(0);
            git.apply_stash(&at, &stash, false, &cancel).map(drop)
        }
        "merge abort" => {
            let lost = git.count_lost_with_merge(&at).map_err(|error| error.to_string())?;
            if lost.iter().any(|path| path == "f") {
                return Err("the person is asked about f".to_string());
            }
            git.abort_merge(&at, &lost, None, &cancel).map(drop)
        }
        "pick abort" => git.abort_cherry_pick(&at, None, &cancel),
        _ => git.skip_cherry_pick(&at, None, &cancel).map(drop),
    };
    done.map_err(|error| error.to_string())
}

/// Every action with what `choose` takes, one after the other: what is wrong with Git's answer or the engine's.
fn wrong(actions: &[&'static str], choose: impl Fn(&Case) -> bool) -> Vec<String> {
    let mut cases = Vec::new();
    for action in actions {
        for way in WAYS {
            for settings in SETTINGS {
                cases.push(case(action, way, settings));
            }
        }
    }
    cases.retain(choose);
    assert!(!cases.is_empty());
    // (the change is made in a later second than the index)
    std::thread::sleep(Duration::from_millis(1100));
    let mut wrong = Vec::new();
    for case in &cases {
        case.pair.both(|d| change(d, case.way));
        let name = case.name();
        let (before, head) = (git_ok(&case.pair.native, &["ls-files", "-s"]), head_id(&case.pair.native));
        let text = read(&case.pair.git, "f");

        let git = by_git(case);
        // (a way back does not look into a file that shows, the others do)
        let stops = case.shows() && (case.is_edit || case.goes_back());
        if git.ok() == stops || (read(&case.pair.git, "f") == text) != stops {
            wrong.push(format!("{name}: Git is not as the sheet says: {}", git.text()));
        }

        let engine = by_engine(case);
        if case.is_edit {
            let stages = git_ok(&case.pair.native, &["ls-files", "-s"]);
            if engine.is_ok() || read(&case.pair.native, "f") != "mine\n" {
                wrong.push(format!("{name}: the edit is gone: {engine:?}"));
            } else if stages != before || head_id(&case.pair.native) != head {
                wrong.push(format!("{name}: refused, but something was changed: {engine:?}"));
            }
        } else if engine.is_err() {
            wrong.push(format!("{name}: stopped, and the file has no edit: {engine:?}"));
        } else if read(&case.pair.native, "f") != if case.goes_back() { "base\n" } else { "side\n" } {
            wrong.push(format!("{name}: f is {:?}", read(&case.pair.native, "f")));
        }
    }
    wrong
}

#[test]
fn a_file_with_its_times_put_back_stops_git_as_the_sheet_says_and_the_engine_loses_no_edit() {
    let wrong = wrong(&ACTIONS, |_| true);
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The name of a step without the numbers of the process and of the file in it, which are others in each run.
fn plain(step: &str) -> String {
    // (`sgd-switch-owner.<process>-<8 random characters>.new`)
    let step = match step.split_once("sgd-switch-owner.") {
        Some((before, name)) if name.ends_with(".new") => format!("{before}sgd-switch-owner.new"),
        _ => step.to_string(),
    };
    step.chars().filter(|letter| !letter.is_ascii_digit()).collect()
}

/// The same edit, made by another program while the engine is at work: at each step the engine names, one after the other.
/// Whatever the action answers, the text is there afterwards.
///
/// One step is left out, `worktree:write:f`: there the old file has been dealt with, and what stands at the name is the
/// new, empty file the engine has just made. An edit in the microseconds before it is filled is written over, in Git too:
/// no look comes between the two calls. (When that write fails, what the other program wrote is kept:
/// `native_local_writes/unfinished_file.rs`.)
#[test]
fn an_edit_with_its_times_put_back_is_kept_at_whatever_step_it_is_made() {
    use std::{cell::RefCell, rc::Rc};
    let settings = [(true, "default"), (false, "minimal")];
    let mut cases = Vec::new();
    // (the first action of the process takes steps that no later one does)
    by_engine(&case("switch", ("edited", true), settings[0])).unwrap();
    for action in ACTIONS {
        // the steps of the action, in a run that nobody disturbs
        let steps = Rc::new(RefCell::new(Vec::<String>::new()));
        let seen = steps.clone();
        let undisturbed = case(action, ("edited", true), settings[0]);
        sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
            let mut seen = seen.borrow_mut();
            if !seen.contains(&plain(step)) {
                seen.push(plain(step));
            }
            None
        })));
        let done = by_engine(&undisturbed);
        sgd_core::native_write::set_failpoint(None);
        done.unwrap();
        let steps = steps.borrow().clone();
        assert!(!steps.is_empty(), "{action}");
        let steps = steps.into_iter().filter(|step| step != "worktree:write:f");
        for step in ["(the lock of the index)".to_string()].into_iter().chain(steps) {
            cases.extend(settings.map(|with| (step.clone(), case(action, ("edited", true), with))));
        }
    }
    std::thread::sleep(Duration::from_millis(1100));
    let mut lost = Vec::new();
    for (at, case) in &cases {
        let (f, step) = (case.pair.native.join("f"), at.clone());
        let edited = Rc::new(std::cell::Cell::new(false));
        let done = edited.clone();
        let edit = move || {
            if !done.replace(true) {
                let time = std::fs::metadata(&f).and_then(|meta| meta.modified()).unwrap_or_else(|_| SystemTime::now());
                std::fs::write(&f, "mine\n").unwrap();
                std::fs::File::options().write(true).open(&f).unwrap().set_modified(time).unwrap();
            }
        };
        if at.starts_with('(') {
            sgd_core::native_write::index_txn::set_before_lock_hook(Some(Box::new(edit)));
        } else {
            sgd_core::native_write::set_failpoint(Some(Box::new(move |now| {
                if plain(now) == step {
                    edit();
                }
                None
            })));
        }
        let engine = by_engine(case);
        sgd_core::native_write::index_txn::set_before_lock_hook(None);
        sgd_core::native_write::set_failpoint(None);
        // (what is as young as the index or as the engine's stamp is read again, and it depends on the second whether another
        // file than `f` still is when it is the turn of the case)
        if !edited.get() && at.starts_with("open:") && at != "open:f" {
            println!("{}, at {at}: not read again this time", case.name());
        } else if !edited.get() {
            lost.push(format!("{}, at {at}: the step was not met, nothing was tried", case.name()));
        } else if read(&case.pair.native, "f") != "mine\n" {
            lost.push(format!("{}, at {at}: {engine:?}", case.name()));
        }
    }
    assert!(lost.is_empty(), "{} of {} lost:\n{}", lost.len(), cases.len(), lost.join("\n"));
}

/// The change time also moves without an edit. Between the look and the write: another mode and back, a hard link made and
/// removed. And two names of one file, where the move replaces the first name and so moves the change time of the second.
#[test]
fn a_file_whose_change_time_alone_moves_during_a_switch_is_replaced() {
    for what in ["mode", "link", "two names"] {
        let sandbox = Sandbox::new("change_time_alone");
        let d = sandbox.path("repo");
        git_ok(&sandbox.path("."), &["init", "-q", "-b", "main", "repo"]);
        write(&d, "f", "base\n");
        write(&d, "g", "base\n");
        commit(&d, T0, "one");
        git_ok(&d, &["switch", "-q", "-c", "side"]);
        write(&d, "f", "side\n");
        write(&d, "g", "side\n");
        commit(&d, T0 + 60, "side");
        git_ok(&d, &["switch", "-q", "main"]);
        if what == "two names" {
            std::fs::remove_file(d.join("g")).unwrap();
            std::fs::hard_link(d.join("f"), d.join("g")).unwrap();
        }
        old_time(&d.join("f"));
        old_time(&d.join("g"));
        git_try(&d, &["update-index", "-q", "--refresh"]);
        std::thread::sleep(Duration::from_millis(1100));
        let (at, moved) = (d.clone(), std::rc::Rc::new(std::cell::Cell::new(false)));
        let done = moved.clone();
        // (at the first step after the look; for two names the move does it by itself)
        sgd_core::native_write::set_failpoint(Some(Box::new(move |_| {
            use std::os::unix::fs::PermissionsExt;
            if !done.replace(true) {
                let f = at.join("f");
                let before = std::fs::metadata(&f).unwrap().permissions();
                match what {
                    "mode" => std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap(),
                    "link" => std::fs::hard_link(&f, at.join(".git/link")).unwrap(),
                    _ => {}
                }
                std::fs::set_permissions(&f, before).unwrap();
            }
            None
        })));
        let git = native();
        let answer = git.switch(&git.open(&d).unwrap(), "side", None, &sgd_core::Cancel::new());
        sgd_core::native_write::set_failpoint(None);
        assert!(moved.get(), "{what}: no step");
        assert!(answer.is_ok(), "{what}: {answer:?}");
        assert_eq!((read(&d, "f"), read(&d, "g")), ("side\n".to_string(), "side\n".to_string()), "{what}: {answer:?}");
        assert_eq!(git_ok(&d, &["status", "--porcelain"]), "", "{what}");
    }
}
