//! G2 fix round 2 (finding N4, N5, N7): a failure injected at every step of a rename, a create, a delete and a switch
//! from a remote branch, and a process that dies there, never loses a branch, a commit or a reflog line that existed.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{create_branch, delete_branch, rename_branch, set_failpoint, switch_branch};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Fail,
    Die,
}

/// Everything that must not be lost: every ref (loose and packed) with its value, and every line of every reflog
/// file (the temporary file that holds a reflog during a rename included).
struct Ledger {
    refs: BTreeMap<String, String>,
    log_lines: BTreeSet<String>,
    config: String,
}

fn ledger(dir: &Path) -> Ledger {
    let refs = git_ok(dir, &["for-each-ref", "--format=%(refname) %(objectname)"])
        .lines()
        .filter_map(|l| l.split_once(' ').map(|(a, b)| (a.to_string(), b.to_string())))
        .collect();
    let mut log_lines = BTreeSet::new();
    fn walk(at: &Path, out: &mut BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(at) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if let Ok(bytes) = std::fs::read(&path) {
                for line in String::from_utf8_lossy(&bytes).lines() {
                    out.insert(normalize_reflog(line));
                }
            }
        }
    }
    walk(&git_dir(dir).join("logs"), &mut log_lines);
    Ledger { refs, log_lines, config: read(&git_dir(dir), "config") }
}

/// Runs `call` with the failure (or death) injected at `step`. The second value is whether the step was reached.
fn run_with_hit(
    step: &'static str,
    mode: Mode,
    call: impl FnOnce() -> anyhow::Result<()>,
) -> (Option<anyhow::Result<()>>, bool) {
    let hit = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = hit.clone();
    set_failpoint(Some(Box::new(move |name| {
        (name == step).then(|| {
            seen.set(true);
            mode == Mode::Die
        })
    })));
    let outcome = catch_unwind(AssertUnwindSafe(call));
    set_failpoint(None);
    (outcome.ok(), hit.get())
}

fn run_with(step: &'static str, mode: Mode, call: impl FnOnce() -> anyhow::Result<()>) -> Option<anyhow::Result<()>> {
    run_with_hit(step, mode, call).0
}

fn fixture(name: &str) -> (Sandbox, Pair) {
    let sb = Sandbox::new(name);
    let pair = Pair::new(&sb);
    let d = &pair.native;
    git_ok(d, &["config", "branch.other.remote", "origin"]);
    git_ok(d, &["config", "branch.other.merge", "refs/heads/other"]);
    git_ok(d, &["config", "branch.other.note", "kept"]);
    git_ok(d, &["switch", "-q", "other"]);
    (sb, pair)
}

fn no_lost_refs(before: &Ledger, after: &Ledger, allowed_gone: &[&str], what: &str) {
    for (name, id) in &before.refs {
        if allowed_gone.contains(&name.as_str()) {
            continue;
        }
        assert_eq!(after.refs.get(name), Some(id), "{what}: {name} is lost or moved");
    }
}

fn no_lost_log_lines(before: &Ledger, after: &Ledger, what: &str) {
    for line in &before.log_lines {
        assert!(after.log_lines.contains(line), "{what}: a reflog line is lost: {line}");
    }
}

const RENAME_STEPS: [&str; 8] = [
    "rename:config-lock",
    "rename:stage-log",
    "rename:temporary-ref",
    "rename:old-ref",
    "rename:new-ref",
    "rename:install-log",
    "rename:config",
    "rename:head",
];

