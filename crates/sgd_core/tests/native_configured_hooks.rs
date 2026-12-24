//! Hooks that the configuration names (`hook.<name>.event`, `hook.<name>.command`) against Git as the oracle. Git 2.56.1
//! runs them beside the hook files; the engine does not yet, so it refuses, by the hook's name and with nothing changed,
//! exactly where Git runs one or stops on the setting. Where Git runs none, nothing is refused.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::{self, CommitRequest};
use sgd_core::{Cancel, Change, CherryPickOptions, Git};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use support::*;

/// The events of githooks(5).
const EVENTS: [&str; 28] = [
    "applypatch-msg",
    "pre-applypatch",
    "post-applypatch",
    "pre-commit",
    "pre-merge-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "pre-rebase",
    "post-checkout",
    "post-merge",
    "pre-push",
    "pre-receive",
    "update",
    "proc-receive",
    "post-receive",
    "post-update",
    "reference-transaction",
    "push-to-checkout",
    "pre-auto-gc",
    "post-rewrite",
    "sendemail-validate",
    "fsmonitor-watchman",
    "p4-changelist",
    "p4-prepare-changelist",
    "p4-post-changelist",
    "p4-pre-submit",
    "post-index-change",
];

/// The hooks of the global file have no event, so they are nothing to the other tests: a level below gives them one.
fn with_global_settings() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let global = &environment().global;
        let mut text = std::fs::read_to_string(global).unwrap();
        text.push_str("[hook \"g-command\"]\n\tcommand = exit 1\n[hook \"g-off\"]\n\tenabled = false\n");
        text.push_str("[hook \"g-on\"]\n\tenabled = true\n");
        std::fs::write(global, text).unwrap();
    });
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn config(dir: &Path) -> PathBuf {
    git_dir(dir).join("config")
}

fn append(dir: &Path, text: &str) {
    let old = std::fs::read_to_string(config(dir)).unwrap();
    std::fs::write(config(dir), format!("{old}{text}")).unwrap();
}

/// What `action` says of the settings `text`: `Ok` when it did what was asked, else the refusal, after a look whether
/// anything has changed.
fn with_settings(dir: &Path, text: &str, action: impl FnOnce() -> anyhow::Result<()>) -> Result<(), String> {
    let old = std::fs::read_to_string(config(dir)).unwrap();
    let before = snapshot(dir);
    append(dir, text);
    let result = action();
    let Err(error) = result else { return Ok(()) };
    let refused = sgd_core::unsupported(&error).is_some() || sgd_core::network_refused(&error).is_some();
    assert!(refused, "not a refusal by name: {error:#}\n{text}");
    assert_eq!(std::fs::read_to_string(config(dir)).unwrap(), format!("{old}{text}"));
    std::fs::write(config(dir), old).unwrap();
    assert_eq!(snapshot(dir), before, "refused, and changed: {error:#}\n{text}");
    Err(format!("{error:#}"))
}

