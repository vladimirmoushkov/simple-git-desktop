//! The comparison tests for what lane C builds after its guard module (`create a stash`, `apply a stash`,
//! `take_conflict_side`): the plain Git commands (`common/git_does.rs`) and the built-in engine, in two copies of one
//! disposable repository, and the whole Git folder and the working folder compared after each call (times masked).
//!
//! A native call that ends in `Unsupported` is never counted as a pass.

#[path = "common/mod.rs"]
mod common;
#[path = "t5c_support/dump.rs"]
mod dump;
#[path = "common/git_does.rs"]
mod git_does;
#[path = "native_local_writes/support.rs"]
mod support;

use git_does::{Plain, Writes as _};
use sgd_core::{Cancel, ConflictSide, StashEntry};
use std::path::{Path, PathBuf};
use support::*;

struct Sides {
    _sb: Sandbox,
    command: PathBuf,
    native: PathBuf,
    command_root: PathBuf,
    native_root: PathBuf,
}

fn oracle(time: i64) -> Plain {
    let mut variables = base_variables();
    variables.extend(dated(time));
    Plain::with(variables)
}

fn fixture(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    write(dir, ".gitignore", "*.log\n");
    write(dir, "a.txt", "one\ntwo\nthree\n");
    write(dir, "b.txt", "bee\n");
    write(dir, "sub/c.txt", "see\n");
    write(dir, "sp ace/d e.txt", "dee\n");
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
}

fn sides(name: &str, setup: &dyn Fn(&Path)) -> Sides {
    let sb = Sandbox::new(name);
    let (command_root, native_root) = (sb.path("command"), sb.path("native"));
    let (command, native) = (command_root.join("repo"), native_root.join("repo"));
    for dir in [&command, &native] {
        fixture(dir);
        setup(dir);
    }
    Sides { _sb: sb, command, native, command_root, native_root }
}

fn same_state(side: &Sides, context: &str) {
    // The cache-tree extension of the index is left out: libgit2 and Git order a folder's sub-trees in it differently,
    // and Git reads either (the status comparison below and the later reads show that the index is accepted).
    let without_cache_tree = |text: String| -> String {
        text.lines().filter(|line| !line.starts_with("ext TREE")).collect::<Vec<_>>().join("\n")
    };
    let (c, n) = (
        without_cache_tree(dump::dump(&side.command, &side.command_root)),
        without_cache_tree(dump::dump(&side.native, &side.native_root)),
    );
    if c != n {
        let (cl, nl): (Vec<&str>, Vec<&str>) = (c.lines().collect(), n.lines().collect());
        let at = cl.iter().zip(nl.iter()).position(|(a, b)| a != b).unwrap_or(cl.len().min(nl.len()));
        let from = at.saturating_sub(3);
        panic!(
            "the folders differ {context}\n--- command (from line {from})\n{}\n--- native\n{}",
            cl[from..(at + 14).min(cl.len())].join("\n"),
            nl[from..(at + 14).min(nl.len())].join("\n")
        );
    }
    let status = |dir: &Path| git_ok(dir, &["status", "--porcelain=v2", "--untracked-files=all"]);
    assert_eq!(status(&side.command), status(&side.native), "status differs {context}");
}

// ------------------------------------------------------------------------------------------------ create a stash

type Setup = Box<dyn Fn(&Path)>;

fn b(f: impl Fn(&Path) + 'static) -> Setup {
    Box::new(f)
}