fn rename_case(old: &str, new: &str, step: &'static str, mode: Mode) {
    let what = format!("rename {old} to {new}, {mode:?} at {step}");
    let (sb, pair) = fixture(&format!("g2fix2_rename_{}_{}", new.replace('/', "_"), step.replace(':', "_")));
    let _keep = &sb;
    let d = pair.native.clone();
    let before = ledger(&d);
    let snap = snapshot(&d);
    let location = pair.location();
    let (outcome, hit) = run_with_hit(step, mode, || rename_branch(&native(), &location, old, new, &Cancel::new()));
    if !hit {
        // this step is not part of this kind of rename: the call must simply have worked
        assert!(matches!(outcome, Some(Ok(()))), "{what}: a rename that never reached the step must succeed");
        return;
    }
    let after = ledger(&d);
    let (old_ref, new_ref) = (format!("refs/heads/{old}"), format!("refs/heads/{new}"));
    // the old name may go only when the new one has the same value
    let old_gone = !after.refs.contains_key(&old_ref);
    let tip = before.refs.get(&old_ref);
    let new_there = after.refs.get(&new_ref) == tip;
    // a process that died between taking the old name and making the new one leaves the branch under a temporary
    // name (`refs/heads/sgd-renaming-*`) and its reflog in a file of its own: found, not lost
    let kept_aside = mode == Mode::Die
        && after.refs.iter().any(|(name, id)| name.starts_with("refs/heads/sgd-renaming-") && Some(id) == tip);
    if old_gone {
        assert!(new_there || kept_aside, "{what}: the old name is gone and the new one is not there");
    }
    no_lost_refs(&before, &after, &[old_ref.as_str()], &what);
    no_lost_log_lines(&before, &after, &what);
    // HEAD names a branch that exists (or the one it named)
    let head = read(&git_dir(&d), "HEAD");
    let named = head.trim().strip_prefix("ref: ").map(str::to_string);
    assert!(
        // the one case no code can mend: HEAD itself cannot be written, and the error says so (checked below)
        step == "rename:head" && old_gone
            // a process that dies after the old name went and before HEAD was moved leaves HEAD naming a branch
            // that is not there, with the branch itself and its reflog safe under the new (or a temporary) name
            || mode == Mode::Die && (kept_aside || new_there)
            || named.as_ref().is_some_and(|n| after.refs.contains_key(n)),
        "{what}: HEAD names nothing that exists: {head:?}"
    );
    match (mode, outcome) {
        (Mode::Fail, Some(Err(error))) => {
            // a refusal before any ref changed leaves everything as it was
            if matches!(step, "rename:config-lock" | "rename:stage-log")
                || (step == "rename:new-ref" && new == "renamed")
            {
                assert_eq!(snapshot(&d), snap, "{what}: a refusal changes nothing ({error})");
            }
            assert!(lock_files(&d).is_empty(), "{what}: locks left: {:?}", lock_files(&d));
            if step == "rename:head" && old_gone {
                assert!(format!("{error:#}").contains("HEAD"), "{what}: the error must name HEAD: {error:#}");
            }
            // the message must not claim a name is still there when it is not
            let text = format!("{error:#}");
            if old_gone {
                assert!(!text.contains(&format!("'{old}' is still there")), "{what}: {text}");
            }
        }
        (Mode::Fail, Some(Ok(()))) => panic!("{what}: the injected failure did not fail the call"),
        (Mode::Fail, None) => panic!("{what}: a failure panicked"),
        (Mode::Die, _) => {}
    }
    evidence(&format!("g2fix2 {what}"), "no ref, commit or reflog line lost");
}

#[test]
fn a_rename_that_fails_or_dies_at_any_step_loses_nothing() {
    for (old, new) in [("other", "renamed"), ("other", "other/y")] {
        for step in RENAME_STEPS {
            for mode in [Mode::Fail, Mode::Die] {
                rename_case(old, new, step, mode);
            }
        }
    }
}

#[test]
fn a_rename_to_a_folder_with_the_config_lock_held_changes_nothing() {
    let (_sb, pair) = fixture("g2fix2_rename_lock");
    let d = &pair.native;
    std::fs::write(git_dir(d).join("config.lock"), "").unwrap();
    let snap = snapshot(d);
    let error = rename_branch(&native(), &pair.location(), "other", "other/y", &Cancel::new()).unwrap_err();
    assert!(is_lock(&error), "{error:#}");
    assert_eq!(snapshot(d), snap, "nothing changed");
}

