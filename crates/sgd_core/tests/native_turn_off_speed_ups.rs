//! Repository settings' "Turn off" under the built-in engine (design note `speedup-native`, decision 4): Git's own
//! speed-ups that an earlier version or the user's Git left on (`core.fsmonitor`, `core.untrackedCache` in the
//! repository's configuration file) are removed natively. Twin: the same file in a second repository, changed by
//! `git config --local --unset` for each key that is on (`--unset-all` for a key with several values), must come out
//! equal byte for byte. What the engine reads as on must be what Git reads as true (`git config --local --type=bool`).

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, NativeRefreshState};
use std::path::Path;

/// What `git config --local --type=bool --get-all <key>` says: every value true (and at least one).
fn git_reads_true(checkout: &Path, key: &str) -> bool {
    let output = common::command()
        .current_dir(checkout)
        .args(["config", "--local", "--type=bool", "--get-all", key])
        .output()
        .expect("start git config");
    let text = String::from_utf8_lossy(&output.stdout);
    output.status.success() && text.lines().last() == Some("true")
}

fn values(checkout: &Path, key: &str) -> usize {
    let output = common::command()
        .current_dir(checkout)
        .args(["config", "--local", "--get-all", key])
        .output()
        .expect("start git config");
    String::from_utf8_lossy(&output.stdout).lines().count()
}

/// (name, whether the text replaces the file instead of following the `[core]` section `git init` wrote, the text,
/// what the engine reads as on)
const CASES: [(&str, bool, &str, (bool, bool)); 20] = [
    ("both on", false, "[core]\n\tfsmonitor = true\n\tuntrackedCache = true\n", (true, true)),
    ("file monitor alone", false, "[core]\n\tfsmonitor = true\n", (true, false)),
    (
        "cache alone, other keys around",
        false,
        "[core]\n\teditor = vi\n\tuntrackedCache = true\n\tpager = less\n",
        (false, true),
    ),
    ("other capitals and spellings", false, "[Core]\n\tfsMonitor = yes\n\tUNTRACKEDCACHE = 1\n", (true, true)),
    (
        "comments",
        false,
        "# kept\n[core]\n\t; a note\n\tfsmonitor = true # inline\n\tuntrackedCache = on\n",
        (true, true),
    ),
    (
        "two sections",
        false,
        "[core]\n\tfsmonitor = true\n[user]\n\tname = Robin Example\n[core]\n\tuntrackedCache = true\n",
        (true, true),
    ),
    ("several values", false, "[core]\n\tuntrackedCache = true\n\tuntrackedCache = true\n", (false, true)),
    ("a key without a value", false, "[core]\n\tfsmonitor\n", (true, false)),
    (
        "a hook and a cache that is off",
        false,
        "[core]\n\tfsmonitor = .git/hooks/query-watchman\n\tuntrackedCache = false\n",
        (false, false),
    ),
    ("no line end at the end", false, "[core]\n\tfsmonitor = true", (true, false)),
    ("Windows line ends", false, "[core]\r\n\tfsmonitor = true\r\n\tuntrackedCache = true\r\n", (true, true)),
    ("a value over two lines", false, "[core]\n\tfsmonitor = tr\\\nue\n", (true, false)),
    (
        "a comment after the section",
        false,
        "[core]\n\tfsmonitor = true\n# about the next one\n[user]\n\tname = Robin Example\n",
        (true, false),
    ),
    ("an empty section before", false, "[user]\n[core]\n\tfsmonitor = true\n", (true, false)),
    (
        "an empty section and spaces before, a section after",
        false,
        "[user]  \n\n[core]\n\tfsmonitor = true\n[other]\n\tx = 1\n",
        (true, false),
    ),
    ("on the header's line", false, "[core] untrackedCache = true\n", (false, true)),
    ("on the header's line, more after", false, "[core] untrackedCache = true\n\teditor = vi\n", (false, true)),
    ("blank lines around", false, "\n[core]\n\n\tfsmonitor = true\n\n\n", (true, false)),
    (
        "a subsection of the same name",
        false,
        "[core \"sub\"]\n\tfsmonitor = true\n[core]\n    fsmonitor = true  \n",
        (true, false),
    ),
    (
        "the section first in the file",
        true,
        "[core]\n\tfsmonitor = true\n\tuntrackedCache = true\n[user]\n\tname = Robin Example\n",
        (true, true),
    ),
];