/// Each case: its settings, and the setting a refusal names. `@` is a command that leaves a note.
#[test]
fn a_hook_counts_when_git_runs_it_or_stops_on_it() {
    common::require_git_at_least(2, 56);
    with_global_settings();
    let on = "event = pre-commit\ncommand = \"@\"\n";
    let cases: Vec<(String, &str)> = vec![
        (format!("[hook \"a\"]\n{on}"), "hook.a"),
        ("[hook \"a\"]\nevent = pre-commit\ncommand = \"exit 1\"\n".into(), "hook.a"),
        ("[hook \"a\"]\nevent = pre-commit\n".into(), "hook.a.command"),
        ("[hook \"a\"]\nevent = pre-commit\ncommand =\n".into(), "hook.a"),
        (format!("[hook \"a\"]\n{on}command =\n"), "hook.a"),
        ("[hook \"a\"]\nevent = pre-commit\ncommand\n".into(), "hook.a.command"),
        ("[hook \"a\"]\nevent\ncommand = \"@\"\n".into(), "hook.a.event"),
        (format!("[hook \"a\"]\n{on}enabled = false\n"), ""),
        (format!("[hook \"a\"]\nenabled = false\n{on}"), ""),
        (format!("[hook \"a\"]\nenabled = false\n{on}enabled = true\n"), "hook.a"),
        (format!("[hook \"a\"]\n{on}enabled = OFF\n"), ""),
        (format!("[hook \"a\"]\n{on}enabled = 0\n"), ""),
        (format!("[hook \"a\"]\n{on}enabled = 2\n"), "hook.a"),
        (format!("[hook \"a\"]\n{on}enabled =\n"), ""),
        (format!("[hook \"a\"]\n{on}enabled\n"), "hook.a.enabled"),
        (format!("[hook \"a\"]\n{on}enabled = maybe\n"), "hook.a"),
        (format!("[hook \"a\"]\n{on}enabled = false\nenabled = maybe\n"), ""),
        ("[hook \"a\"]\nevent = pre-commit\nevent =\ncommand = \"@\"\n".into(), ""),
        ("[hook \"a\"]\nevent = pre-commit\nevent =\nevent = pre-commit\ncommand = \"@\"\n".into(), "hook.a"),
        ("[hook \"a\"]\nevent = pre-push\nevent = pre-commit\ncommand = \"@\"\n".into(), "hook.a"),
        ("[hook \"a\"]\nevent = pre-push\ncommand = \"@\"\n".into(), ""),
        ("[hook \"a\"]\nevent = Pre-Commit\ncommand = \"@\"\n".into(), ""),
        ("[hook \"a\"]\nevent = \"pre-commit \"\ncommand = \"@\"\n".into(), ""),
        ("[HOOK \"a\"]\nEVENT = pre-commit\nCommand = \"@\"\n".into(), "hook.a"),
        // the case of a name counts
        ("[hook \"A\"]\nevent = pre-commit\n[hook \"a\"]\ncommand = \"@\"\n".into(), "hook.A.command"),
        ("[hook \"a.b.c\"]\nevent = pre-commit\ncommand = \"@\"\n".into(), "hook.a.b.c"),
        ("[hook \"\"]\nevent = pre-commit\ncommand = \"@\"\n".into(), "hook."),
        ("[hook]\nevent = pre-commit\ncommand = \"@\"\n".into(), ""),
        ("[hook]\njobs\n".into(), ""),
        // the event as a whole
        (format!("[hook \"a\"]\n{on}[hook \"pre-commit\"]\nenabled = false\n"), ""),
        (format!("[hook \"a\"]\n{on}[hook \"pre-commit\"]\nenabled = false\nenabled = true\n"), "hook.a"),
        (format!("[hook \"a\"]\n{on}[hook \"pre-push\"]\nenabled = false\n"), "hook.a"),
        ("[hook \"pre-commit\"]\ncommand = \"@\"\n".into(), ""),
        ("[hook \"pre-commit\"]\njobs\n".into(), "hook.pre-commit.jobs"),
        // Git stops at these whatever the event
        ("[hook \"a\"]\nevent = pre-push\n".into(), "hook.a.command"),
        ("[hook \"a\"]\nevent = my-tool\n".into(), "hook.a.command"),
        ("[hook \"a\"]\nevent = pre-commit\n[hook \"pre-commit\"]\nenabled = false\n".into(), "hook.a.command"),
        ("[hook \"a\"]\nevent = pre-commit\nenabled = false\n".into(), ""),
        ("[hook \"update\"]\nevent = pre-commit\ncommand = \"@\"\n".into(), "hook.update.event"),
        ("[hook \"update\"]\nevent = pre-commit\ncommand = \"@\"\nenabled = false\n".into(), "hook.update.event"),
        ("[hook \"update\"]\nevent = pre-commit\nevent =\ncommand = \"@\"\n".into(), "hook.update.event"),
        ("[hook \"update\"]\nevent =\ncommand = \"@\"\n".into(), ""),
        ("[hook \"a\"]\nmy-key\n".into(), "hook.a.my-key"),
        // two levels: the repository's comes after the person's
        ("[hook \"g-command\"]\nevent = pre-commit\n".into(), "hook.g-command"),
        (format!("[hook \"g-off\"]\n{on}"), ""),
        (format!("[hook \"g-off\"]\n{on}enabled = true\n"), "hook.g-off"),
        (format!("[hook \"g-on\"]\n{on}enabled = false\n"), ""),
    ];
    let sb = Sandbox::new("configured_cases");
    let first = Pair::empty(&sb);
    first.both(|d| {
        write(d, "a.txt", "a\n");
        git_ok(d, &["add", "a.txt"]);
    });
    for (number, (text, names)) in cases.iter().enumerate() {
        let (g, n) = (sb.path(&format!("g{number}")), sb.path(&format!("n{number}")));
        copy(&first.git, &g);
        copy(&first.native, &n);
        let note = sb.path(&format!("note{number}"));
        let text = text.replace('@', &format!("echo ran >> '{}'; true", note.display().to_string().replace('\\', "/")));
        append(&g, &text);
        let oracle = git_try(&g, &["commit", "-q", "-m", "one"]);
        let git_has_it = note.exists() || !oracle.ok();
        assert_eq!(git_has_it, !names.is_empty(), "the premise about Git: {}\n{text}", oracle.text());
        let request = CommitRequest { message: "one".into(), default_identity: None };
        let ours = with_settings(&n, &text, || {
            native_write::commit(&native(), &location(&n), &request, &Cancel::new()).map(drop)
        });
        match ours {
            Ok(()) => assert!(!git_has_it, "the commit went past a hook that Git runs:\n{text}"),
            Err(said) => {
                assert!(git_has_it, "refused for a hook that Git does not run: {said}\n{text}");
                assert!(said.contains(names) && said.contains("othing was changed"), "{names}: {said}");
            }
        }
    }
}