fn changes() -> Vec<(&'static str, Setup, bool, Option<&'static str>)> {
    vec![
        ("unstaged edit", b(|d| write(d, "a.txt", "one\nTWO\nthree\n")), false, None),
        (
            "staged edit",
            b(|d| {
                write(d, "b.txt", "BEE\n");
                git_ok(d, &["add", "b.txt"]);
            }),
            false,
            None,
        ),
        (
            "staged and unstaged on one file",
            b(|d| {
                write(d, "a.txt", "ONE\ntwo\nthree\n");
                git_ok(d, &["add", "a.txt"]);
                write(d, "a.txt", "ONE\ntwo\nTHREE\n");
            }),
            false,
            Some("both kinds"),
        ),
        ("deleted file", b(|d| std::fs::remove_file(d.join("b.txt")).unwrap()), false, None),
        (
            "staged rename",
            b(|d| {
                git_ok(d, &["mv", "b.txt", "bb.txt"]);
            }),
            false,
            None,
        ),
        (
            "untracked file not taken",
            b(|d| {
                write(d, "new.txt", "x\n");
                write(d, "a.txt", "changed\n");
            }),
            false,
            None,
        ),
        (
            "untracked file taken",
            b(|d| {
                write(d, "new.txt", "x\n");
                write(d, "dir/new2.txt", "y\n");
                write(d, "a.txt", "changed\n");
            }),
            true,
            Some("with untracked"),
        ),
        (
            "ignored file stays",
            b(|d| {
                write(d, "x.log", "log\n");
                write(d, "a.txt", "changed\n");
            }),
            true,
            None,
        ),
        ("a message with spaces", b(|d| write(d, "a.txt", "changed\n")), false, Some("  padded message  ")),
        ("nothing to save", b(|_| {}), false, None),
        ("binary file", b(|d| std::fs::write(d.join("blob.bin"), [0u8, 1, 2, 255, 0]).unwrap()), true, None),
    ]
}

#[test]
fn creating_a_stash_matches_the_command_route() {
    for (label, setup, untracked, message) in changes() {
        let s = sides("stash_create", &*setup);
        let (command, native_git) = (oracle(T0 + 600), native_dated(T0 + 600));
        // On purpose: the app takes the spaces off the ends of what a person typed, Git keeps them. So Git gets it without.
        let without_spaces = message.map(str::trim);
        let expected = command.stash(&location(&s.command), without_spaces, untracked, &Cancel::new()).unwrap();
        let actual = native_git.stash(&location(&s.native), message, untracked, &Cancel::new());
        let actual = actual.unwrap_or_else(|e| panic!("{label}: {e:#}"));
        if actual != expected {
            let shape = |dir: &Path| {
                ["refs/stash", "refs/stash^2", "refs/stash^3"]
                    .iter()
                    .map(|name| git_try(dir, &["cat-file", "-p", name]).stdout)
                    .collect::<Vec<_>>()
                    .join("--\n")
            };
            panic!("{label}: the result\n--- command\n{}\n--- native\n{}", shape(&s.command), shape(&s.native));
        }
        same_state(&s, &format!("after creating a stash ({label})"));
        assert_eq!(
            git_try(&s.command, &["rev-parse", "--verify", "--quiet", "refs/stash"]).stdout,
            git_try(&s.native, &["rev-parse", "--verify", "--quiet", "refs/stash"]).stdout,
            "{label}: the stash commit"
        );
    }
}

/// Git refuses it too, because it cannot write the conflicts as a tree; the app says before that what is in the way.
#[test]
fn creating_a_stash_in_the_middle_of_a_merge_is_refused_in_the_words_of_the_app_with_nothing_changed() {
    let s = sides("stash_midmerge", &|d| {
        git_ok(d, &["switch", "-q", "-c", "side"]);
        write(d, "a.txt", "side\n");
        git_dated_ok(d, T0 + 60, &["commit", "-q", "-am", "side"]);
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "a.txt", "main\n");
        git_dated_ok(d, T0 + 120, &["commit", "-q", "-am", "main"]);
        let _ = git_try(d, &["merge", "side"]);
    });
    let every_file = |repo: &Path, root: &Path| dump::tree_dump(repo, root, &[]);
    let state = || (every_file(&s.command, &s.command_root), every_file(&s.native, &s.native_root));
    let before = state();
    let git = oracle(T0 + 600).stash(&location(&s.command), None, false, &Cancel::new()).unwrap_err();
    let git = format!("{git:#}");
    let of_the_merge = ["could not write index", "a.txt: needs merge"].iter().any(|words| git.contains(words));
    assert!(of_the_merge, "Git refuses for another reason: {git}");
    let ours = native_dated(T0 + 600).stash(&location(&s.native), None, false, &Cancel::new()).unwrap_err();
    assert_eq!(format!("{ours:#}"), "Merge in progress. Finish it before stashing.");
    let after = state();
    assert!(after.0 == before.0, "Git's refusal changed something");
    assert!(after.1 == before.1, "our refusal changed something");
    same_state(&s, "after the refusal");
}

// ----------------------------------------------------------------------------------------------- apply a stash