#[test]
fn a_rename_whose_old_reflog_cannot_be_read_stops_before_changing_anything() {
    let (_sb, pair) = fixture("g2fix2_rename_log");
    let d = &pair.native;
    // a folder where the reflog file should be: reading it is an error, not "empty"
    let log = git_dir(d).join("logs/refs/heads/other");
    std::fs::remove_file(&log).unwrap();
    std::fs::create_dir_all(&log).unwrap();
    let before = ledger(d);
    let result = rename_branch(&native(), &pair.location(), "other", "renamed", &Cancel::new());
    let after = ledger(d);
    assert!(result.is_err(), "the unreadable reflog stops the rename");
    assert_eq!(before.refs, after.refs);
    assert!(lock_files(d).is_empty());
}

fn create_case(step: &'static str, mode: Mode) {
    let what = format!("create, {mode:?} at {step}");
    let sb = Sandbox::new(&format!("g2fix2_create_{}_{:?}", step.replace(':', "_"), mode));
    let pair = Pair::new(&sb);
    let d = pair.native.clone();
    git_ok(&d, &["config", "branch.autosetupmerge", "always"]);
    // settings a branch of this name left behind: Git keeps them, an undo must too
    git_ok(&d, &["config", "branch.fresh.note", "kept"]);
    let before = ledger(&d);
    let head = read(&git_dir(&d), "HEAD");
    let location = pair.location();
    let outcome = run_with(step, mode, || create_branch(&native(), &location, "fresh", &Cancel::new()));
    let after = ledger(&d);
    no_lost_refs(&before, &after, &[], &what);
    no_lost_log_lines(&before, &after, &what);
    if mode == Mode::Fail {
        let Some(Err(_)) = outcome else { panic!("{what}: the call must fail") };
        assert!(!after.refs.contains_key("refs/heads/fresh"), "{what}: the branch was not taken back");
        assert_eq!(read(&git_dir(&d), "HEAD"), head, "{what}: HEAD moved");
        assert_eq!(after.config, before.config, "{what}: the settings are not as they were");
        assert!(lock_files(&d).is_empty(), "{what}: locks left");
    }
    evidence(&format!("g2fix2 {what}"), "no ref, commit or reflog line lost");
}

#[test]
fn a_create_that_fails_or_dies_at_any_step_loses_nothing_and_a_failure_restores_the_settings() {
    for step in ["create:ref", "create:upstream", "create:head"] {
        for mode in [Mode::Fail, Mode::Die] {
            create_case(step, mode);
        }
    }
}

fn delete_case(step: &'static str, mode: Mode) {
    let what = format!("delete, {mode:?} at {step}");
    let sb = Sandbox::new(&format!("g2fix2_delete_{}_{:?}", step.replace(':', "_"), mode));
    let pair = Pair::new(&sb);
    let d = pair.native.clone();
    git_ok(&d, &["config", "branch.other.note", "kept"]);
    let tip = branch_id(&d, "other").unwrap();
    let before = ledger(&d);
    let snap = snapshot(&d);
    let location = pair.location();
    let outcome = run_with(step, mode, || delete_branch(&native(), &location, "other", true, &Cancel::new()).map(drop));
    let after = ledger(&d);
    no_lost_refs(&before, &after, &["refs/heads/other"], &what);
    // the commit is never lost
    assert!(git_try(&d, &["cat-file", "-e", &tip]).ok(), "{what}: the commit is gone");
    if mode == Mode::Fail {
        let Some(Err(error)) = outcome else { panic!("{what}: the call must fail") };
        if step == "delete:ref" {
            assert_eq!(snapshot(&d), snap, "{what}: a refusal before the ref goes changes nothing");
        } else {
            assert!(is_partial(&error), "{what}: the branch is gone and the error must say so: {error:#}");
            assert!(!after.refs.contains_key("refs/heads/other"));
        }
        assert!(lock_files(&d).is_empty(), "{what}: locks left");
    }
    evidence(&format!("g2fix2 {what}"), "no ref other than the deleted one, and no commit, lost");
}

