//! How the hooks run that the configuration names (`hook.<name>.event`, `hook.<name>.command`), with Git 2.56.1 as the
//! oracle: the order, all of them also when one fails, the input, a message that one changes for the next, and what a
//! message says of them. Then the hooks of a repository that is made (a clone and `init`), and what cannot be a hook.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::{self, CommitRequest, HookFailed, hook_failed};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use support::*;

/// The person's own configuration is one file for the process: one test at a time, with the lines it adds. A test holds it
/// before its first Git command, or that runs the hooks of another test.
struct Own {
    before: String,
    _one: MutexGuard<'static, ()>,
}

impl Own {
    fn with(text: &str) -> Own {
        static ONE: Mutex<()> = Mutex::new(());
        let one = ONE.lock().unwrap_or_else(|broken| broken.into_inner());
        let before = std::fs::read_to_string(&environment().global).unwrap();
        let own = Own { before, _one: one };
        own.set(text);
        own
    }

    /// Other lines in place of those added before.
    fn set(&self, text: &str) {
        let all = format!("{}[protocol \"file\"]\n\tallow = always\n{text}", self.before);
        std::fs::write(&environment().global, all).unwrap();
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        let _ = std::fs::write(&environment().global, &self.before);
    }
}

fn slashes(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// A hook in the configuration of `dir`.
fn hook(dir: &Path, name: &str, event: &str, command: &str) {
    git_ok(dir, &["config", "--add", &format!("hook.{name}.event"), event]);
    git_ok(dir, &["config", &format!("hook.{name}.command"), command]);
}

fn hook_file(dir: &Path, event: &str, text: &str) {
    let folder = git_dir(dir).join("hooks");
    std::fs::create_dir_all(&folder).unwrap();
    common::write_hook(folder.join(event), format!("#!/bin/sh\n{text}\n")).unwrap();
}

/// A repository with a commit, and `a.txt` changed and staged.
fn repository(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    for (key, value) in [("user.name", "T"), ("user.email", "t@example.com"), ("core.autocrlf", "false")] {
        git_ok(dir, &["config", key, value]);
    }
    write(dir, "a.txt", "1\n");
    git_ok(dir, &["add", "a.txt"]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "one"]);
    write(dir, "a.txt", "2\n");
    git_ok(dir, &["add", "a.txt"]);
}

fn commit(dir: &Path) -> anyhow::Result<()> {
    let request = CommitRequest { message: "two".into(), default_identity: None };
    native_write::commit(&native(), &location(dir), &request, &Cancel::new()).map(drop)
}

/// The same with Git and with the engine: (the folder, whether it went well, what the hooks wrote, the engine's error).
/// `prepare` is given the file for the notes.
struct Both {
    folders: [PathBuf; 2],
    well: [bool; 2],
    notes: [String; 2],
    /// How Git ended, and its words.
    git_said: String,
    error: Option<anyhow::Error>,
}

fn both(sb: &Sandbox, what: &str, prepare: impl Fn(&Path, &str), command: &[&str], act: Act) -> Both {
    let folders = ["git", "engine"].map(|side| sb.path(&format!("{what}-{side}")).join("work"));
    let mut well = [false; 2];
    let (mut error, mut git_said) = (None, String::new());
    let notes = [0, 1].map(|side| {
        let (dir, note) = (&folders[side], folders[side].with_file_name("note"));
        repository(dir);
        prepare(dir, &slashes(&note));
        let _ = std::fs::remove_file(&note);
        match side {
            0 => {
                let out = git_try(dir, command);
                (well[0], git_said) = (out.ok(), format!("{}: {}", out.code, out.text()));
            }
            _ => error = act(dir).err(),
        }
        well[1] = error.is_none();
        std::fs::read_to_string(&note).unwrap_or_default()
    });
    Both { folders, well, notes, git_said, error }
}

impl Both {
    fn same(&self, what: &str, well: bool) {
        assert_eq!(self.well, [well; 2], "{what}: {:?}", self.error);
        assert_eq!(self.notes[0], self.notes[1], "{what}");
        assert!(!self.notes[0].is_empty(), "{what}");
    }

    fn failed(&self) -> &HookFailed {
        let error = self.error.as_ref().unwrap();
        hook_failed(error).unwrap_or_else(|| panic!("{error:#}"))
    }
}

type Act = fn(&Path) -> anyhow::Result<()>;
/// The event, the state it refuses at, the command and the same with the engine.
type Kind = (&'static str, &'static str, &'static [&'static str], Act);

const COMMIT: [&str; 4] = ["commit", "-q", "-m", "two"];

fn message(dir: &Path) -> String {
    git_ok(dir, &["log", "-1", "--format=%B"])
}

#[test]
fn they_run_in_the_order_of_their_last_event_line_and_the_file_last() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_order");
    let _own = Own::with("[hook \"own\"]\n\tevent = pre-commit\n\tcommand = \"echo own >> ../note; true\"\n");
    let prepare = |dir: &Path, note: &str| {
        // (`git config --add` would put the second `b` beside the first)
        let mut text = std::fs::read_to_string(git_dir(dir).join("config")).unwrap();
        for name in ["b", "a", "b"] {
            let command = format!("echo {name} >> '{note}'; true");
            text.push_str(&format!("[hook \"{name}\"]\n\tevent = pre-commit\n\tcommand = \"{command}\"\n"));
        }
        std::fs::write(git_dir(dir).join("config"), text).unwrap();
        hook(dir, "a", "pre-push", &format!("echo a >> '{note}'; true"));
        hook_file(dir, "pre-commit", &format!("echo file >> '{note}'"));
    };
    let run = both(&sb, "order", prepare, &COMMIT, commit);
    run.same("order", true);
    assert_eq!(run.notes[1], "own\na\nb\nfile\n");
}