fn stashed(dir: &Path, edit: &dyn Fn(&Path), untracked: bool) {
    edit(dir);
    let mut args = vec!["stash", "push", "-q"];
    if untracked {
        args.push("--include-untracked");
    }
    git_dated_ok(dir, T0 + 300, &args);
}

fn first(side: &Path) -> StashEntry {
    native().stashes(&location(side)).unwrap().remove(0)
}

/// What a case must end in.
#[derive(Clone, Copy, PartialEq)]
enum Ends {
    /// Git applies it, and so does the built-in engine, to the same files, index and stash list.
    Applied,
    /// Git refuses, and the built-in engine refuses in the same words, changing nothing either.
    Refused,
    /// Git applies it; the built-in engine refuses by name and changes nothing (a gap that is written down here, never
    /// counted as a pass of the apply).
    NotYet,
    /// Git refuses and, as a side effect of the refusal, unstages what the person had staged elsewhere (its index ends
    /// with HEAD's entries there). The built-in engine refuses in the same words and leaves the index as it was: a
    /// difference on purpose, written down here and in the report.
    SaferRefusal,
}

fn staged_edit(d: &Path) {
    write(d, "b.txt", "BEE\n");
    git_ok(d, &["add", "b.txt"]);
}

/// Git's refusal of a stash with a staged part while a file is staged, with the engine's line after it: Git calls the file a
/// local change and names no way out. Any other refusal as it is.
fn with_a_way_out(said: &str) -> String {
    let file = said
        .strip_prefix("error: Your local changes to the following files would be overwritten by merge:\n  ")
        .and_then(|rest| rest.strip_suffix("\nIndex was not unstashed."));
    match file {
        Some(file) => format!(
            "{said}\n{file} is staged, and the stash has staged changes of its own. Nothing was changed. Unstage or commit \
             {file}, and try again."
        ),
        None => said.to_string(),
    }
}