#[test]
fn a_delete_that_fails_or_dies_at_any_step_loses_no_other_branch_and_no_commit() {
    for step in ["delete:ref", "delete:config"] {
        for mode in [Mode::Fail, Mode::Die] {
            delete_case(step, mode);
        }
    }
}

/// A byte that is not UTF-8 does not stop a delete: Git reads such a file, and the one left is Git's.
#[test]
fn a_delete_with_a_config_that_is_not_utf_8_leaves_gits_file() {
    let sb = Sandbox::new("g2fix2_delete_config_bytes");
    let pair = Pair::new(&sb);
    for d in [&pair.git, &pair.native] {
        git_ok(d, &["config", "branch.other.remote", "origin"]);
        let path = git_dir(d).join("config");
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.extend_from_slice(b"\n# \xe9\xe8\n[branch \"other\"]\n\tdescription = J\xf6rg\n[x]\n\ty = \xff\n");
        std::fs::write(&path, &bytes).unwrap();
    }
    git_ok(&pair.git, &["branch", "-q", "-D", "other"]);
    delete_branch(&native(), &pair.location(), "other", true, &Cancel::new()).unwrap();
    let config = |d: &Path| std::fs::read(git_dir(d).join("config")).unwrap().escape_ascii().to_string();
    assert_eq!(config(&pair.native), config(&pair.git));
    assert!(!ledger_refs(&pair.native).contains("refs/heads/other"));
}

/// The settings cannot be edited: the delete of `other` is refused, and the branch, its log and its settings stay.
fn delete_is_refused(name: &str, words: &str, arrange: impl FnOnce(&Path)) {
    let (_sb, pair) = fixture(name);
    let d = &pair.native;
    git_ok(d, &["switch", "-q", "main"]);
    git_ok(d, &["config", "branch.other.description", "kept"]);
    let admin = git_dir(d);
    let bytes = |file: &str| std::fs::read(admin.join(file)).unwrap();
    let (before, config, log) = (ledger(d), bytes("config"), bytes("logs/refs/heads/other"));
    arrange(&admin);
    let result = delete_branch(&native(), &pair.location(), "other", true, &Cancel::new());
    set_failpoint(None);
    let error = format!("{:#}", result.expect_err("the delete is refused"));
    assert!(error.contains(words), "{error}");
    // a file that this test broke is put back, so that Git can be asked what is there
    let broken = bytes("config") != config;
    if broken {
        assert_eq!(bytes("config"), [config.as_slice(), BROKEN].concat(), "{error}");
        std::fs::write(admin.join("config"), &config).unwrap();
    }
    assert_eq!(ledger(d).refs, before.refs, "the branch is kept: {error}");
    assert_eq!(bytes("logs/refs/heads/other"), log, "{error}");
    assert_eq!(bytes("config"), config, "{error}");
}

const BROKEN: &[u8] = b"[broken\n";

#[test]
fn a_delete_while_config_lock_is_held_keeps_the_branch() {
    delete_is_refused("g2fix2_delete_locked", "config.lock", |admin| {
        std::fs::write(admin.join("config.lock"), "theirs").unwrap();
    });
}

/// The file breaks after the repository was opened: Git refuses a broken configuration, and so does the delete.
#[test]
fn a_delete_with_a_config_that_breaks_before_the_edit_keeps_the_branch() {
    delete_is_refused("g2fix2_delete_broken", "bad config", |admin| {
        let file = admin.join("config");
        set_failpoint(Some(Box::new(move |name| {
            if name == "config:read" {
                let bytes = std::fs::read(&file).unwrap();
                std::fs::write(&file, [bytes.as_slice(), BROKEN].concat()).unwrap();
            }
            None
        })));
    });
}

#[test]
fn a_delete_whose_config_cannot_be_read_keeps_the_branch() {
    delete_is_refused("g2fix2_delete_unread", "cannot read config", |_| {
        set_failpoint(Some(Box::new(|name| (name == "config:read").then_some(false))));
    });
}

