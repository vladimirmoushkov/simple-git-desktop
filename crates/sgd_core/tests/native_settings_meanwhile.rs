//! A hook that changes the settings in the middle of an operation, with Git as the oracle. Git reads its settings once, when it
//! starts, and so does the engine: what a hook changes counts for the next operation, whatever the engine has read by then.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write;
use sgd_core::{Cancel, CherryPickOptions, Git};
use std::path::Path;
use support::*;

const LF: &str = "one\ntwo\nthree\n";

/// `main` and `side` differ in `a.txt`, `n.txt` (only in `side`) and `f.flt`, whose filter has no command at first.
fn prepared(dir: &Path) {
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    write(dir, ".gitattributes", "*.flt filter=meanwhile\n");
    write(dir, "a.txt", LF);
    write(dir, "f.flt", LF);
    write(dir, "same.txt", LF);
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + 10, &["commit", "-q", "-m", "base"]);
    git_ok(dir, &["switch", "-q", "-c", "side"]);
    write(dir, "a.txt", "side\ntwo\nthree\n");
    write(dir, "n.txt", LF);
    write(dir, "x.sh", LF);
    #[cfg(unix)]
    std::fs::set_permissions(dir.join("x.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    git_ok(dir, &["add", "-A"]);
    git_ok(dir, &["update-index", "--chmod=+x", "x.sh"]);
    git_dated_ok(dir, T0 + 20, &["commit", "-q", "-m", "side"]);
    git_ok(dir, &["switch", "-q", "main"]);
    write(dir, "m.txt", LF);
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + 30, &["commit", "-q", "-m", "main"]);
}

/// The hook does its work once, at the state or moment `when`.
fn hook(dir: &Path, event: &str, when: &str, settings: &str) {
    // (the Git of the tests by its path: in one run on GitHub a `git` on the PATH is an alarm for what the app starts)
    let program = common::git_executable().display().to_string().replace('\\', "/");
    let text = format!(
        "#!/bin/sh\ngit() {{ '{program}' \"$@\"; }}\ndone=$(git rev-parse --git-dir)/meanwhile\n[ -e \"$done\" ] && exit 0\n\
         [ -z \"{when}\" ] || [ \"$1\" = \"{when}\" ] || exit 0\n: > \"$done\"\n{settings}\nexit 0\n"
    );
    let folder = git_dir(dir).join("hooks");
    std::fs::create_dir_all(&folder).unwrap();
    common::write_hook(folder.join(event), text).unwrap();
}

struct Operation {
    name: &'static str,
    before: fn(&Path),
    command: &'static [&'static str],
    action: fn(&Git, &Path) -> anyhow::Result<()>,
}

const OPERATIONS: [Operation; 4] = [
    Operation {
        name: "switch",
        before: |_| (),
        command: &["switch", "-q", "side"],
        action: |git, d| native_write::switch_branch(git, &location(d), "side", &Cancel::new()),
    },
    Operation {
        name: "commit",
        before: |d| {
            write(d, "a.txt", "one\r\nedited\r\n");
            git_ok(d, &["add", "a.txt"]);
            write(d, "same.txt", "one\r\ntwo\r\nthree\r\n");
        },
        command: &["commit", "-q", "-m", "work"],
        action: |git, d| git.commit(&location(d), "work", None, None, &Cancel::new()),
    },
    Operation {
        name: "merge",
        before: |_| (),
        command: &["merge", "-q", "--no-edit", "side"],
        action: |git, d| {
            native_write::merge_branch(git, &location(d), "main", &head_id(d), "side", None, &Cancel::new())
        },
    },
    Operation {
        name: "cherry-pick",
        before: |_| (),
        command: &["cherry-pick", "side"],
        action: |git, d| {
            let side = git_ok(d, &["rev-parse", "side"]).trim().to_string();
            git.cherry_pick(&location(d), &[side], &CherryPickOptions::default(), None, &Cancel::new()).map(drop)
        },
    },
];