#[test]
fn applying_a_stash_matches_the_command_route() {
    let cases: Vec<(&str, Setup, Setup, bool, Ends)> = vec![
        (
            "clean apply",
            b(|d| stashed(d, &|d| write(d, "a.txt", "one\nTWO\nthree\n"), false)),
            b(|_| {}),
            false,
            Ends::Applied,
        ),
        (
            "clean apply and drop",
            b(|d| stashed(d, &|d| write(d, "a.txt", "one\nTWO\nthree\n"), false)),
            b(|_| {}),
            true,
            Ends::Applied,
        ),
        ("staged state comes back", b(|d| stashed(d, &staged_edit, false)), b(|_| {}), false, Ends::Applied),
        (
            "staged and unstaged edits of one file",
            b(|d| {
                stashed(
                    d,
                    &|d| {
                        write(d, "a.txt", "ONE\ntwo\nthree\n");
                        git_ok(d, &["add", "a.txt"]);
                        write(d, "a.txt", "ONE\ntwo\nTHREE\n");
                    },
                    false,
                )
            }),
            b(|_| {}),
            true,
            Ends::Applied,
        ),
        (
            "with untracked files",
            b(|d| {
                stashed(
                    d,
                    &|d| {
                        write(d, "u.txt", "u\n");
                        write(d, "dir/v.txt", "v\n");
                        write(d, "a.txt", "x\n");
                    },
                    true,
                )
            }),
            b(|_| {}),
            true,
            Ends::Applied,
        ),
        (
            "a new staged file",
            b(|d| {
                stashed(
                    d,
                    &|d| {
                        write(d, "n.txt", "new\n");
                        git_ok(d, &["add", "n.txt"]);
                    },
                    false,
                )
            }),
            b(|_| {}),
            false,
            Ends::Applied,
        ),
        (
            "a deleted file",
            b(|d| stashed(d, &|d| std::fs::remove_file(d.join("b.txt")).unwrap(), false)),
            b(|_| {}),
            true,
            Ends::Applied,
        ),
        (
            "a deletion staged",
            b(|d| {
                stashed(
                    d,
                    &|d| {
                        git_ok(d, &["rm", "-q", "b.txt"]);
                    },
                    false,
                )
            }),
            b(|_| {}),
            false,
            Ends::Applied,
        ),
        (
            "a rename staged",
            b(|d| {
                stashed(
                    d,
                    &|d| {
                        git_ok(d, &["mv", "b.txt", "bb.txt"]);
                    },
                    false,
                )
            }),
            b(|_| {}),
            false,
            Ends::Applied,
        ),
        (
            "a binary file",
            b(|d| stashed(d, &|d| std::fs::write(d.join("blob.bin"), [0u8, 1, 2, 255, 0]).unwrap(), true)),
            b(|_| {}),
            false,
            Ends::Applied,
        ),
        (
            "an edit in a file with spaces in its name and a folder",
            b(|d| {
                stashed(
                    d,
                    &|d| {
                        write(d, "sp ace/d e.txt", "DEE\n");
                        write(d, "sub/c.txt", "SEE\n");
                    },
                    false,
                )
            }),
            b(|_| {}),
            false,
            Ends::Applied,
        ),
        (
            "a dirty working folder, another file",
            b(|d| stashed(d, &|d| write(d, "a.txt", "one\nTWO\nthree\n"), false)),
            b(|d| write(d, "b.txt", "local\n")),
            false,
            Ends::Applied,
        ),
        (
            "a dirty working folder, another file, with an untracked one",
            b(|d| stashed(d, &|d| write(d, "a.txt", "one\nTWO\nthree\n"), false)),
            b(|d| {
                write(d, "b.txt", "local\n");
                write(d, "scratch.txt", "mine\n");
            }),
            true,
            Ends::Applied,
        ),
        (
            "a later commit on another file",
            b(|d| stashed(d, &|d| write(d, "a.txt", "one\nTWO\nthree\n"), false)),
            b(|d| {
                write(d, "b.txt", "later\n");
                git_dated_ok(d, T0 + 400, &["commit", "-q", "-am", "later"]);
            }),
            true,
            Ends::Applied,
        ),
        (
            "a later commit on the same file, changes far apart",
            b(|d| stashed(d, &|d| write(d, "a.txt", "ONE\ntwo\nthree\n"), false)),
            b(|d| {
                write(d, "a.txt", "one\ntwo\nTHREE\n");
                git_dated_ok(d, T0 + 400, &["commit", "-q", "-am", "later"]);
            }),
            false,
            Ends::Applied,
        ),
        (
            "staged changes already in the index, elsewhere",
            b(|d| stashed(d, &staged_edit, false)),
            b(|d| {
                write(d, "sub/c.txt", "see more\n");
                git_ok(d, &["add", "sub/c.txt"]);
            }),
            false,
            Ends::SaferRefusal,
        ),
        (
            "staged changes already in the index, and a stash without a staged state",
            b(|d| stashed(d, &|d| write(d, "a.txt", "one\nTWO\nthree\n"), false)),
            b(|d| {
                write(d, "sub/c.txt", "see more\n");
                git_ok(d, &["add", "sub/c.txt"]);
            }),
            false,
            Ends::Applied,
        ),
        (
            "the same change already staged",
            b(|d| stashed(d, &staged_edit, false)),
            b(staged_edit),
            false,
            Ends::Applied,
        ),
        (
            "a staged change that does not apply to the index, merged without it",
            b(|d| {
                stashed(
                    d,
                    &|d| {
                        write(d, "a.txt", "ONE\ntwo\nthree\n");
                        git_ok(d, &["add", "a.txt"]);
                    },
                    false,
                )
            }),
            b(|d| {
                write(d, "a.txt", "one\ntwo\nTHREE\n");
                git_ok(d, &["add", "a.txt"]);
            }),
            false,
            Ends::NotYet,
        ),
        (
            "a local change in the way",
            b(|d| stashed(d, &|d| write(d, "a.txt", "stash\n"), false)),
            b(|d| write(d, "a.txt", "local\n")),
            false,
            Ends::Refused,
        ),
        (
            "a staged change in the way",
            b(|d| stashed(d, &|d| write(d, "a.txt", "stash\n"), false)),
            b(|d| {
                write(d, "a.txt", "staged\n");
                git_ok(d, &["add", "a.txt"]);
            }),
            false,
            Ends::Applied,
        ),
        (
            "an untracked file in the way of a new tracked file",
            b(|d| {
                stashed(
                    d,
                    &|d| {
                        write(d, "n.txt", "new\n");
                        git_ok(d, &["add", "n.txt"]);
                    },
                    false,
                )
            }),
            b(|d| write(d, "n.txt", "mine\n")),
            false,
            Ends::Refused,
        ),
        (
            "an untracked file in the way of a stashed untracked one",
            b(|d| stashed(d, &|d| write(d, "u.txt", "stash\n"), true)),
            b(|d| write(d, "u.txt", "local\n")),
            false,
            Ends::Refused,
        ),
    ];
    // every case runs, and the failures are told together
    let mut failures: Vec<String> = Vec::new();
    for (label, before, after, drop, ends) in cases {
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let s = sides("stash_apply", &|d| {
                before(d);
                after(d);
            });
            let before = dump::dump(&s.native, &s.native_root);
            let expected =
                oracle(T0 + 700).apply_stash(&location(&s.command), &first(&s.command), drop, &Cancel::new());
            let engine = native_dated(T0 + 700);
            let actual = engine.apply_stash(&location(&s.native), &first(&s.native), drop, &Cancel::new());
            assert!(
                engine.cli_attempts().is_empty(),
                "{label}: a Git program was asked for: {:?}",
                engine.cli_attempts()
            );
            match (expected, actual, ends) {
                (Ok(e), Ok(a), Ends::Applied) => assert_eq!(a, e, "{label}: the result"),
                (Err(e), Err(a), Ends::Refused) => {
                    assert_eq!(format!("{a:#}"), with_a_way_out(&format!("{e:#}")), "{label}: the refusal")
                }
                (Err(e), Err(a), Ends::SaferRefusal) => {
                    assert_eq!(format!("{a:#}"), with_a_way_out(&format!("{e:#}")), "{label}: the refusal");
                    assert_eq!(dump::dump(&s.native, &s.native_root), before, "{label}: the engine changed something");
                    return;
                }
                (Ok(_), Err(a), Ends::NotYet) => {
                    let text = format!("{a:#}");
                    assert!(text.contains("can't apply this stash yet"), "{label}: {text}");
                    assert_eq!(dump::dump(&s.native, &s.native_root), before, "{label}: the engine changed something");
                    return;
                }
                (e, a, _) => panic!("{label}: Git gave {e:?}, the built-in engine {a:?}"),
            }
            same_state(&s, &format!("after applying a stash ({label})"));
        }));
        if let Err(payload) = run {
            let text = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            failures.push(format!("[{label}] {text}"));
        }
    }
    assert!(failures.is_empty(), "{} cases failed:\n{}", failures.len(), failures.join("\n=========\n"));
}