/// A folder with `work` and the bare repository `remote.git` beside it, which has a commit that `work` has not.
fn fixture(root: &Path) {
    let (work, other) = (root.join("work"), root.join("other"));
    std::fs::create_dir_all(&work).unwrap();
    git_ok(&work, &["init", "-q", "--initial-branch=main"]);
    for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
        git_ok(&work, &["config", key, value]);
    }
    let commit = |name: &str, text: &str, time: i64| {
        write(&work, name, text);
        git_ok(&work, &["add", name]);
        git_dated_ok(&work, T0 + time, &["commit", "-q", "-m", name]);
    };
    commit("a.txt", "a\n", 0);
    commit("b.txt", "b\n", 10);
    git_ok(&work, &["switch", "-q", "-c", "side", "HEAD~1"]);
    commit("s.txt", "s\n", 20);
    git_ok(&work, &["switch", "-q", "main"]);
    git_ok(&work, &["switch", "-q", "-c", "ahead"]);
    commit("n.txt", "n\n", 30);
    git_ok(&work, &["switch", "-q", "main"]);
    git_ok(root, &["init", "-q", "--bare", "--initial-branch=main", "remote.git"]);
    git_ok(&work, &["remote", "add", "origin", "../remote.git"]);
    git_ok(&work, &["push", "-q", "-u", "origin", "main"]);
    git_ok(root, &["clone", "-q", "remote.git", "other"]);
    write(&other, "o.txt", "o\n");
    git_ok(&other, &["add", "o.txt"]);
    git_dated_ok(&other, T0 + 40, &["commit", "-q", "-m", "o"]);
    git_ok(&other, &["push", "-q", "origin", "HEAD:main"]);
    std::fs::remove_dir_all(&other).unwrap();
}

/// A copy of a [`fixture`], whose index knows the files of the copy.
fn copy_fixture(from: &Path, to: &Path) {
    copy(from, to);
    git_try(&to.join("work"), &["update-index", "-q", "--refresh"]);
}

type Action = fn(&Git, &Path) -> anyhow::Result<()>;

struct Operation {
    name: &'static str,
    /// Before the hooks are there.
    prepare: fn(&Path),
    command: &'static [&'static str],
    action: Action,
    /// Events the engine refuses although this command does not run them (it asks before it knows which kind it is).
    also: &'static [&'static str],
}

fn head(dir: &Path) -> String {
    git_ok(dir, &["rev-parse", "HEAD"]).trim().to_string()
}

/// The one change there is.
fn changed(git: &Git, dir: &Path) -> Vec<Change> {
    let changes = git.status(&location(dir)).unwrap().changes;
    assert_eq!(changes.len(), 1, "{changes:?}");
    changes
}

fn stash_entry(git: &Git, dir: &Path) -> sgd_core::StashEntry {
    git.stashes(&location(dir)).unwrap().remove(0)
}

fn merge(git: &Git, dir: &Path, branch: &str) -> anyhow::Result<()> {
    native_write::merge_branch(git, &location(dir), "main", &head(dir), branch, None, &Cancel::new())
}

const NOTHING: fn(&Path) = |_| {};
const EDITED: fn(&Path) = |d| write(d, "a.txt", "edited\n");
const STASHED: fn(&Path) = |d| {
    EDITED(d);
    git_ok(d, &["stash", "-q"]);
};
const STAGED: fn(&Path) = |d| {
    EDITED(d);
    git_ok(d, &["add", "a.txt"]);
};

