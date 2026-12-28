//! The message of a cherry-picked commit, byte for byte as Git records it: each value of `commit.cleanup`, with and without
//! `-x`, for a pick that commits at once, one that stops at a conflict and is continued, and one that commits nothing.

mod common;

use sgd_core::{Cancel, CherryPickOptions, CherryPickResult, Git};
use std::path::{Path, PathBuf};

const MESSAGES: &[(&str, &str)] = &[
    ("line ends of Windows", "one\r\n\r\ntwo\r\n"),
    ("blanks at line ends and empty lines", "one  \n\ntwo\t \n\n\n\nthree\n\n\n"),
    ("no last line end", "one\n\ntwo"),
    ("a subject", "one\n"),
    ("a subject without a line end", "one"),
    ("a trailer", "one\n\ntwo\n\nSigned-off-by: a <a@example.invalid>\n"),
    ("a trailer without a line end", "one\n\ntwo\n\nSigned-off-by: a <a@example.invalid>"),
    ("a trailer with line ends of Windows", "one\r\n\r\ntwo\r\n\r\nSigned-off-by: a <a@example.invalid>\r\n"),
    ("a trailer and an empty line", "one\n\nSigned-off-by: a <a@example.invalid>\n\n"),
    ("picked before", "one\n\n(cherry picked from commit 1111111111111111111111111111111111111111)\n"),
    ("comments and a scissors line", "one\n\n# two\n# ------------------------ >8 ------------------------\nthree\n"),
    ("empty lines first", "\n\none\n"),
    ("blanks and line ends of Windows first", " \t\n\r\n\x0b\none\n"),
    ("a trailer and an empty line of Windows", "one\n\nSigned-off-by: a <a@example.invalid>\r\n\r\n"),
    ("only a comment", "# one\n"),
    ("only empty lines", "\n\n"),
    ("nothing", ""),
];

const CLEANUPS: [Option<&str>; 7] =
    [None, Some("default"), Some("verbatim"), Some("whitespace"), Some("strip"), Some("scissors"), Some("unknown")];

/// Git, with whether it succeeded and what it wrote.
fn git(folder: &Path, args: &[&str]) -> (bool, Vec<u8>) {
    let mut command = common::command();
    command.current_dir(folder).args(args).env("LC_ALL", "C").env("GIT_EDITOR", "true");
    let out = command.stdin(std::process::Stdio::null()).output().unwrap();
    (out.status.success(), out.stdout)
}

fn ok(folder: &Path, args: &[&str]) -> String {
    let (good, out) = git(folder, args);
    assert!(good, "git {args:?}");
    String::from_utf8(out).unwrap()
}

/// The message of HEAD as it is in the object.
fn recorded(folder: &Path) -> String {
    let commit = ok(folder, &["cat-file", "commit", "HEAD"]);
    commit.split_once("\n\n").unwrap().1.to_string()
}

#[derive(Clone, Copy, PartialEq)]
enum Onto {
    Another,
    Conflict,
    /// The same change: nothing is left to commit.
    Same,
}

/// A repository with a commit that has `message` exactly, and the ids: (picked, onto).
fn repository(sandbox: &common::Sandbox, name: &str, message: &str, how: Onto) -> (PathBuf, String, String) {
    let folder = sandbox.init(name);
    let commit = |file: &str, text: &str| {
        sandbox.write(&folder, file, text);
        sandbox.commit(&folder, "a commit");
        ok(&folder, &["rev-parse", "HEAD"]).trim().to_string()
    };
    let base = commit("f", "1\n");
    let made = commit("f", "2\n");
    let object = ok(&folder, &["cat-file", "commit", &made]);
    let file = folder.join(".git").join("made");
    std::fs::write(&file, format!("{}\n\n{message}", object.split_once("\n\n").unwrap().0)).unwrap();
    let picked = ok(&folder, &["hash-object", "-t", "commit", "-w", ".git/made"]).trim().to_string();
    ok(&folder, &["reset", "-q", "--hard", &base]);
    let onto = match how {
        Onto::Another => commit("g", "g\n"),
        Onto::Conflict => commit("f", "3\n"),
        Onto::Same => commit("f", "2\n"),
    };
    (folder, picked, onto)
}