const SETTINGS: [(&str, &str); 7] = [
    ("line ends", "git config core.autocrlf true"),
    (
        "line ends of all files",
        "git config core.eol crlf; printf '* text=auto\\n' > \"$(git rev-parse --git-dir)/info/attributes\"",
    ),
    ("a filter", "git config filter.meanwhile.smudge 'sed s/^/x/'; git config filter.meanwhile.clean 'sed s/^x//'"),
    ("the name", "git config user.name Somebody; git config user.email s@example.com"),
    ("the branch's remote", "git config branch.side.remote elsewhere; git config checkout.defaultRemote elsewhere"),
    ("the mode of files", "git config core.fileMode false"),
    (
        // (`.gitattributes` and `f.flt` stay: a switch that takes a file off the disk is refused when the file names a filter,
        // or has one and its content has to be read to know whether it was changed)
        "a sparse checkout",
        "git config core.sparseCheckout true; mkdir -p \"$(git rev-parse --git-dir)/info\"; \
         printf '/.gitattributes\\n/a.txt\\n/f.flt\\n' > \"$(git rev-parse --git-dir)/info/sparse-checkout\"",
    ),
];

/// What a person finds afterwards: the bytes of the files, the entries, the branches and what Git calls changed.
fn found(dir: &Path) -> String {
    let status = git_try(dir, &["status", "--porcelain"]).text();
    let log = git_ok(dir, &["log", "--all", "--format=%T %an %ae %cn %s"]);
    let head = git_ok(dir, &["symbolic-ref", "HEAD"]);
    let files: Vec<String> = ["a.txt", "f.flt", "n.txt", "m.txt", "same.txt", "x.sh"]
        .iter()
        .map(|name| {
            let bytes = std::fs::read(dir.join(name)).ok().map(|b| b.escape_ascii().to_string());
            format!("{name}: {bytes:?} {}", is_executable(&dir.join(name)))
        })
        .collect();
    let left_out = git_ok(dir, &["ls-files", "-t"]);
    format!("{head}{}\n{}{left_out}{status}\n{log}", files.join("\n"), staged(dir))
}

fn is_executable(file: &Path) -> bool {
    #[cfg(unix)]
    let is =
        file.metadata().is_ok_and(|meta| std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o100 != 0);
    #[cfg(not(unix))]
    let is = file.is_dir();
    is
}

#[test]
fn a_hook_that_changes_the_settings_is_heard_as_git_hears_it() {
    common::require_git_at_least(2, 56);
    let mut different = Vec::new();
    for operation in OPERATIONS {
        for (event, when) in [("reference-transaction", "prepared"), ("pre-commit", ""), ("post-checkout", "")] {
            // (the other two events are of one operation each)
            let of = [("pre-commit", "commit"), ("post-checkout", "switch")];
            if of.iter().any(|(own, only)| *own == event && *only != operation.name) {
                continue;
            }
            for (what, settings) in SETTINGS {
                let name = format!("{}, {event}, {what}", operation.name);
                let sb = Sandbox::new("meanwhile");
                let pair = Pair::empty(&sb);
                pair.both(prepared);
                pair.both(operation.before);
                pair.both(|d| hook(d, event, when, settings));
                let theirs = git_dated_try(&pair.git, T0 + 100, operation.command);
                let git = native_dated(T0 + 100);
                let ours = (operation.action)(&git, &pair.native);
                let ran = [&pair.git, &pair.native].map(|d| git_dir(d).join("meanwhile").exists());
                assert_eq!(ran, [true, true], "{name}");
                evidence("settings meanwhile", format!("{name}: git {}, ours {ours:?}", theirs.text()));
                let mut compare = |step: &str, theirs: Out, ours: anyhow::Result<()>| {
                    let (oracle, mine) = (found(&pair.git), found(&pair.native));
                    if theirs.ok() != ours.is_ok() || oracle != mine {
                        let git = theirs.text();
                        different.push(format!("{name}{step}\n--- git {git}\n{oracle}\n--- ours {ours:?}\n{mine}"));
                    }
                };
                compare("", theirs, ours);
                // the same engine goes on with the settings of now
                if operation.name == "switch" {
                    let ours = native_write::switch_branch(&git, &location(&pair.native), "main", &Cancel::new());
                    compare(", and back", git_dated_try(&pair.git, T0 + 200, &["switch", "-q", "main"]), ours);
                }
            }
        }
    }
    assert!(different.is_empty(), "{}", different.join("\n==========\n"));
}