type Case = (&'static str, bool, Setup, Setup);

/// What a stash meets that conflicts: the changes stashed (with the untracked files or not), and what was committed since.
fn conflicting() -> Vec<Case> {
    let later = |d: &Path| {
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 400, &["commit", "-q", "-m", "later"]);
    };
    let edit = move |path: &'static str, text: &'static str| {
        b(move |d: &Path| {
            write(d, path, text);
            later(d);
        })
    };
    let staged = |d: &Path, path: &str, text: &str| {
        write(d, path, text);
        git_ok(d, &["add", path]);
    };
    vec![
        ("one line", false, b(|d| write(d, "a.txt", "one\nstash\nthree\n")), edit("a.txt", "one\nlater\nthree\n")),
        ("whole file", false, b(|d| write(d, "a.txt", "stash\n")), edit("a.txt", "later\n")),
        (
            "with a change, a new file and a deletion that merge",
            false,
            b(move |d| {
                write(d, "a.txt", "stash\n");
                write(d, "sub/c.txt", "see more\n");
                staged(d, "n/new.txt", "new\n");
                git_ok(d, &["rm", "-q", "sp ace/d e.txt"]);
            }),
            edit("a.txt", "later\n"),
        ),
        (
            "staged and changed again",
            false,
            b(move |d| {
                staged(d, "a.txt", "staged\ntwo\nthree\n");
                write(d, "a.txt", "stash\n");
                staged(d, "b.txt", "BEE\n");
            }),
            edit("sub/c.txt", "later\n"),
        ),
        (
            "staged elsewhere",
            false,
            b(move |d| {
                staged(d, "b.txt", "BEE\n");
                write(d, "a.txt", "stash\n");
            }),
            edit("a.txt", "later\n"),
        ),
        (
            "a staged change that does not apply",
            false,
            b(move |d| {
                staged(d, "b.txt", "BEE\n");
                write(d, "a.txt", "stash\n");
            }),
            b(move |d| {
                write(d, "a.txt", "later\n");
                write(d, "b.txt", "BEE\n");
                later(d);
            }),
        ),
        (
            "untracked files",
            true,
            b(|d| {
                write(d, "a.txt", "stash\n");
                write(d, "u.txt", "u\n");
                write(d, "dir/v.txt", "v\n");
            }),
            edit("a.txt", "later\n"),
        ),
        (
            "edited, deleted since",
            false,
            b(|d| write(d, "b.txt", "stash\n")),
            b(move |d| {
                std::fs::remove_file(d.join("b.txt")).unwrap();
                later(d);
            }),
        ),
        (
            "deleted, edited since",
            false,
            b(|d| std::fs::remove_file(d.join("b.txt")).unwrap()),
            edit("b.txt", "later\n"),
        ),
        ("added on both sides", false, b(move |d| staged(d, "n.txt", "stash\n")), edit("n.txt", "later\n")),
        (
            "two files, one in a folder with a space",
            false,
            b(|d| {
                write(d, "sp ace/d e.txt", "stash\n");
                write(d, "a.txt", "stash\n");
            }),
            b(move |d| {
                write(d, "sp ace/d e.txt", "later\n");
                write(d, "a.txt", "later\n");
                later(d);
            }),
        ),
        ("binary", false, b(|d| std::fs::write(d.join("b.txt"), b"s\0").unwrap()), edit("b.txt", "l\0")),
        (
            "line ends",
            false,
            b(|d| write(d, "a.txt", "one\r\nstash\r\nthree\r\n")),
            b(move |d| {
                write(d, ".gitattributes", "a.txt text eol=crlf\n");
                write(d, "a.txt", "one\r\nlater\r\nthree\r\n");
                later(d);
            }),
        ),
        (
            "an edit elsewhere that is not staged stays",
            false,
            b(|d| write(d, "a.txt", "stash\n")),
            b(move |d| {
                write(d, "a.txt", "later\n");
                later(d);
                write(d, "b.txt", "mine\n");
                write(d, "mine.txt", "mine\n");
            }),
        ),
        (
            "a change elsewhere that is staged stays",
            false,
            b(|d| write(d, "a.txt", "stash\n")),
            b(move |d| {
                write(d, "a.txt", "later\n");
                later(d);
                staged(d, "b.txt", "mine\n");
            }),
        ),
        (
            "with what is staged and not committed",
            false,
            b(|d| write(d, "a.txt", "stash\n")),
            b(move |d| staged(d, "a.txt", "mine\n")),
        ),
    ]
}