const OPERATIONS: [Operation; 21] = [
    Operation {
        name: "commit",
        prepare: STAGED,
        command: &["commit", "-q", "-m", "x"],
        action: |git, d| {
            let request = CommitRequest { message: "x".into(), default_identity: None };
            native_write::commit(git, &location(d), &request, &Cancel::new()).map(drop)
        },
        also: &[],
    },
    Operation {
        name: "stage",
        prepare: EDITED,
        command: &["add", "-A", "a.txt"],
        action: |git, d| git.stage(&location(d), &changed(git, d)),
        also: &[],
    },
    Operation {
        name: "unstage",
        prepare: STAGED,
        command: &["restore", "--staged", "a.txt"],
        action: |git, d| git.unstage(&location(d), &changed(git, d)),
        also: &[],
    },
    Operation {
        name: "new branch",
        prepare: NOTHING,
        command: &["switch", "-q", "-c", "new"],
        action: |git, d| native_write::create_branch(git, &location(d), "new", &Cancel::new()),
        also: &[],
    },
    Operation {
        name: "delete a branch",
        prepare: NOTHING,
        command: &["branch", "-q", "-D", "side"],
        action: |git, d| native_write::delete_branch(git, &location(d), "side", true, &Cancel::new()).map(drop),
        also: &[],
    },
    Operation {
        name: "rename a branch",
        prepare: NOTHING,
        command: &["branch", "-m", "side", "side2"],
        action: |git, d| native_write::rename_branch(git, &location(d), "side", "side2", &Cancel::new()),
        also: &[],
    },
    Operation {
        name: "switch",
        prepare: NOTHING,
        command: &["switch", "-q", "side"],
        action: |git, d| native_write::switch_branch(git, &location(d), "side", &Cancel::new()),
        also: &[],
    },
    Operation {
        name: "merge",
        prepare: NOTHING,
        command: &["merge", "-q", "--no-edit", "side"],
        action: |git, d| merge(git, d, "side"),
        also: &[],
    },
    Operation {
        name: "merge, a fast-forward",
        prepare: NOTHING,
        command: &["merge", "-q", "ahead"],
        action: |git, d| merge(git, d, "ahead"),
        also: &["pre-merge-commit", "prepare-commit-msg", "commit-msg"],
    },
    Operation {
        name: "abort a merge",
        prepare: |d| drop(git_ok(d, &["merge", "-q", "--no-commit", "--no-ff", "side"])),
        command: &["merge", "--abort"],
        action: |git, d| {
            git.abort_merge(&location(d), &git.count_lost_with_merge(&location(d))?, None, &Cancel::new()).map(drop)
        },
        also: &[],
    },
    Operation {
        name: "cherry-pick",
        prepare: NOTHING,
        command: &["cherry-pick", "side"],
        action: |git, d| {
            let side = git_ok(d, &["rev-parse", "side"]).trim().to_string();
            git.cherry_pick(&location(d), &[side], &CherryPickOptions::default(), None, &Cancel::new()).map(drop)
        },
        also: &[],
    },
    Operation {
        name: "undo",
        prepare: NOTHING,
        command: &["reset", "-q", "--soft", "HEAD~1"],
        action: |git, d| native_write::undo_commit(git, &location(d), "main", &head(d), &Cancel::new()).map(drop),
        also: &["post-index-change"],
    },
    Operation {
        name: "squash",
        prepare: |d| drop(git_ok(d, &["switch", "-q", "ahead"])),
        command: &["update-ref", "refs/heads/ahead", "HEAD~2"],
        action: |git, d| {
            let ids: Vec<String> = git_ok(d, &["rev-list", "-2", "HEAD"]).lines().map(str::to_string).collect();
            git.squash_commits(&location(d), "ahead", &head(d), &ids, "both", None)
        },
        also: &[],
    },
    Operation {
        name: "stash",
        prepare: EDITED,
        command: &["stash", "push", "-q"],
        action: |git, d| git.stash(&location(d), None, true, &Cancel::new()).map(drop),
        also: &[],
    },
    Operation {
        name: "apply a stash",
        prepare: STASHED,
        command: &["stash", "apply", "-q"],
        action: |git, d| git.apply_stash(&location(d), &stash_entry(git, d), false, &Cancel::new()).map(drop),
        also: &[],
    },
    Operation {
        name: "pop a stash",
        prepare: STASHED,
        command: &["stash", "pop", "-q"],
        action: |git, d| git.apply_stash(&location(d), &stash_entry(git, d), true, &Cancel::new()).map(drop),
        also: &[],
    },
    Operation {
        name: "drop a stash",
        prepare: STASHED,
        command: &["stash", "drop", "-q"],
        action: |git, d| git.drop_stash(&location(d), &stash_entry(git, d), &Cancel::new()),
        also: &[],
    },
    Operation {
        name: "new worktree",
        prepare: NOTHING,
        command: &["worktree", "add", "-q", "../linked", "side"],
        action: |git, d| {
            git.add_worktree(&location(d), &d.with_file_name("linked"), "side", None, None, &Cancel::new())
        },
        also: &[],
    },
    Operation {
        name: "fetch",
        prepare: NOTHING,
        command: &["fetch", "-q"],
        action: |git, d| git.fetch(&location(d), &Cancel::new(), None),
        also: &[],
    },
    Operation {
        name: "pull",
        prepare: NOTHING,
        command: &["pull", "-q", "--ff-only"],
        action: |git, d| git.pull(&location(d), None),
        also: &[],
    },
    Operation {
        name: "push",
        prepare: |d| drop(git_ok(d, &["switch", "-q", "side"])),
        command: &["push", "-q", "-u", "origin", "side"],
        action: |git, d| git.push(&location(d), "side", Some("origin"), None),
        also: &[],
    },
];