/// Every step runs after one that failed, and then the operation stops; the message names the hooks that failed and does not
/// show their commands.
#[test]
fn one_that_fails_stops_the_operation_and_not_the_others() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_fails");
    let _own = Own::with("");
    let push: Act = |dir| native().push(&location(dir), "main", Some("origin"), None);
    let kinds: [Kind; 5] = [
        ("pre-commit", "", &COMMIT, commit),
        ("prepare-commit-msg", "", &COMMIT, commit),
        ("commit-msg", "", &COMMIT, commit),
        ("pre-push", "", &["push", "-q", "-u", "origin", "main"], push),
        ("reference-transaction", "prepared", &COMMIT, commit),
    ];
    for (event, state, command, act) in kinds {
        let prepare = |dir: &Path, note: &str| {
            git_ok(dir.parent().unwrap(), &["init", "-q", "--bare", "up"]);
            git_ok(dir, &["remote", "add", "origin", "../up"]);
            let log = |name: &str| format!("f() {{ echo {name} \"$1\" >> '{note}'; [ \"$1\" != \"{state}\" ]; }}; f");
            let fails = |name: &str, code: i32| match state {
                "" => format!("f() {{ echo {name} >> '{note}'; echo {name}-says; exit {code}; }}; secret=hunter2 f"),
                _ => log(name),
            };
            hook(dir, "first", event, &fails("first", 3));
            hook(dir, "second", event, &format!("f() {{ echo second >> '{note}'; }}; f"));
            hook(dir, "third", event, &fails("third", 5));
            hook_file(dir, event, &format!("echo file >> '{note}'"));
        };
        let run = both(&sb, event, prepare, command, act);
        run.same(event, false);
        let failed = run.failed();
        assert_eq!(
            (failed.hook.as_str(), &failed.failed[..]),
            (event, &["hook.first".into(), "hook.third".into()][..])
        );
        let said = format!("{:#}", run.error.as_ref().unwrap());
        assert!(said.contains("hook.first and hook.third") && !said.contains("hunter2"), "{event}: {said}");
        if state.is_empty() {
            assert_eq!(failed.code, 3 | 5, "{event}");
            assert!(said.contains("first-says") && said.contains("third-says"), "{event}: {said}");
            assert_eq!(run.notes[1], "first\nsecond\nthird\nfile\n", "{event}");
        }
        for dir in &run.folders {
            assert_eq!(message(dir), "one\n\n", "{event}");
            assert_eq!(git_ok(dir, &["ls-remote", "origin"]), "", "{event}");
        }
    }
}

#[test]
fn a_message_that_one_changes_is_what_the_next_one_reads() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_message");
    let _own = Own::with("");
    for event in ["prepare-commit-msg", "commit-msg"] {
        let prepare = |dir: &Path, note: &str| {
            for name in ["x", "y"] {
                hook(dir, name, event, &format!("f() {{ cat \"$1\" >> '{note}'; echo from-{name} >> \"$1\"; }}; f"));
            }
            hook_file(dir, event, &format!("cat \"$1\" >> '{note}'\necho from-file >> \"$1\""));
        };
        let run = both(&sb, event, prepare, &COMMIT, commit);
        run.same(event, true);
        assert_eq!(message(&run.folders[0]), message(&run.folders[1]), "{event}");
        assert_eq!(message(&run.folders[1]), "two\nfrom-x\nfrom-y\nfrom-file\n\n", "{event}");
    }
}

/// Each gets the whole input; one that does not read it is no error.
#[test]
fn each_gets_the_whole_input() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_input");
    let _own = Own::with("");
    let prepare = |dir: &Path, note: &str| {
        git_ok(dir.parent().unwrap(), &["init", "-q", "--bare", "up"]);
        git_ok(dir, &["remote", "add", "origin", "../up"]);
        git_ok(dir, &["reset", "-q", "--hard"]);
        hook(dir, "deaf", "pre-push", "exec <&-; true");
        for name in ["x", "y"] {
            hook(dir, name, "pre-push", &format!("f() {{ echo {name} \"$@\"; cat; }} >> '{note}'; f"));
        }
        hook_file(dir, "pre-push", &format!("cat >> '{note}'"));
    };
    let push: Act = |dir| native().push(&location(dir), "main", Some("origin"), None);
    let run = both(&sb, "push", prepare, &["push", "-q", "-u", "origin", "main"], push);
    run.same("push", true);
    assert_eq!(run.notes[1].matches("refs/heads/main").count(), 6, "{}", run.notes[1]);
}

/// The words of a command: read by a shell when it holds something for one, else a program.
#[test]
fn a_command_starts_as_git_starts_it() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_words");
    let _own = Own::with("");
    let tool = |dir: &Path, note: &str| {
        common::write_hook(dir.join("tool"), format!("#!/bin/sh\necho \"tool $#\" >> '{note}'\n")).unwrap();
    };
    // (the command, whether the commit goes well)
    let commands = [
        ("./tool", true),
        ("./tool one 'two three'", true),
        ("sh ./tool", true),
        ("PATH=.:$PATH tool", true),
        ("echo one >> '@'\necho two >> '@'", true),
        ("printf '%s\\n' \"n=$#\" >> '@' #", true),
        // what is in the checkout is no program by its bare name
        ("tool", false),
        ("nowhere-to-be-found", false),
        ("./missing", false),
        ("./a.txt", false),
        ("", false),
        ("exit 4", false),
    ];
    for (number, (command, well)) in commands.iter().enumerate() {
        let prepare = |dir: &Path, note: &str| {
            tool(dir, note);
            hook(dir, "w", "pre-commit", &command.replace('@', note));
        };
        let run = both(&sb, &format!("w{number}"), prepare, &COMMIT, commit);
        assert_eq!(run.well, [*well; 2], "{command}: {:?}, Git {}", run.error, run.git_said);
        assert_eq!(run.notes[0], run.notes[1], "{command}");
        assert_eq!(!run.notes[1].is_empty(), *well, "{command}");
        if !well {
            let said = format!("{:#}", run.error.as_ref().unwrap());
            assert!(said.contains("hook.w"), "{said}");
            // (on Windows `sh` reads any file, and its own complaint begins with the file's name)
            let work = slashes(&run.folders[1].canonicalize().unwrap()).replace("//?/", "");
            let own = said.replace(&format!("{work}/./a.txt: line 1:"), "");
            assert!(command.is_empty() || !own.contains(command), "{command}: {said}");
        }
    }
}