/// A stash that conflicts leaves what Git leaves: the markers and labels, the stages, what is staged besides, the untracked
/// files, `AUTO_MERGE` and no merge in progress. It stays in the list, also for a pop.
#[test]
fn a_stash_that_conflicts_is_laid_out_as_the_command_route_does() {
    let mut failures: Vec<String> = Vec::new();
    let mut count = 0;
    for style in ["", "diff3", "zdiff3"] {
        for drop in [false, true] {
            for (label, untracked, edit, since) in conflicting() {
                let case = format!("{label}, {style:?}, drop {drop}");
                count += 1;
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let s = sides("stash_apply_conflict", &|d| {
                        if !style.is_empty() {
                            git_ok(d, &["config", "merge.conflictStyle", style]);
                        }
                        stashed(d, &edit, untracked);
                        since(d);
                    });
                    let expected = oracle(T0 + 700)
                        .apply_stash(&location(&s.command), &first(&s.command), drop, &Cancel::new())
                        .expect("Git reports the conflict as a result");
                    assert_eq!(expected.has_conflicts(), label != "staged and changed again", "fixture");
                    let engine = native_dated(T0 + 700);
                    let actual = engine
                        .apply_stash(&location(&s.native), &first(&s.native), drop, &Cancel::new())
                        .unwrap_or_else(|error| panic!("{error:#}"));
                    assert_eq!(actual, expected);
                    same_state(&s, "after the conflict");
                    if expected.has_conflicts() {
                        assert!(!s.native.join(".git/MERGE_HEAD").exists());
                        assert_eq!(native().stashes(&location(&s.native)).unwrap().len(), 1, "the stash is kept");
                    }
                }));
                if let Err(payload) = run {
                    let text = payload.downcast_ref::<String>().cloned();
                    let text = text.or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()));
                    failures.push(format!("[{case}] {}", text.unwrap_or_default()));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{} of {count} failed:\n{}", failures.len(), failures.join("\n=========\n"));
}