/// `commit.cleanup`, and back to `onto` with nothing in progress.
fn start(folder: &Path, onto: &str, cleanup: Option<&str>) {
    git(folder, &["cherry-pick", "--quit"]);
    ok(folder, &["reset", "-q", "--hard", onto]);
    for file in ["MERGE_MSG", "COMMIT_EDITMSG"] {
        let _ = std::fs::remove_file(folder.join(".git").join(file));
    }
    let _ = git(folder, &["config", "--unset", "commit.cleanup"]);
    if let Some(value) = cleanup {
        ok(folder, &["config", "commit.cleanup", value]);
    }
}

fn pick(engine: &Git, folder: &Path, id: &str, record_origin: bool, no_commit: bool) -> CherryPickResult {
    let at = engine.open(folder).unwrap();
    let options = CherryPickOptions { record_origin, no_commit, mainline: None };
    engine.cherry_pick(&at, &[id.to_string()], &options, None, &Cancel::new()).unwrap()
}

/// Each message with each setting: `git` and `ours` answer with what is to be equal.
fn compare(
    name: &str,
    how: Onto,
    theirs: impl Fn(&Path, &str, bool) -> String,
    ours: impl Fn(&Git, &Path, &str, bool) -> String,
) {
    let sandbox = common::Sandbox::new(name);
    common::git_executable();
    let engine = common::native(Vec::new());
    let mut different = Vec::new();
    for (number, (what, message)) in MESSAGES.iter().enumerate() {
        // (a pick that is continued without a message is no commit)
        if how == Onto::Conflict && (message.trim().is_empty() || message.starts_with('#')) {
            continue;
        }
        let (folder, picked, onto) = repository(&sandbox, &format!("r{number}"), message, how);
        for cleanup in CLEANUPS {
            for record_origin in [false, true] {
                // (Git refuses the word there and writes no COMMIT_EDITMSG)
                if how == Onto::Same && cleanup == Some("unknown") && record_origin {
                    continue;
                }
                start(&folder, &onto, cleanup);
                let wanted = theirs(&folder, &picked, record_origin);
                start(&folder, &onto, cleanup);
                let got = ours(&engine, &folder, &picked, record_origin);
                if wanted != got {
                    let x = if record_origin { "-x" } else { "no -x" };
                    different.push(format!("{what}, {cleanup:?}, {x}:\n    Git  {wanted:?}\n    ours {got:?}"));
                }
            }
        }
    }
    assert!(engine.cli_attempts().is_empty(), "{:?}", engine.cli_attempts());
    assert!(different.is_empty(), "{} messages differ:\n{}", different.len(), different.join("\n"));
}

fn theirs(folder: &Path, picked: &str, record_origin: bool, no_commit: bool) -> bool {
    let mut args = vec!["cherry-pick"];
    args.extend(record_origin.then_some("-x"));
    args.extend(no_commit.then_some("--no-commit"));
    args.push(picked);
    git(folder, &args).0
}

fn kept(folder: &Path) -> String {
    std::fs::read_to_string(folder.join(".git").join("MERGE_MSG")).unwrap()
}

#[test]
fn a_pick_that_commits_at_once_records_gits_message() {
    compare(
        "pick_message_once",
        Onto::Another,
        |folder, picked, x| {
            assert!(theirs(folder, picked, x, false));
            recorded(folder)
        },
        |engine, folder, picked, x| {
            pick(engine, folder, picked, x, false);
            recorded(folder)
        },
    );
}

/// What the hook is shown is not cleaned yet; what it leaves is.
#[test]
fn a_hook_sees_and_changes_the_message_as_with_git() {
    let hook = "#!/bin/sh\ncp \"$1\" .git/shown\nprintf 'added  \\n# comment\\n\\n\\n' >> \"$1\"\n";
    let install = |folder: &Path| {
        let hooks = folder.join(".git").join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        common::write_hook(hooks.join("prepare-commit-msg"), hook).unwrap();
    };
    let seen = |folder: &Path| {
        let shown = std::fs::read_to_string(folder.join(".git").join("shown")).unwrap();
        std::fs::remove_file(folder.join(".git").join("shown")).unwrap();
        format!("{shown}=> {}", recorded(folder))
    };
    compare(
        "pick_message_hook",
        Onto::Another,
        |folder, picked, x| {
            install(folder);
            assert!(theirs(folder, picked, x, false));
            seen(folder)
        },
        |engine, folder, picked, x| {
            pick(engine, folder, picked, x, false);
            seen(folder)
        },
    );
}