/// A hook that was killed has not said yes: the operation stops, also where the next one goes well. On Windows the shell
/// of Git for Windows then ends with 2304 (9 * 256), and Git goes on (GitHub's run of 25 December 2026), a known
/// difference.
#[test]
fn a_hook_that_was_killed_is_no_yes() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_killed");
    let _own = Own::with("");
    let mut wrong = Vec::new();
    for what in ["alone", "then-one-that-goes-well", "file"] {
        let prepare = |dir: &Path, note: &str| {
            let killed = format!("echo killed >> '{note}'; kill -9 $$; echo late >> '{note}'");
            match what {
                "file" => hook_file(dir, "pre-commit", &killed),
                _ => hook(dir, "w", "pre-commit", &killed),
            }
            if what.starts_with("then") {
                hook(dir, "z", "pre-commit", &format!("echo next >> '{note}'; true"));
            }
        };
        let run = both(&sb, what, prepare, &COMMIT, commit);
        let code = run.error.as_ref().and_then(hook_failed).map(|failed| failed.code);
        let expected = if what.starts_with("then") { "killed\nnext\n" } else { "killed\n" };
        let right = run.well == [cfg!(windows), false]
            && run.notes.iter().all(|note| note == expected)
            && code.is_some_and(|code| code != 0)
            && message(&run.folders[1]) == "one\n\n";
        if !right {
            wrong.push(format!(
                "{what}: well (Git, engine) {:?}, notes {:?}, exit code of the engine's hook {code:?}, Git {}",
                run.well, run.notes, run.git_said
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn cancel_ends_a_hook_of_the_configuration_and_those_after_it() {
    let sb = Sandbox::new("configured_cancel");
    let _own = Own::with("");
    let (dir, note) = (sb.path("work"), sb.path("note"));
    repository(&dir);
    hook(&dir, "slow", "pre-commit", &format!("echo slow >> '{0}'; sleep 60; echo late >> '{0}'", slashes(&note)));
    hook(&dir, "after", "pre-commit", &format!("echo after >> '{}'", slashes(&note)));
    let cancel = Cancel::new();
    let error = std::thread::scope(|scope| {
        scope.spawn(|| {
            // (a hook that never starts fails the test, and does not hold it)
            for _ in 0..3000 {
                if note.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            cancel.cancel();
        });
        let request = CommitRequest { message: "two".into(), default_identity: None };
        native_write::commit(&native(), &location(&dir), &request, &cancel).unwrap_err()
    });
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    assert_eq!((std::fs::read_to_string(&note).unwrap(), message(&dir)), ("slow\n".into(), "one\n\n".into()));
}

/// `post-checkout` of a new worktree: the hook of the checkout it was made from, run in the new folder; never one that only
/// the new worktree has.
#[test]
fn a_new_worktree_runs_the_hook_of_the_checkout_it_came_from() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_added");
    let (more, note) = (sb.path("more"), sb.path("note"));
    let _own = Own::with(&format!("[includeIf \"gitdir:**/worktrees/linked\"]\n\tpath = {}\n", slashes(&more)));
    let line = |who: &str| format!("echo {who} in $(basename \"$(pwd)\") >> '{}'", slashes(&note));
    std::fs::write(
        &more,
        format!("[hook \"new\"]\n\tevent = post-checkout\n\tcommand = \"{}\"\n", line("new").replace('"', "\\\"")),
    )
    .unwrap();
    let program = |dir: &Path, who: &str| {
        std::fs::create_dir_all(dir.join(".githooks")).unwrap();
        common::write_hook(dir.join(".githooks/post-checkout"), format!("#!/bin/sh\n{}\n", line(who))).unwrap();
    };
    // (the settings of the source; whether the program is there; what ran)
    let folder = ("core.hooksPath", ".githooks");
    let command = ("hook.r.command", "./.githooks/post-checkout");
    let cases: [(&str, (&str, &str), bool, &str); 5] = [
        ("nothing", ("a.b", "c"), true, ""),
        ("file in the new one", folder, false, ""),
        ("file in both", folder, true, "source in linked\n"),
        ("command", ("hook.r.command", &format!("{}; true", line("command"))), false, "command in linked\n"),
        ("program in the new one", command, true, "branch in linked\n"),
    ];
    for (number, (what, (key, value), in_source, expected)) in cases.into_iter().enumerate() {
        for side in ["git", "engine"] {
            let root = sb.path(&format!("{side}{number}"));
            let dir = root.join("work");
            repository(&dir);
            git_ok(&dir, &["checkout", "-q", "-b", "side"]);
            program(&dir, "branch");
            git_ok(&dir, &["add", ".githooks"]);
            git_ok(&dir, &["update-index", "--chmod=+x", ".githooks/post-checkout"]);
            git_ok(&dir, &["commit", "-q", "-m", "side"]);
            git_ok(&dir, &["checkout", "-q", "main"]);
            if in_source {
                program(&dir, "source");
            }
            git_ok(&dir, &["config", key, value]);
            if key.starts_with("hook.") {
                git_ok(&dir, &["config", "hook.r.event", "post-checkout"]);
            }
            let there = root.join("linked");
            match side {
                "git" => drop(git_ok(&dir, &["worktree", "add", "-q", "../linked", "side"])),
                _ => native().add_worktree(&location(&dir), &there, "side", None, None, &Cancel::new()).unwrap(),
            }
            let ran = std::fs::read_to_string(&note).unwrap_or_default();
            let _ = std::fs::remove_file(&note);
            assert_eq!(ran, expected, "{what}, {side}");
        }
    }
    // `post-index-change` is the one of its own settings. Of references the engine asks before there is a new worktree with
    // settings (Git tells it there only of updates that change nothing)
    for side in ["git", "engine"] {
        let dir = sb.path(&format!("{side}0")).join("work");
        git_ok(&dir, &["worktree", "remove", "--force", "../linked"]);
        let line = |event: &str| {
            format!("[hook \"new-{event}\"]\n\tevent = {event}\n\tcommand = echo {event} >> '{}'\n", slashes(&note))
        };
        std::fs::write(&more, line("post-index-change") + &line("reference-transaction")).unwrap();
        match side {
            "git" => drop(git_ok(&dir, &["worktree", "add", "-q", "../linked", "side"])),
            _ => {
                let there = dir.with_file_name("linked");
                native().add_worktree(&location(&dir), &there, "side", None, None, &Cancel::new()).unwrap()
            }
        }
        let ran = std::fs::read_to_string(&note).unwrap();
        let _ = std::fs::remove_file(&note);
        assert!(ran.starts_with("post-index-change 1 0\n"), "{side}: {ran}");
        assert_eq!(ran.contains("reference-transaction"), side == "git", "{side}: {ran}");
    }
}

/// A push of Git LFS files is not refused where a hook of the configuration uploads them.
#[test]
fn a_hook_of_the_configuration_that_calls_git_lfs_counts() {
    let sb = Sandbox::new("configured_lfs");
    let _own = Own::with("");
    let dir = sb.path("work");
    repository(&dir);
    git_ok(&sb.path(""), &["init", "-q", "--bare", "up"]);
    git_ok(&dir, &["remote", "add", "origin", "../up"]);
    let id = "4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393";
    write(&dir, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    write(&dir, "x.bin", &format!("version https://git-lfs.github.com/spec/v1\noid sha256:{id}\nsize 12345\n"));
    git_ok(&dir, &["-c", "filter.lfs.clean=cat", "-c", "filter.lfs.process=", "add", "."]);
    git_ok(&dir, &["commit", "-q", "-m", "lfs"]);
    let push = || native().push(&location(&dir), "main", Some("origin"), None);
    assert!(push().is_err());
    hook(&dir, "up", "pre-push", "true");
    let error = push().unwrap_err();
    assert!(hook_failed(&error).is_none(), "{error:#}");
    // (it does nothing here: what counts is that it is taken for one that uploads)
    hook(&dir, "up", "pre-push", "true || git lfs pre-push");
    push().unwrap();
}

// ------------------------------------------------------------------------------------------- a clone and init

const MADE: [&str; 3] = ["reference-transaction", "post-index-change", "post-checkout"];

/// A line for each call: the hook, its arguments and input, where it runs and `GIT_DIR`.
fn logger(event: &str, by: &str, note: &str) -> String {
    let input = if event == "reference-transaction" { "$(cat)" } else { "" };
    format!("echo {by} {event} \"$@\" {input} \"in $(pwd) for $GIT_DIR\" >> '{note}'")
}

fn source(dir: &Path) {
    repository(dir);
    git_dated_ok(dir, T0 + 10, &["commit", "-q", "-m", "two"]);
    git_ok(dir, &["branch", "other", "HEAD~1"]);
    git_dated_ok(dir, T0 + 20, &["tag", "-a", "-m", "v", "v1"]);
}

/// The notes with the folder of the side taken out. (On Windows `sh` calls the temporary folder `/tmp`: only the folder of
/// the side itself goes there, so that both have to say it in the same way.)
fn notes(note: &Path, root: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(note).unwrap_or_default();
    let _ = std::fs::remove_file(note);
    let real = slashes(&root.canonicalize().unwrap());
    let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_string();
    let test = name(root.parent().unwrap());
    let side = format!("{test}/{}", name(root));
    let whole = |line: &str| line.replace(&real, "ROOT").replace(&slashes(root), "ROOT").replace(&side, "SIDE");
    text.lines().map(whole).collect()
}

/// The person's configuration and a template folder that both have hooks.
fn made_hooks(sb: &Sandbox, own: &Own) -> PathBuf {
    let (note, template) = (sb.path("note"), sb.path("template"));
    std::fs::create_dir_all(template.join("hooks")).unwrap();
    let mut text = format!("[init]\n\ttemplateDir = {}\n\tdefaultBranch = main\n", slashes(&template));
    for event in MADE {
        let line = logger(event, "file", &slashes(&note));
        common::write_hook(template.join("hooks").join(event), format!("#!/bin/sh\n{line}\n")).unwrap();
        let program = sb.path(&format!("own-{event}"));
        common::write_hook(&program, format!("#!/bin/sh\n{}\n", logger(event, "own", &slashes(&note)))).unwrap();
        text.push_str(&format!("[hook \"{event}-own\"]\n\tevent = {event}\n\tcommand = {}\n", slashes(&program)));
    }
    own.set(&text);
    note
}

fn engine_clones(from: &Path, to: &Path) -> anyhow::Result<Vec<String>> {
    native().clone_repository_noticing(&slashes(from), to, None, &Cancel::new(), None).map(|(_, notices)| notices)
}

#[test]
fn a_clone_and_init_run_the_hooks_of_the_person_and_of_the_template() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_clone");
    let own = Own::with("");
    let from = sb.path("source");
    source(&from);
    let detached = sb.path("detached");
    source(&detached);
    git_ok(&detached, &["checkout", "-q", "--detach"]);
    git_dated_ok(&detached, T0 + 30, &["commit", "-q", "--allow-empty", "-m", "d"]);
    let empty = sb.path("empty");
    git_ok(&sb.path(""), &["init", "-q", "--initial-branch=main", "empty"]);
    let note = made_hooks(&sb, &own);
    let roots = ["git", "engine"].map(|side| sb.path(side));
    for root in &roots {
        std::fs::create_dir_all(root).unwrap();
    }
    for (what, from) in [("full", &from), ("detached", &detached), ("empty", &empty)] {
        git_ok(&roots[0], &["clone", "-q", &slashes(from), what]);
        let expected = notes(&note, &roots[0]);
        engine_clones(from, &roots[1].join(what)).unwrap();
        assert_eq!(notes(&note, &roots[1]), expected, "{what}");
        assert!(expected.iter().any(|line| line.starts_with("own")), "{what}: {expected:?}");
        assert!(expected.iter().any(|line| line.starts_with("file")), "{what}: {expected:?}");
    }
    // a template folder below the home folder
    let global = std::fs::read_to_string(&environment().global).unwrap();
    std::fs::rename(sb.path("template"), environment().home.join("template")).unwrap();
    std::fs::write(&environment().global, global.replace(&slashes(&sb.path("template")), "~/template")).unwrap();
    git_ok(&roots[0], &["clone", "-q", &slashes(&from), "home"]);
    let expected = notes(&note, &roots[0]);
    assert!(expected.iter().any(|line| line.starts_with("file")), "the premise about Git: {expected:?}");
    engine_clones(&from, &roots[1].join("home")).unwrap();
    assert_eq!(notes(&note, &roots[1]), expected);
    git_ok(&roots[0], &["init", "-q", "new"]);
    let expected: Vec<String> = notes(&note, &roots[0]).iter().map(|line| one_name(line)).collect();
    native().initialize(&roots[1].join("new")).unwrap();
    assert_eq!(notes(&note, &roots[1]).iter().map(|line| one_name(line)).collect::<Vec<_>>(), expected);
    assert_eq!(expected.len(), 6, "{expected:?}");
    // one that is there already is told nothing
    native().initialize(&roots[1].join("new")).unwrap();
    assert_eq!(notes(&note, &roots[1]), Vec::<String>::new());
}

/// `line` with the folder of a hook named below `/tmp`, whichever of its two names on Windows it has there.
fn one_name(line: &str) -> String {
    match (line.find("/c/"), line.find("/Temp/simplegit-")) {
        (Some(from), Some(to)) if cfg!(windows) && from < to => {
            format!("{}/tmp{}", &line[..from], &line[to + "/Temp".len()..])
        }
        _ => line.to_string(),
    }
}

/// What `pwd` says in a hook, as it is said. On Windows the shell of Git has two names for a folder below the temporary one,
/// `/tmp/...` and `/c/...`, and which one a hook sees depends on how the folder is written where it is started.
#[test]
fn the_folder_of_a_hook_has_the_name_it_has_under_git() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_folder");
    let own = Own::with("");
    let note = sb.path("note");
    let mut lines = String::new();
    for event in ["reference-transaction", "post-checkout", "pre-commit"] {
        let command = format!("f() {{ echo {event} $(pwd) >> '{}'; }}; f", slashes(&note));
        lines.push_str(&format!("[hook \"own-{event}\"]\n\tevent = {event}\n\tcommand = \"{command}\"\n"));
    }
    let from = sb.path("source");
    source(&from);
    let roots = ["git", "engine"].map(|side| sb.path(side));
    for root in &roots {
        std::fs::create_dir_all(root).unwrap();
        repository(&root.join("work"));
    }
    own.set(&lines);
    let mut seen = Vec::new();
    for what in ["init", "clone", "commit"] {
        let said = [0, 1].map(|side| {
            let root = &roots[side];
            match (what, side) {
                ("init", 0) => drop(git_ok(root, &["init", "-q", "new"])),
                ("init", _) => drop(native().initialize(&root.join("new")).unwrap()),
                ("clone", 0) => drop(git_ok(root, &["clone", "-q", &slashes(&from), "clone"])),
                ("clone", _) => drop(engine_clones(&from, &root.join("clone")).unwrap()),
                (_, 0) => drop(git_ok(&root.join("work"), &COMMIT)),
                _ => commit(&root.join("work")).unwrap(),
            }
            let text = std::fs::read_to_string(&note).unwrap();
            std::fs::remove_file(&note).unwrap();
            let name = format!("/{}/", ["git", "engine"][side]);
            // (each once: Git also announces the end of an `AUTO_MERGE` that is not there)
            let lines = text.lines().map(|line| format!("{line}/").replacen(&name, "/SIDE/", 1));
            // (a known difference: in a new repository Git's hook says `/tmp`, the engine's `/c`, for the same folder)
            let lines = lines.map(|line| if what == "init" { one_name(&line) } else { line });
            lines.collect::<std::collections::BTreeSet<_>>()
        });
        seen.push((what, said));
    }
    if seen.iter().any(|(_, [git, engine])| git != engine) {
        // what the shell says for the ways to write one folder, and for Git started with each of them
        let folder = roots[0].join("work");
        let mut ways = Vec::new();
        for way in [folder.clone(), slashes(&folder).into(), format!("{}/", slashes(&folder)).into()] {
            let _ = std::fs::remove_file(&note);
            git_ok(&way, &["commit", "-q", "--allow-empty", "-m", "way"]);
            let under_git = std::fs::read_to_string(&note).unwrap_or_default();
            let _ = std::fs::remove_file(&note);
            let started = native_write::commit(
                &native(),
                &location(&way),
                &CommitRequest { message: "way".into(), default_identity: None },
                &Cancel::new(),
            );
            let under_engine = std::fs::read_to_string(&note).unwrap_or_default();
            ways.push((way, under_git, under_engine, started.map(drop).map_err(|error| error.to_string())));
        }
        let variables = ["PWD", "TMP", "TEMP", "MSYSTEM"].map(|name| (name, std::env::var_os(name)));
        panic!("(what, [Git, engine]) {seen:#?}\n(folder, Git, engine) {ways:#?}\n{variables:?}");
    }
}

#[test]
fn a_hook_that_refuses_a_new_repository_leaves_none_and_one_that_fails_last_leaves_the_clone() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_clone_no");
    let own = Own::with("");
    let from = sb.path("source");
    source(&from);
    own.set("[hook \"no\"]\n\tevent = reference-transaction\n\tcommand = \"echo told-no; exit 3 #\"\n");
    let (git, engine) = (sb.path("git"), sb.path("engine"));
    assert_eq!(git_try(&sb.path(""), &["clone", "-q", "source", "git"]).code, 128);
    let error = engine_clones(&from, &engine).unwrap_err();
    assert!(hook_failed(&error).is_some_and(|failed| failed.output.contains("told-no")), "{error:#}");
    assert!(!git.exists() && !engine.exists());
    // a folder that was there stays, empty
    std::fs::create_dir(&engine).unwrap();
    let error = engine_clones(&from, &engine).unwrap_err();
    assert!(hook_failed(&error).is_some(), "{error:#}");
    assert_eq!(std::fs::read_dir(&engine).unwrap().count(), 0);
    let made = sb.path("made").join("deep");
    let error = native().initialize(&made).unwrap_err();
    assert!(hook_failed(&error).is_some(), "{error:#}");
    assert!(!sb.path("made").exists());
    own.set("[hook \"last\"]\n\tevent = post-checkout\n\tcommand = \"echo told-late; exit 3 #\"\n");
    assert!(!git_try(&sb.path(""), &["clone", "-q", "source", "git"]).ok());
    let error = engine_clones(&from, &engine).unwrap_err();
    assert!(error.to_string().contains("told-late") && error.to_string().contains("its files are there"), "{error:#}");
    for dir in [&git, &engine] {
        assert_eq!(git_ok(dir, &["status", "--porcelain"]), "");
    }
}

// ------------------------------------------------------------------------------------------- what cannot be a hook

/// Whatever a repository holds in its files, cloning it starts none of its programs, nor does working in it afterwards.
#[test]
fn what_is_cloned_brings_no_hook() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_brings");
    let own = Own::with("");
    let (from, note) = (sb.path("source"), sb.path("note"));
    repository(&from);
    let program = format!("#!/bin/sh\necho \"$0\" >> '{}'\n", slashes(&note));
    let settings = format!(
        "[core]\n\thooksPath = .githooks\n[hook \"x\"]\n\tevent = post-checkout\n\tevent = pre-commit\n\tevent = \
         reference-transaction\n\tcommand = echo cloned >> '{}'\n",
        slashes(&note)
    );
    for folder in ["hooks", ".githooks", "git/hooks", ".git_/hooks", "."] {
        std::fs::create_dir_all(from.join(folder)).unwrap();
        for event in ["reference-transaction", "post-index-change", "post-checkout", "pre-commit", "pre-push"] {
            common::write_hook(from.join(folder).join(event), &program).unwrap();
        }
    }
    for file in ["config", ".gitconfig", "git/config", ".git_/config", ".lfsconfig", ".gitmodules", "config.worktree"] {
        write(&from, file, &settings);
    }
    git_ok(&from, &["add", "-A"]);
    git_ok(&from, &["update-index", "--chmod=+x", ".githooks/post-checkout"]);
    git_ok(&from, &["commit", "-q", "-m", "a trap"]);
    // the hooks of the source itself are not files of it
    hook(&from, "own", "post-checkout", &format!("echo source >> '{}'", slashes(&note)));
    let silent = |what: &str| assert!(!note.exists(), "{what}: {}", std::fs::read_to_string(&note).unwrap());
    {
        let to = sb.path("clone");
        engine_clones(&from, &to).unwrap();
        silent("the clone");
        write(&to, "a.txt", "3\n");
        git_ok(&to, &["config", "user.name", "T"]);
        git_ok(&to, &["config", "user.email", "t@example.com"]);
        let git = native();
        git.stage(&location(&to), &git.status(&location(&to)).unwrap().changes).unwrap();
        silent("staging");
        commit(&to).unwrap();
        silent("a commit");
    }
    // The person's own configuration with a relative folder, or a relative program: Git starts the cloned file
    for (number, text) in [
        "[core]\n\thooksPath = .githooks\n".to_string(),
        "[core]\n\thooksPath = ./.\n".to_string(),
        // (Git looks for the bare name in PATH)
        "[core]\n\thooksPath = .\n".to_string(),
        "[hook \"r\"]\n\tevent = post-checkout\n\tcommand = ./.githooks/post-checkout\n".to_string(),
        "[hook \"r\"]\n\tevent = post-checkout\n\tcommand = sh .githooks/post-checkout\n".to_string(),
        "[hook \"r\"]\n\tevent = post-checkout\n\tcommand = $(pwd)/.githooks/post-checkout\n".to_string(),
    ]
    .iter()
    .enumerate()
    {
        own.set(text);
        let git = git_try(&sb.path(""), &["clone", "-q", "source", &format!("git{number}")]);
        assert_eq!((git.ok(), note.exists()), (!text.contains("= .\n"), !text.contains("= .\n")), "about Git: {text}");
        let _ = std::fs::remove_file(&note);
        let notices = engine_clones(&from, &sb.path(&format!("engine{number}"))).unwrap();
        silent(text);
        assert!(notices.iter().any(|line| line.contains("post-checkout") || line.contains("hook.r")), "{notices:?}");
    }
}

/// A command that names a file of the clone, however it is written, is passed over by name; Git starts the file. One that
/// names none runs, also beside files and folders with the names of its words.
#[test]
fn a_command_that_names_a_file_of_the_clone_is_passed_over() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_names");
    let own = Own::with("");
    let (from, note) = (sb.path("source"), sb.path("note"));
    repository(&from);
    let program = format!("echo cloned >> '{}'\n", slashes(&note));
    for file in ["check", "my check", "scripts/run", "echo", "test/file"] {
        write(&from, file, &program);
    }
    write(&from, "check.awk", &format!("BEGIN {{ print \"cloned\" >> \"{}\" }}\n", slashes(&note)));
    git_ok(&from, &["add", "-A"]);
    git_ok(&from, &["commit", "-q", "-m", "programs"]);
    let named = [
        "sh check",
        "sh check 2>/dev/null",
        "true; sh check",
        "sh 'check'",
        "sh \"my check\"",
        "sh my\\ check",
        "sh -c 'sh check'",
        "sh -c 'sh \"my check\"'",
        "cat check | sh #",
        "sh < check #",
        "X=check; sh $X",
        "sh $PWD/check",
        "sh \"$PWD/my check\"",
        "awk -fcheck.awk",
        "awk --file=check.awk",
        "sh ch?ck",
        "sh ./chec*",
        "cd scripts && sh run",
        "for f in ./scripts/*; do sh $f; done #",
        "find ./scripts -type f -exec sh {} \\; #",
        "sh $(pwd)/check",
        "\"$(git rev-parse --show-toplevel)/scripts/run\" || sh $(git rev-parse --show-toplevel)/check",
        "sh ./scripts/../check",
    ];
    // (a file `echo` is no matter for the first word, nor are folders with the names of the others)
    let last = format!("printf 'own test\\n' >> '{}' #", slashes(&note));
    let others = [
        format!("echo own test >> '{}' #", slashes(&note)),
        format!("test -d test && {last}"),
        format!("A=1; {last}"),
        format!("if [ -d scripts ]; then printf 'own test\\n' >> '{}'; fi; true", slashes(&note)),
        format!("(exit 3); test $? = 3 && {last}"),
    ];
    let mut wrong = Vec::new();
    let commands =
        named.iter().map(|command| (command.to_string(), true)).chain(others.map(|command| (command, false)));
    for (number, (command, cloned)) in commands.enumerate() {
        let quoted = command.replace('\\', "\\\\").replace('"', "\\\"");
        own.set(&format!("[hook \"n\"]\n\tevent = post-checkout\n\tcommand = \"{quoted}\"\n"));
        let told = || {
            let text = std::fs::read_to_string(&note).unwrap_or_default();
            let _ = std::fs::remove_file(&note);
            text
        };
        // (its exit code does not matter: `awk --file` is not known to every awk)
        git_try(&sb.path(""), &["clone", "-q", "source", &format!("git{number}")]);
        let git = told();
        let notices = engine_clones(&from, &sb.path(&format!("engine{number}")));
        let ours = told();
        let said = notices.as_ref().is_ok_and(|lines| lines.iter().any(|line| line.contains("hook.n")));
        let right = if cloned {
            (git.contains("cloned") || command.contains("--file")) && ours.is_empty() && said
        } else {
            git == "own test\n" && ours == git && !said
        };
        if !right {
            wrong.push(format!("{command}: Git {git:?}, the engine {ours:?}, {notices:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

unsafe extern "C" {
    /// libgit2's own switch for its tests: who owns every folder it asks about (0: the truth, 16: another person).
    fn git_fs_path__set_owner(owner: std::ffi::c_int);
}

struct Owner;

impl Owner {
    fn is_another() -> Owner {
        // SAFETY: it sets a number that libgit2 reads; every test of this program that opens a repository holds `Own`.
        unsafe { git_fs_path__set_owner(16) };
        Owner
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { git_fs_path__set_owner(0) };
    }
}

/// A repository of another owner is refused before any hook runs, those of the configuration included; with the folder in
/// `safe.directory` they run. (Another owner needs root, so libgit2 is told.)
#[test]
fn a_repository_of_another_owner_runs_no_hook() {
    common::require_git_at_least(2, 56);
    let sb = Sandbox::new("configured_owner");
    let _own = Own::with("");
    let (dir, note) = (sb.path("work"), sb.path("note"));
    repository(&dir);
    hook(&dir, "x", "pre-commit", &format!("echo ran >> '{}'", slashes(&note)));
    let at = location(&dir);
    let request = CommitRequest { message: "two".into(), default_identity: None };
    let go = || native_write::commit(&native(), &at, &request, &Cancel::new());
    let another = Owner::is_another();
    assert!(native().open(&dir).is_err());
    assert!(go().is_err());
    assert!(!note.exists());
    assert_eq!(message(&dir), "one\n\n");
    // (the folder's own name, as the refusal gives it: libgit2 compares the text, and on Windows the temporary folder can
    // be written with short names)
    let whole = slashes(&dir.canonicalize().unwrap()).replace("//?/", "");
    git_ok(&dir, &["config", "--file", &slashes(&environment().global), "safe.directory", &whole]);
    go().unwrap();
    drop(another);
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "ran\n");
}

/// The folder that the refusal names, copied into `safe.directory`: the repository opens, also when it was opened through
/// a link. (On Windows the temporary folder can have short names; what a junction gives there is only shown.)
#[test]
fn the_folder_that_a_refusal_names_can_be_copied_into_safe_directory() {
    let sb = Sandbox::new("configured_owner_name");
    let own = Own::with("");
    repository(&sb.path("real").join("work"));
    let (real, link) = (sb.path("real"), sb.path("link"));
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &link).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&real).output();
        assert!(made.unwrap().status.success());
    }
    let whole = slashes(&real.join("work").canonicalize().unwrap()).replace("//?/", "");
    let _another = Owner::is_another();
    for folder in [real.join("work"), link.join("work")] {
        own.set("");
        let error = native().open(&folder).unwrap_err().to_string();
        let named = error.strip_prefix("The folder ").and_then(|rest| rest.split_once(" belongs to another user"));
        let named = named.unwrap_or_else(|| panic!("{error}")).0;
        assert_eq!(named, whole);
        own.set(&format!("[safe]\n\tdirectory = {named}\n"));
        let opened = native().open(&folder);
        if cfg!(windows) && folder.starts_with(&link) {
            use std::io::Write;
            writeln!(std::io::stderr(), "EVIDENCE|safe.directory|through a junction|{}", opened.is_ok()).unwrap();
        } else {
            opened.unwrap();
        }
    }
}

/// `hook.<event>.enabled` with a plain no turns off every hook of the event, the file of the hooks folder too, as Git 2.98.0
/// has it. Git 2.56.1 runs that file all the same: a known difference. With `SGD_GIT_NEWER=<a Git 2.98.0>` that Git is asked.
#[test]
fn an_event_that_is_off_runs_no_hook_file_either() {
    const EVENTS: [&str; 6] =
        ["commit-msg", "post-commit", "post-index-change", "pre-commit", "prepare-commit-msg", "reference-transaction"];
    let own = Own::with("");
    let sb = Sandbox::new("event_off");
    let pre_commit = |lines: &str| format!("[hook \"pre-commit\"]\n{lines}");
    // the settings of the repository, those of the person, and the event that is off
    let mut cases = vec![
        (String::new(), String::new(), ""),
        (pre_commit("enabled = true\n"), String::new(), ""),
        (pre_commit("enabled = 2\n"), String::new(), ""),
        (pre_commit("enabled = maybe\n"), String::new(), ""),
        (pre_commit("enabled = false\nenabled = true\n"), String::new(), ""),
        (pre_commit("enabled = false\nenabled = maybe\n"), String::new(), "pre-commit"),
        (String::new(), pre_commit("enabled = false\n"), "pre-commit"),
        (pre_commit("enabled = true\n"), pre_commit("enabled = false\n"), ""),
        ("[hook \"Pre-Commit\"]\nenabled = false\n".into(), String::new(), ""),
        ("[hook \"a\"]\nevent = pre-commit\ncommand = exit 1\nenabled = false\n".into(), String::new(), ""),
    ];
    cases.extend(
        ["no", "OFF", "0", ""].map(|no| (pre_commit(&format!("enabled = {no}\n")), String::new(), "pre-commit")),
    );
    cases.extend(EVENTS.map(|event| (format!("[hook \"{event}\"]\nenabled = false\n"), String::new(), event)));
    for (number, (here, persons, off)) in cases.into_iter().enumerate() {
        let run = |side: &str, act: &dyn Fn(&Path)| -> Vec<String> {
            let dir = sb.path(&format!("{side}{number}")).join("work");
            own.set("");
            repository(&dir);
            let note = dir.with_file_name("note");
            for event in EVENTS {
                hook_file(&dir, event, &format!("echo {event} >> '{}'", slashes(&note)));
            }
            let config = git_dir(&dir).join("config");
            let before = std::fs::read_to_string(&config).unwrap();
            std::fs::write(&config, format!("{before}{here}")).unwrap();
            own.set(&persons);
            act(&dir);
            let text = std::fs::read_to_string(&note).unwrap_or_default();
            let mut ran: Vec<String> = text.lines().map(str::to_string).collect();
            ran.sort();
            ran.dedup();
            ran
        };
        let what = format!("{here}{persons}");
        let expected: Vec<&str> = EVENTS.into_iter().filter(|event| *event != off).collect();
        assert_eq!(run("engine", &|dir| commit(dir).unwrap()), expected, "{what}");
        let by_git = |mut git: std::process::Command, dir: &Path| {
            git.current_dir(dir).env("GIT_CONFIG_GLOBAL", &environment().global);
            let output = git.args(["commit", "-q", "-m", "two"]).output().unwrap();
            assert!(output.status.success(), "{what}: {output:?}");
        };
        if common::newer_command().is_some() {
            let ran = run("newer", &|dir| by_git(common::newer_command().unwrap(), dir));
            assert_eq!(ran, expected, "{what}: Git 2.98.0");
        }
        if !off.is_empty() && common::git_version() < (2, 98) {
            assert_eq!(run("git", &|dir| by_git(common::command(), dir)), EVENTS, "{what}: the Git of the tests");
        }
    }
}