/// With a conflict, too, an edit that is not saved is never written over, and what Git would do more is refused by name:
/// nothing changes and the stash is kept.
#[test]
fn a_stash_that_conflicts_and_cannot_be_applied_changes_nothing() {
    let cases: Vec<(&str, &str, Setup)> = vec![
        ("an edit of the file", "would be overwritten by merge", b(|d| write(d, "a.txt", "mine\n"))),
        (
            "an edit of another file of the stash",
            "would be overwritten by merge",
            b(|d| write(d, "sub/c.txt", "mine\n")),
        ),
        ("an untracked file in the way", "already exists", b(|d| write(d, "u.txt", "mine\n"))),
        ("marker size", "conflict-marker-size", b(|d| write(d, ".git/info/attributes", "* conflict-marker-size=9\n"))),
    ];
    for (label, said, more) in cases {
        for drop in [false, true] {
            let s = sides("stash_conflict_refused", &|d| {
                let edit = |d: &Path| {
                    write(d, "a.txt", "stash\n");
                    write(d, "sub/c.txt", "stash\n");
                    write(d, "u.txt", "u\n");
                };
                stashed(d, &edit, true);
                write(d, "a.txt", "later\n");
                git_dated_ok(d, T0 + 400, &["commit", "-q", "-am", "later"]);
                more(d);
            });
            let before = dump::dump(&s.native, &s.native_root);
            let engine = native_dated(T0 + 700);
            let error =
                engine.apply_stash(&location(&s.native), &first(&s.native), drop, &Cancel::new()).expect_err(label);
            let text = format!("{error:#}");
            assert!(text.contains(said), "{label}: {text}");
            assert_eq!(dump::dump(&s.native, &s.native_root), before, "{label}: something changed");
        }
    }
}

/// A pop (apply and drop) drops the stash only after the files are in place: a refusal keeps it.
#[test]
fn a_pop_that_is_refused_keeps_the_stash() {
    let s = sides("stash_pop_refused", &|d| {
        stashed(d, &|d| write(d, "a.txt", "stash\n"), false);
        write(d, "a.txt", "local\n");
    });
    let actual = native_dated(T0 + 700).apply_stash(&location(&s.native), &first(&s.native), true, &Cancel::new());
    assert!(actual.is_err());
    assert_eq!(native().stashes(&location(&s.native)).unwrap().len(), 1);
    assert_eq!(std::fs::read_to_string(s.native.join("a.txt")).unwrap(), "local\n");
}

#[test]
fn applying_a_stash_whose_list_changed_is_refused_with_nothing_touched() {
    let s = sides("stash_apply_stale", &|d| {
        stashed(d, &|d| write(d, "a.txt", "one\n"), false);
        stashed(d, &|d| write(d, "b.txt", "two\n"), false);
    });
    let entry = native().stashes(&location(&s.native)).unwrap().remove(1);
    for dir in [&s.command, &s.native] {
        git_ok(dir, &["stash", "drop", "--quiet", "stash@{0}"]);
    }
    // (no command of Git is told which list was shown)
    let actual = native_dated(T0 + 700).apply_stash(&location(&s.native), &entry, false, &Cancel::new()).unwrap_err();
    assert_eq!(format!("{actual:#}"), "The stash list changed. Try again.");
    same_state(&s, "after the refusal");
}

// ----------------------------------------------------------------------------------- take one side of a conflict

fn conflict(dir: &Path, ours: &dyn Fn(&Path), theirs: &dyn Fn(&Path)) {
    git_ok(dir, &["switch", "-q", "-c", "theirs"]);
    theirs(dir);
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + 60, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
    git_ok(dir, &["switch", "-q", "main"]);
    ours(dir);
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + 120, &["commit", "-q", "--allow-empty", "-m", "ours"]);
    let merged = git_dated_try(dir, T0 + 180, &["merge", "theirs"]);
    assert!(!merged.ok(), "the fixture must conflict: {}", merged.text());
}