#[test]
fn a_pick_that_stops_and_is_continued_records_gits_message() {
    let resolve = |folder: &Path| {
        std::fs::write(folder.join("f"), "4\n").unwrap();
        ok(folder, &["add", "f"]);
    };
    compare(
        "pick_message_conflict",
        Onto::Conflict,
        |folder, picked, x| {
            assert!(!theirs(folder, picked, x, false));
            let kept = kept(folder);
            resolve(folder);
            ok(folder, &["cherry-pick", "--continue"]);
            format!("{kept}=> {}", recorded(folder))
        },
        |engine, folder, picked, x| {
            assert!(pick(engine, folder, picked, x, false).stop.is_some());
            let kept = kept(folder);
            resolve(folder);
            let at = engine.open(folder).unwrap();
            let done = engine.continue_cherry_pick(&at, None, &Cancel::new()).unwrap();
            assert!(done.stop.is_none(), "{done:?}");
            format!("{kept}=> {}", recorded(folder))
        },
    );
}

#[test]
fn a_pick_without_a_commit_keeps_the_message_as_it_is() {
    compare(
        "pick_message_no_commit",
        Onto::Another,
        |folder, picked, x| {
            assert!(theirs(folder, picked, x, true));
            kept(folder)
        },
        |engine, folder, picked, x| {
            pick(engine, folder, picked, x, true);
            kept(folder)
        },
    );
}

#[test]
fn a_pick_that_brings_nothing_shows_the_message_as_git_does() {
    let shown = |folder: &Path| {
        format!("{}=> {}", kept(folder), std::fs::read_to_string(folder.join(".git").join("COMMIT_EDITMSG")).unwrap())
    };
    compare(
        "pick_message_empty",
        Onto::Same,
        |folder, picked, x| {
            assert!(!theirs(folder, picked, x, false));
            shown(folder)
        },
        |engine, folder, picked, x| {
            assert!(pick(engine, folder, picked, x, false).stop.is_some());
            shown(folder)
        },
    );
}

/// `git commit` in place of `git cherry-pick --continue`: the message is edited there, so `scissors` cuts it at the first such
/// line, one of the picked commit's own too, and its comments stay. (The app's message box asks for a message; this is the
/// library's commit without one.)
#[test]
fn a_commit_during_a_stopped_pick_takes_the_kept_message_as_git_does() {
    let sandbox = common::Sandbox::new("pick_message_commit");
    common::git_executable();
    let engine = common::native(Vec::new());
    for (number, (what, message)) in MESSAGES.iter().enumerate() {
        if message.trim().is_empty() || message.starts_with('#') {
            continue;
        }
        let (folder, picked, onto) = repository(&sandbox, &format!("r{number}"), message, Onto::Conflict);
        for (cleanup, comment) in [(None, "#"), (Some("strip"), ";"), (Some("scissors"), "#"), (Some("scissors"), ";")]
        {
            ok(&folder, &["config", "core.commentChar", comment]);
            let committed = |commit: &dyn Fn()| {
                start(&folder, &onto, cleanup);
                assert!(!theirs(&folder, &picked, false, false));
                std::fs::write(folder.join("f"), "4\n").unwrap();
                ok(&folder, &["add", "f"]);
                commit();
                recorded(&folder)
            };
            let wanted = committed(&|| drop(ok(&folder, &["commit", "--quiet"])));
            let got = committed(&|| {
                let place = engine.open(&folder).unwrap();
                sgd_core::native_write::commit(&engine, &place, &Default::default(), &Cancel::new()).unwrap();
            });
            assert_eq!(got, wanted, "{what}, {cleanup:?}, {comment}");
        }
    }
}