/// Every operation is refused for the events Git runs for it, one at a time, and for no other.
#[test]
fn an_operation_is_refused_for_the_events_git_runs_for_it() {
    common::require_git_at_least(2, 56);
    with_global_settings();
    let sb = Sandbox::new("configured_operations");
    let base = sb.path("base");
    fixture(&base);
    let mut wrong = Vec::new();
    for (number, operation) in OPERATIONS.iter().enumerate() {
        let ready = sb.path(&format!("ready{number}"));
        copy_fixture(&base, &ready);
        (operation.prepare)(&ready.join("work"));

        let asked = sb.path(&format!("git{number}"));
        copy_fixture(&ready, &asked);
        let note = sb.path(&format!("events{number}"));
        let logger = |event: &str| {
            let note = note.display().to_string().replace('\\', "/");
            format!("[hook \"log-{event}\"]\nevent = {event}\ncommand = \"f() {{ echo {event} >> '{note}'; }}; f\"\n")
        };
        append(&asked.join("work"), &EVENTS.iter().map(|event| logger(event)).collect::<String>());
        let oracle = git_try(&asked.join("work"), operation.command);
        assert!(oracle.ok(), "{}: {}", operation.name, oracle.text());
        let runs: BTreeSet<String> =
            std::fs::read_to_string(&note).unwrap_or_default().lines().map(str::to_string).collect();
        assert!(!runs.is_empty(), "{}: Git ran no hook at all", operation.name);

        let mut refused = BTreeSet::new();
        for event in EVENTS {
            let ours = sb.path(&format!("ours{number}-{event}"));
            copy_fixture(&ready, &ours);
            let work = ours.join("work");
            let text = format!("[hook \"check\"]\nevent = {event}\ncommand = exit 1\n");
            match with_settings(&work, &text, || (operation.action)(&native(), &work)) {
                Ok(()) => {}
                Err(said) => {
                    assert!(said.contains("hook.check") && said.contains(event), "{}: {said}", operation.name);
                    // the rest of the folder as well: no linked worktree, nothing sent
                    assert!(!ours.join("linked").exists());
                    let there = |root: &Path| git_ok(&root.join("remote.git"), &["for-each-ref"]);
                    assert_eq!(there(&ours), there(&ready));
                    refused.insert(event.to_string());
                }
            }
            std::fs::remove_dir_all(&ours).unwrap();
        }
        let expected: BTreeSet<String> =
            runs.iter().cloned().chain(operation.also.iter().map(|event| event.to_string())).collect();
        evidence("configured hooks", format!("{}: Git runs {runs:?}, refused for {refused:?}", operation.name));
        if refused != expected {
            wrong.push(format!("{}: refused for {refused:?}, expected {expected:?}", operation.name));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A hook that only the environment names (`GIT_CONFIG_COUNT`, as `git -c` for a program): Git runs it.
#[test]
fn a_hook_of_the_environment_is_not_passed_over() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_environment");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "w.txt", "w\n");
        git_ok(d, &["add", "w.txt"]);
    });
    let variables = [
        ("GIT_CONFIG_COUNT", "2"),
        ("GIT_CONFIG_KEY_0", "hook.env.event"),
        ("GIT_CONFIG_VALUE_0", "pre-commit"),
        ("GIT_CONFIG_KEY_1", "hook.env.command"),
        ("GIT_CONFIG_VALUE_1", "exit 1"),
    ];
    let owned: Vec<(String, String)> = variables.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    assert!(!git_try_env(&pair.git, &owned, &["commit", "-q", "-m", "w"]).ok(), "the premise about Git");
    let before = snapshot(&pair.native);
    let request = CommitRequest { message: "w".into(), default_identity: None };
    let error = native_write::commit(&native_with(&variables), &pair.location(), &request, &Cancel::new()).unwrap_err();
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
    assert_eq!(snapshot(&pair.native), before);
}