/// `packed-refs.new` is what a killed process left: whoever writes it holds `packed-refs.lock`. (`git branch -D` fails on it.)
#[test]
fn a_packed_branch_is_deleted_although_a_killed_process_left_packed_refs_new() {
    let (_sb, pair) = fixture("g2fix2_packed_left");
    let d = &pair.native;
    git_ok(d, &["switch", "-q", "main"]);
    git_ok(d, &["pack-refs", "--all"]);
    let admin = git_dir(d);
    std::fs::write(admin.join("packed-refs.new"), "# pack-refs with: peeled\nhalf").unwrap();
    delete_branch(&native(), &pair.location(), "other", true, &Cancel::new()).unwrap_or_else(|e| panic!("{e:#}"));
    assert!(!ledger_refs(d).contains("refs/heads/other"));
    assert!(ledger_refs(d).contains("refs/heads/main"));
    assert!(!admin.join("packed-refs.new").exists() && !admin.join("packed-refs.lock").exists());
}

fn ledger_refs(dir: &Path) -> String {
    git_ok(dir, &["for-each-ref", "--format=%(refname)"])
}

/// `feat` exists only as `origin/feat`, and adds `n.txt`.
fn remote_fixture(name: &str) -> (Sandbox, Pair) {
    let sb = Sandbox::new(name);
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "feat", "main"]);
        write(d, "n.txt", "n\n");
        git_ok(d, &["add", "n.txt"]);
        git_dated_ok(d, T0 + 400, &["commit", "-q", "-m", "feat"]);
        let id = git_ok(d, &["rev-parse", "feat"]);
        git_ok(d, &["switch", "-q", "main"]);
        git_ok(d, &["branch", "-q", "-D", "feat"]);
        git_ok(d, &["remote", "add", "origin", "https://example.com/r.git"]);
        git_ok(d, &["update-ref", "refs/remotes/origin/feat", id.trim()]);
    });
    (sb, pair)
}

#[test]
fn a_remote_only_switch_that_cannot_make_its_branch_changes_nothing() {
    for step in ["switch:branch-ref", "switch:upstream"] {
        let (_sb, pair) = remote_fixture(&format!("g2fix2_remote_{}", step.replace(':', "_")));
        let d = &pair.native;
        let snap = snapshot(d);
        let location = pair.location();
        let outcome = run_with(step, Mode::Fail, || switch_branch(&native(), &location, "feat", &Cancel::new()));
        assert!(matches!(outcome, Some(Err(_))), "{step}: the call must fail");
        assert_eq!(snapshot(d), snap, "{step}: nothing changed: no branch, no setting, no file");
        assert!(lock_files(d).is_empty());
    }
}

#[test]
fn a_remote_only_switch_with_config_lock_held_changes_nothing() {
    let (_sb, pair) = remote_fixture("g2fix2_remote_lock");
    let d = &pair.native;
    std::fs::write(git_dir(d).join("config.lock"), "").unwrap();
    let snap = snapshot(d);
    let error = switch_branch(&native(), &pair.location(), "feat", &Cancel::new()).unwrap_err();
    assert!(is_lock(&error) || !is_partial(&error), "{error:#}");
    assert_eq!(snapshot(d), snap, "the files, the index, the branches and HEAD are as they were");
}

#[test]
fn switching_again_after_a_switch_stopped_before_moving_head_finishes_it() {
    let (_sb, pair) = remote_fixture("g2fix2_switch_again");
    git_ok(&pair.git, &["switch", "-q", "feat"]);
    let d = &pair.native;
    let location = pair.location();
    let first = run_with("switch:head", Mode::Fail, || switch_branch(&native(), &location, "feat", &Cancel::new()));
    let Some(Err(error)) = first else { panic!("the first switch must stop") };
    assert!(is_partial(&error), "{error:#}");
    assert!(d.join("n.txt").exists(), "the files are the target's");
    switch_branch(&native(), &location, "feat", &Cancel::new()).expect("the second switch finishes it");
    assert_same("switch finished by a second call", &pair);
}