#[test]
fn taking_a_side_of_a_conflict_matches_the_command_route() {
    let cases: Vec<(&str, Setup, Setup, Vec<&str>)> = vec![
        ("both modified", b(|d| write(d, "a.txt", "ours\n")), b(|d| write(d, "a.txt", "theirs\n")), vec!["a.txt"]),
        (
            "ours deleted, theirs modified",
            b(|d| std::fs::remove_file(d.join("b.txt")).unwrap()),
            b(|d| write(d, "b.txt", "theirs\n")),
            vec!["b.txt"],
        ),
        (
            "ours modified, theirs deleted",
            b(|d| write(d, "b.txt", "ours\n")),
            b(|d| std::fs::remove_file(d.join("b.txt")).unwrap()),
            vec!["b.txt"],
        ),
        ("both added", b(|d| write(d, "new.txt", "ours\n")), b(|d| write(d, "new.txt", "theirs\n")), vec!["new.txt"]),
        (
            "a path with spaces and two conflicts",
            b(|d| {
                write(d, "sp ace/d e.txt", "ours\n");
                write(d, "sub/c.txt", "ours\n");
            }),
            b(|d| {
                write(d, "sp ace/d e.txt", "theirs\n");
                write(d, "sub/c.txt", "theirs\n");
            }),
            vec!["sp ace/d e.txt", "sub/c.txt"],
        ),
    ];
    for (label, ours, theirs, paths) in cases {
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            let s = sides("conflict_side", &|d| conflict(d, &ours, &theirs));
            for path in &paths {
                let expected = oracle(T0 + 800).take_conflict_side(&location(&s.command), path, side, &Cancel::new());
                let actual =
                    native_dated(T0 + 800).take_conflict_side(&location(&s.native), path, side, &Cancel::new());
                match (expected, actual) {
                    (Ok(()), Ok(())) => {}
                    (Err(e), Err(a)) => assert_eq!(format!("{a:#}"), format!("{e:#}"), "{label} {side:?} {path}"),
                    (e, a) => {
                        panic!("{label} {side:?} {path}: Git gave {e:?}, the built-in engine {a:?}")
                    }
                }
                same_state(&s, &format!("after taking {side:?} of {path} ({label})"));
            }
        }
    }
}

#[test]
fn a_path_without_a_conflict_is_refused_and_nothing_changes() {
    let s = sides("conflict_none", &|d| conflict(d, &|d| write(d, "a.txt", "o\n"), &|d| write(d, "a.txt", "t\n")));
    let actual =
        native_dated(T0 + 800).take_conflict_side(&location(&s.native), "b.txt", ConflictSide::Ours, &Cancel::new());
    assert_eq!(format!("{:#}", actual.unwrap_err()), "b.txt has no conflict to resolve.");
    same_state(&s, "after the refusal");
}

/// A stop at each step: before the files nothing changed and the stash is kept; at the index the files are in place,
/// the message says so, and the stash is kept (even for a pop).
#[test]
fn a_stop_during_an_apply_leaves_what_it_says_and_keeps_the_stash() {
    for (step, files_in_place) in [
        ("stash-apply:checked", false),
        ("stash-apply:proved", false),
        ("stash-apply:files", false),
        ("stash-apply:auto-merge", true),
        ("stash-apply:index", true),
    ] {
        let s = sides("stash_apply_stop", &|d| stashed(d, &|d| write(d, "a.txt", "one\nTWO\nthree\n"), false));
        let before = dump::dump(&s.native, &s.native_root);
        sgd_core::native_write::set_failpoint(Some(Box::new(move |at| (at == step).then_some(false))));
        let result = native_dated(T0 + 700).apply_stash(&location(&s.native), &first(&s.native), true, &Cancel::new());
        sgd_core::native_write::set_failpoint(None);
        let error = result.expect_err(step);
        let text = format!("{error:#}");
        let now = std::fs::read_to_string(s.native.join("a.txt")).unwrap();
        if files_in_place {
            assert_eq!(now, "one\nTWO\nthree\n", "{step}: the files are in place: {text}");
            assert!(text.contains("stopped halfway") || text.contains("in the working folder"), "{step}: {text}");
        } else {
            assert_eq!(now, "one\ntwo\nthree\n", "{step}: {text}");
            assert_eq!(dump::dump(&s.native, &s.native_root), before, "{step}: something changed: {text}");
        }
        assert_eq!(native().stashes(&location(&s.native)).unwrap().len(), 1, "{step}: the stash was dropped");
    }
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