#[test]
fn turn_off_leaves_the_configuration_file_as_git_config_unset_leaves_it() {
    common::git_executable();
    let sandbox = Sandbox::new("turn_off_speed_ups");
    let git = common::native(Vec::new());
    for (n, (name, whole, added, (monitor, cache))) in CASES.iter().enumerate() {
        let ours = sandbox.init(&format!("ours-{n}"));
        let theirs = sandbox.init(&format!("git-{n}"));
        for checkout in [&ours, &theirs] {
            let file = checkout.join(".git").join("config");
            let mut text = if *whole { Vec::new() } else { std::fs::read(&file).unwrap() };
            text.extend_from_slice(added.as_bytes());
            std::fs::write(&file, text).unwrap();
        }
        let before = std::fs::read(ours.join(".git").join("config")).unwrap();
        assert_eq!(before, std::fs::read(theirs.join(".git").join("config")).unwrap(), "{name}: the same start");
        let location = git.open(&ours).expect("open");
        let read = git.read_native_refresh(&location).expect("read");
        assert_eq!((read.git_file_monitor, read.git_untracked_cache), (*monitor, *cache), "{name}: what is on");
        assert_eq!(
            (read.git_file_monitor, read.git_untracked_cache),
            (git_reads_true(&theirs, "core.fsmonitor"), git_reads_true(&theirs, "core.untrackedCache")),
            "{name}: read as Git reads it"
        );
        assert!(!read.network_drive, "{name}");
        git.turn_off_git_speed_ups(&location, &Cancel::new()).expect("turn off");
        for (on, key) in [(monitor, "core.fsmonitor"), (cache, "core.untrackedCache")] {
            if *on {
                let unset = if values(&theirs, key) > 1 { "--unset-all" } else { "--unset" };
                run(&theirs, &["config", "--local", unset, key]);
            }
        }
        let (got, want) = (
            std::fs::read(ours.join(".git").join("config")).unwrap(),
            std::fs::read(theirs.join(".git").join("config")).unwrap(),
        );
        assert_eq!(String::from_utf8_lossy(&got), String::from_utf8_lossy(&want), "{name}: the file as Git leaves it");
        assert_eq!(got, want, "{name}: byte for byte");
        assert_eq!(
            git.read_native_refresh(&location).expect("read again"),
            NativeRefreshState::default(),
            "{name}: nothing is on afterwards"
        );
        assert!(git.cli_attempts().is_empty(), "{:?}", git.cli_attempts());
    }
}

/// Nothing to turn off leaves the file untouched (not even rewritten), as Git, which is not run then.
#[test]
fn turn_off_with_nothing_on_does_not_touch_the_file() {
    common::git_executable();
    let sandbox = Sandbox::new("turn_off_nothing");
    let checkout = sandbox.init("repo");
    let file = checkout.join(".git").join("config");
    let before = (std::fs::read(&file).unwrap(), std::fs::metadata(&file).unwrap().modified().unwrap());
    let git = common::native(Vec::new());
    let location = git.open(&checkout).expect("open");
    git.turn_off_git_speed_ups(&location, &Cancel::new()).expect("turn off");
    assert_eq!((std::fs::read(&file).unwrap(), std::fs::metadata(&file).unwrap().modified().unwrap()), before);
}

/// Both are on and the write fails at one of its steps, or finds another program's lock: neither is off, as the error says, and
/// the next try turns off both. (A kill: `native_kill`.)
#[test]
fn a_turn_off_that_fails_changes_neither_and_can_be_made_again() {
    use sgd_core::native_write::set_failpoint;
    common::git_executable();
    let sandbox = Sandbox::new("turn_off_stopped");
    let git = common::native(Vec::new());
    let checkout = sandbox.init("repo");
    let file = checkout.join(".git").join("config");
    let plain = std::fs::read(&file).unwrap();
    for key in ["core.fsmonitor", "core.untrackedCache"] {
        run(&checkout, &["config", key, "true"]);
    }
    let both = std::fs::read(&file).unwrap();
    let location = git.open(&checkout).expect("open");
    let steps = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = steps.clone();
    set_failpoint(Some(Box::new(move |name| {
        seen.borrow_mut().push(name.to_string());
        None
    })));
    let done = git.turn_off_git_speed_ups(&location, &Cancel::new());
    set_failpoint(None);
    done.expect("turn off");
    assert_eq!(std::fs::read(&file).unwrap(), plain);
    let steps = steps.take();
    println!("{steps:?}");
    assert!(!steps.is_empty());
    for (at, name) in steps.iter().enumerate() {
        let what = format!("{at} {name}");
        std::fs::write(&file, &both).unwrap();
        let mut count = 0;
        set_failpoint(Some(Box::new(move |_| {
            count += 1;
            (count == at + 1).then_some(false)
        })));
        let outcome = git.turn_off_git_speed_ups(&location, &Cancel::new());
        set_failpoint(None);
        let error = outcome.expect_err("a step failed");
        assert!(!checkout.join(".git").join("config.lock").exists(), "{what}");
        assert!(std::fs::read(&file).unwrap() == both, "{what}: one is off already: {error:#}");
        git.turn_off_git_speed_ups(&location, &Cancel::new()).unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert_eq!(std::fs::read(&file).unwrap(), plain, "{what}");
    }
    // another program holds the file
    std::fs::write(&file, &both).unwrap();
    let lock = checkout.join(".git").join("config.lock");
    std::fs::write(&lock, "somebody else's").unwrap();
    let error = git.turn_off_git_speed_ups(&location, &Cancel::new()).expect_err("locked").to_string();
    assert!(error.contains("nothing was changed (config.lock exists)"), "{error}");
    assert_eq!(std::fs::read(&file).unwrap(), both);
    assert_eq!(std::fs::read(&lock).unwrap(), b"somebody else's");
    std::fs::remove_file(&lock).unwrap();
    git.turn_off_git_speed_ups(&location, &Cancel::new()).expect("the next try");
    assert_eq!(std::fs::read(&file).unwrap(), plain);
}