/// The setting of a linked worktree (`extensions.worktreeConfig`) is for its commits, and for no others.
#[test]
fn a_hook_of_one_worktree_is_for_that_worktree() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_worktree");
    let base = sb.path("base");
    fixture(&base);
    let (work, linked) = (base.join("work"), base.join("linked"));
    git_ok(&work, &["config", "extensions.worktreeConfig", "true"]);
    git_ok(&work, &["worktree", "add", "-q", "../linked", "side"]);
    git_ok(&linked, &["config", "--worktree", "hook.here.event", "pre-commit"]);
    git_ok(&linked, &["config", "--worktree", "hook.here.command", "exit 1"]);
    for dir in [&work, &linked] {
        write(dir, "w.txt", "w\n");
        git_ok(dir, &["add", "w.txt"]);
    }
    let request = CommitRequest { message: "w".into(), default_identity: None };
    let ours = |dir: &Path| native_write::commit(&native(), &location(dir), &request, &Cancel::new());
    let before = head(&linked);
    let error = ours(&linked).unwrap_err();
    assert!(sgd_core::unsupported(&error).is_some() && error.to_string().contains("hook.here"), "{error:#}");
    assert_eq!(head(&linked), before);
    assert!(!git_try(&linked, &["commit", "-q", "-m", "w"]).ok(), "the premise about Git");
    ours(&work).unwrap();
}

/// A push into a folder runs the hooks of the repository there.
#[test]
fn a_push_into_a_folder_whose_configuration_names_a_hook_is_refused() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_target");
    for event in ["pre-receive", "update", "post-receive", "post-update", "reference-transaction", "pre-commit"] {
        let base = sb.path(event);
        fixture(&base);
        let (work, remote) = (base.join("work"), base.join("remote.git"));
        git_ok(&work, &["switch", "-q", "side"]);
        git_ok(&remote, &["config", "hook.there.event", event]);
        git_ok(&remote, &["config", "hook.there.command", "exit 1"]);
        let has_it = || git_try(&remote, &["rev-parse", "-q", "--verify", "side"]).ok();
        let ours = native().push(&location(&work), "side", Some("origin"), None);
        if event == "pre-commit" {
            ours.unwrap();
            assert!(has_it());
            continue;
        }
        let error = ours.unwrap_err();
        let refusal = sgd_core::network_refused(&error).unwrap_or_else(|| panic!("{event}: {error:#}"));
        assert_eq!(refusal.setting, "hook.there", "{event}");
        assert!(!has_it(), "{event}: it was sent");
    }
}

/// The checkout of a submodule asks the submodule's configuration, before it fetches.
#[test]
fn a_submodule_with_a_hook_in_its_configuration_is_not_moved() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_submodule");
    let base = sb.path("base");
    fixture(&base);
    let work = base.join("work");
    git_ok(&work, &["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", "../remote.git", "sub"]);
    git_ok(&work, &["commit", "-q", "-m", "sub"]);
    let sub = work.join("sub");
    git_ok(&sub, &["checkout", "-q", "HEAD~1"]);
    let at = head(&sub);
    git_ok(&sub, &["config", "hook.inside.command", "exit 1"]);
    git_ok(&sub, &["config", "hook.inside.event", "post-checkout"]);
    let update = || native().check_out_recorded_submodules(&location(&work), &[], None, &Cancel::new());
    let error = update().unwrap_err();
    assert!(sgd_core::unsupported(&error).is_some() && error.to_string().contains("hook.inside"), "{error:#}");
    assert_eq!(head(&sub), at);
    git_ok(&sub, &["config", "hook.inside.event", "pre-commit"]);
    update().unwrap();
    assert_ne!(head(&sub), at);
}
