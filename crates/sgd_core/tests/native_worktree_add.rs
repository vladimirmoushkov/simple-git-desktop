//! Worktrees without Git (`add`, `lock`, `unlock`, `move`) against Git as the oracle: two copies of one disposable
//! repository, the same calls in each, and after every call the whole Git folder compared (every file but the objects
//! and the hooks, the index and the reflogs normalised: times, device and inode numbers are masked) together with
//! the working folders' files.

#[path = "common/mod.rs"]
mod common;
#[path = "t5c_support/dump.rs"]
mod dump;
#[path = "native_local_writes/support.rs"]
mod support;

use dump::dump;
use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, GitError, Worktree, unsupported};
use std::path::{Path, PathBuf};
use support::*;

#[derive(Debug, PartialEq, Eq, Clone)]
enum Outcome {
    Done,
    Failed(i32, String),
    Refused(String),
    HookFailed,
}

struct Sides {
    _sb: Sandbox,
    git: PathBuf,
    native: PathBuf,
    git_root: PathBuf,
    native_root: PathBuf,
}

fn recipe(dir: &Path, origin: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    write(dir, "a.txt", "a\n");
    write(dir, "sub/deep/b.txt", "b\n");
    write(dir, "sp ace/ü.txt", "u\n");
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
    git_ok(dir, &["branch", "other"]);
    git_ok(dir, &["branch", "feature/x"]);
    git_ok(dir, &["remote", "add", "origin", &origin.display().to_string()]);
    git_try(dir, &["fetch", "-q", "origin"]);
}

fn sides(name: &str) -> Sides {
    let sb = Sandbox::new(name);
    // an origin both copies fetch from (the same objects, the same refs)
    let origin = sb.path("origin");
    std::fs::create_dir_all(&origin).unwrap();
    git_ok(&origin, &["init", "-q", "--initial-branch=main"]);
    git_ok(&origin, &["config", "user.name", COMMITTER.0]);
    git_ok(&origin, &["config", "user.email", COMMITTER.1]);
    write(&origin, "a.txt", "a\n");
    git_ok(&origin, &["add", "."]);
    git_dated_ok(&origin, T0, &["commit", "-q", "-m", "first"]);
    git_ok(&origin, &["branch", "release/1"]);
    git_ok(&origin, &["branch", "topic"]);
    let git_root = sb.path("git");
    let native_root = sb.path("native");
    let (git, native) = (git_root.join("repo"), native_root.join("repo"));
    recipe(&git, &origin);
    recipe(&native, &origin);
    Sides { _sb: sb, git, native, git_root, native_root }
}

// ---------------------------------------------------------------------------------------------------- dumping

#[derive(Debug, Clone)]
enum Call {
    /// An existing branch, in the folder.
    Existing {
        folder: String,
        branch: String,
    },
    /// A new branch from a start point.
    New {
        folder: String,
        branch: String,
        start: String,
    },
    Lock {
        folder: String,
        reason: Option<String>,
    },
    Unlock {
        folder: String,
    },
    Move {
        folder: String,
        to: String,
    },
}

fn strip_noise(stderr: &str) -> String {
    stderr
        .lines()
        .filter(|l| {
            !(l.starts_with("Preparing worktree")
                || l.starts_with("HEAD is now at")
                || l.starts_with("branch '")
                || l.starts_with("hint:")
                || l.starts_with("warning:"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn git_side(side: &Sides, call: &Call) -> Outcome {
    let path = |f: &str| side.git_root.join(f).display().to_string();
    let args: Vec<String> = match call {
        Call::Existing { folder, branch } => {
            vec!["worktree".into(), "add".into(), "--".into(), path(folder), branch.clone()]
        }
        Call::New { folder, branch, start } => {
            vec!["worktree".into(), "add".into(), "-b".into(), branch.clone(), "--".into(), path(folder), start.clone()]
        }
        Call::Lock { folder, reason: None } => vec!["worktree".into(), "lock".into(), "--".into(), path(folder)],
        Call::Lock { folder, reason: Some(r) } => {
            vec!["worktree".into(), "lock".into(), "--reason".into(), r.clone(), "--".into(), path(folder)]
        }
        Call::Unlock { folder } => vec!["worktree".into(), "unlock".into(), "--".into(), path(folder)],
        Call::Move { folder, to } => vec!["worktree".into(), "move".into(), "--".into(), path(folder), path(to)],
    };
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let before_branches = branches(&side.git);
    let out = git_try(&side.git, &refs);
    // Git leaves the new branch behind when the folder is refused; this code never makes it. Equalise.
    if !out.ok() {
        for stray in branches(&side.git).into_iter().filter(|b| !before_branches.contains(b)) {
            git_try(&side.git, &["branch", "-D", &stray]);
        }
    }
    if out.ok() {
        Outcome::Done
    } else {
        let text = dump::normalise(&strip_noise(&out.stderr), &side.git_root);
        Outcome::Failed(out.code, text.replace('\\', "/"))
    }
}

fn branches(repo: &Path) -> Vec<String> {
    git_ok(repo, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]).lines().map(str::to_string).collect()
}

fn worktree_named(git: &sgd_core::Git, location: &sgd_core::RepositoryLocation, path: &Path) -> Option<Worktree> {
    let wanted = comparable(path);
    git.worktrees(location).ok()?.into_iter().find(|w| comparable(&w.path) == wanted)
}

/// A folder as one text whatever the spelling of its parents (the test's paths may use 8.3 short names, the
/// recorded ones are long): the parent as the system resolves it, then the folder's own name.
fn comparable(path: &Path) -> String {
    let resolved = match (path.parent().and_then(|parent| parent.canonicalize().ok()), path.file_name()) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    };
    let text = resolved.display().to_string();
    text.strip_prefix(r"\\?\").unwrap_or(&text).replace('\\', "/").to_lowercase()
}

/// Git's answer to a lock, unlock or move of a folder that is no worktree, as the oracle's text reads after
/// normalisation.
fn missing(side: &Sides, folder: &Path) -> Outcome {
    let text = format!("fatal: '{}' is not a working tree", folder.display());
    Outcome::Failed(128, dump::normalise(&text, &side.native_root).replace('\\', "/"))
}

fn native_side(side: &Sides, call: &Call) -> Outcome {
    let git = native();
    let location = location(&side.native);
    let path = |f: &str| side.native_root.join(f);
    let result = match call {
        Call::Existing { folder, branch } => {
            git.add_worktree(&location, &path(folder), branch, None, None, &Cancel::new())
        }
        Call::New { folder, branch, start } => {
            git.add_worktree(&location, &path(folder), branch, Some(start), None, &Cancel::new())
        }
        Call::Lock { folder, reason } => {
            let wt = worktree_named(&git, &location, &path(folder));
            match wt {
                Some(wt) => git.lock_worktree(&location, &wt, reason.as_deref()),
                None => {
                    return missing(side, &path(folder));
                }
            }
        }
        Call::Unlock { folder } => match worktree_named(&git, &location, &path(folder)) {
            Some(wt) => git.unlock_worktree(&location, &wt),
            None => return missing(side, &path(folder)),
        },
        Call::Move { folder, to } => match worktree_named(&git, &location, &path(folder)) {
            Some(wt) => git.move_worktree(&location, &wt, &path(to)),
            None => return missing(side, &path(folder)),
        },
    };
    match result {
        Ok(()) => Outcome::Done,
        Err(error) => {
            if let Some(refusal) = unsupported(&error) {
                return Outcome::Refused(format!("{refusal:?}"));
            }
            if sgd_core::native_write::hook_failed(&error).is_some() {
                return Outcome::HookFailed;
            }
            match error.downcast_ref::<GitError>() {
                Some(e) => {
                    let text = dump::normalise(&strip_noise(&e.message), &side.native_root);
                    Outcome::Failed(e.exit_code, text.replace('\\', "/"))
                }
                None => panic!("an error that is neither Git's nor a refusal: {error:#}"),
            }
        }
    }
}

fn run(side: &Sides, calls: &[Call], label: &str, allow_refusal: bool) {
    for (step, call) in calls.iter().enumerate() {
        let expected = git_side(side, call);
        let actual = native_side(side, call);
        let context = format!("{label} step {step}: {call:?}");
        match (&expected, &actual) {
            (Outcome::Failed(code, _), Outcome::HookFailed) if *code != 128 && *code != 255 => {}
            (_, Outcome::Refused(_)) if allow_refusal => return,
            (_, Outcome::Refused(why)) => panic!("an unexpected refusal ({why}) of {context}"),
            _ => assert_eq!(actual, expected, "outcome of {context}"),
        }
        let (g, n) = (dump(&side.git, &side.git_root), dump(&side.native, &side.native_root));
        if g != n {
            let g_lines: Vec<&str> = g.lines().collect();
            let n_lines: Vec<&str> = n.lines().collect();
            let first = g_lines
                .iter()
                .zip(n_lines.iter())
                .position(|(a, b)| a != b)
                .unwrap_or(g_lines.len().min(n_lines.len()));
            let from = first.saturating_sub(3);
            panic!(
                "folders differ after {context}\n--- git (from line {from})\n{}\n--- native\n{}",
                g_lines[from..(first + 12).min(g_lines.len())].join("\n"),
                n_lines[from..(first + 12).min(n_lines.len())].join("\n")
            );
        }
    }
}

fn existing(folder: &str, branch: &str) -> Call {
    Call::Existing { folder: folder.into(), branch: branch.into() }
}
fn new(folder: &str, branch: &str, start: &str) -> Call {
    Call::New { folder: folder.into(), branch: branch.into(), start: start.into() }
}
fn lock(folder: &str, reason: Option<&str>) -> Call {
    Call::Lock { folder: folder.into(), reason: reason.map(Into::into) }
}
fn unlock(folder: &str) -> Call {
    Call::Unlock { folder: folder.into() }
}
fn relocate(folder: &str, to: &str) -> Call {
    Call::Move { folder: folder.into(), to: to.into() }
}

// ---------------------------------------------------------------------------------------------------- tests

#[test]
fn add_lock_unlock_and_move_match_git() {
    let s = sides("wt_basic");
    run(
        &s,
        &[
            existing("wts/one", "other"),
            existing("wts/two", "other"),
            existing("wts/three", "main"),
            new("wts/four", "nb", "main"),
            new("wts/five", "from-remote", "origin/topic"),
            new("wts/six", "nested/name", "HEAD"),
            new("wts/seven", "seven", "other"),
            new("wts/eight", "bad name", "main"),
            new("wts/nine", "nb", "main"),
            new("wts/ten", "ten", "no-such-start"),
            existing("wts/eleven", "no-such-branch"),
            existing("wts/one", "feature/x"),
            lock("wts/one", None),
            lock("wts/one", Some("because")),
            lock("wts/four", Some("multi word reason")),
            unlock("wts/five"),
            unlock("wts/one"),
            unlock("wts/one"),
            relocate("wts/one", "wts/moved"),
            relocate("wts/four", "wts/moved2"),
            relocate("wts/five", "wts/one"),
            relocate("wts/six", "wts"),
        ],
        "basic",
        false,
    );
}

#[test]
fn folder_names_of_every_kind_make_the_ids_git_makes() {
    let s = sides("wt_names");
    let folders = [
        "wts/with space",
        "wts/Ünïcode",
        "wts/日本語",
        "wts/a..b",
        "wts/.hidden",
        "wts/dir.lock",
        "wts/br@{x",
        "wts/[brk]",
        "wts/~tilde^",
        "wts/same",
        "other/same",
        "third/same",
        "wts/same1",
        "wts/UPPER",
        "wts/x.lock.lock",
    ];
    for (n, folder) in folders.iter().enumerate() {
        run(&s, &[new(folder, &format!("branch-{n}"), "main")], &format!("name {folder}"), false);
    }
}

#[test]
fn a_folder_that_exists_is_used_only_when_it_is_empty() {
    let s = sides("wt_existing");
    for root in [&s.git_root, &s.native_root] {
        std::fs::create_dir_all(root.join("empty")).unwrap();
        std::fs::create_dir_all(root.join("full")).unwrap();
        std::fs::write(root.join("full").join("f.txt"), "x").unwrap();
        std::fs::write(root.join("afile"), "x").unwrap();
    }
    run(
        &s,
        &[
            new("empty", "e1", "main"),
            new("full", "e2", "main"),
            new("afile", "e3", "main"),
            new("afile/inside", "e4", "main"),
            existing("full", "other"),
            new("repo", "e5", "main"),
            new("repo/inside", "e6", "main"),
        ],
        "existing folders",
        false,
    );
}

#[test]
fn registered_but_missing_and_locked_worktrees_are_refused_as_git_refuses() {
    let s = sides("wt_missing");
    run(
        &s,
        &[new("wts/gone", "g1", "main"), new("wts/gone2", "g2", "main"), lock("wts/gone2", Some("keep"))],
        "setup",
        false,
    );
    for root in [&s.git_root, &s.native_root] {
        std::fs::remove_dir_all(root.join("wts").join("gone")).unwrap();
        std::fs::remove_dir_all(root.join("wts").join("gone2")).unwrap();
    }
    run(
        &s,
        &[
            new("wts/gone", "g3", "main"),
            new("wts/gone2", "g4", "main"),
            existing("wts/gone", "g1"),
            existing("wts/fresh", "g1"),
            existing("wts/fresh", "g2"),
        ],
        "missing",
        false,
    );
}

#[test]
fn generated_sequences_of_calls_leave_the_same_git_folder() {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    let folders = ["wts/a", "wts/b c", "wts/ü", "wts/d.lock", "x/y/z", "wts/a", "e"];
    let existing_branches = ["main", "other", "feature/x", "nb1", "nb2", "origin-less"];
    let starts = ["main", "other", "HEAD", "origin/topic", "origin/release/1", "feature/x", "nope"];
    let new_branches = ["nb1", "nb2", "nb3", "q/r", "bad name", "main"];
    for round in 0..14 {
        let s = sides(&format!("wt_seq{round}"));
        let mut calls = Vec::new();
        for _ in 0..(3 + next(5)) {
            let folder = folders[next(folders.len())];
            calls.push(match next(7) {
                0 => existing(folder, existing_branches[next(existing_branches.len())]),
                1..=3 => new(folder, new_branches[next(new_branches.len())], starts[next(starts.len())]),
                4 => lock(folder, if next(2) == 0 { None } else { Some("why") }),
                5 => unlock(folder),
                _ => relocate(folder, folders[next(folders.len())]),
            });
        }
        run(&s, &calls, &format!("sequence {round}"), false);
    }
}

#[test]
fn what_it_cannot_reproduce_is_refused_before_anything_is_made() {
    let s = sides("wt_refused");
    for side in [&s.git, &s.native] {
        write(side, ".gitattributes", "*.big filter=own diff=lfs merge=lfs -text\n");
        write(side, "a.big", "x\n");
        git_ok(side, &["add", "."]);
        git_dated_ok(side, T0 + 60, &["commit", "-q", "-m", "second"]);
        git_ok(side, &["branch", "withfilter"]);
        git_ok(side, &["reset", "-q", "--hard", "HEAD~1"]);
    }
    let before = dump(&s.native, &s.native_root);
    let call = new("wts/lfs", "lfsb", "withfilter");
    let outcome = native_side(&s, &call);
    assert!(matches!(outcome, Outcome::Refused(_)), "{outcome:?}");
    assert_eq!(before, dump(&s.native, &s.native_root), "a refusal changed something");
    assert!(!s.native_root.join("wts").join("lfs").exists());
    // the same for a settings refusal
    git_ok(&s.native, &["config", "worktree.useRelativePaths", "true"]);
    let outcome = native_side(&s, &new("wts/sparse", "sp", "main"));
    assert!(matches!(outcome, Outcome::Refused(_)), "{outcome:?}");
    assert!(!s.native_root.join("wts").join("sparse").exists());
    assert!(!branches(&s.native).contains(&"sp".to_string()));
}

/// A branch name Git refuses says so in its own words, with the hints of Git 2.56 (`git help check-ref-format`, and
/// `git config set advice.refSyntax false` only while the advice is not set), and nothing is made.
#[test]
fn a_branch_name_that_is_not_valid_is_refused_in_the_words_of_git_2_56() {
    common::require_git_at_least(2, 56);
    for (label, setting) in [("unset", None), ("false", Some("false")), ("true", Some("true"))] {
        let s = sides(&format!("wt_refsyntax_{label}"));
        if let Some(value) = setting {
            for side in [&s.git, &s.native] {
                git_ok(side, &["config", "advice.refSyntax", value]);
            }
        }
        let git = git_try(
            &s.git,
            &["worktree", "add", "-b", "bad..name", "--", &s.git_root.join("w").display().to_string(), "main"],
        );
        assert_eq!(git.code, 255, "{}", git.stderr);
        let wanted: Vec<&str> =
            git.stderr.lines().filter(|l| l.starts_with("fatal:") || l.starts_with("hint:")).collect();
        let error = native()
            .add_worktree(
                &location(&s.native),
                &s.native_root.join("w"),
                "bad..name",
                Some("main"),
                None,
                &Cancel::new(),
            )
            .unwrap_err();
        let e = error.downcast_ref::<GitError>().expect("Git's own error");
        assert_eq!(e.exit_code, 255);
        assert_eq!(e.message.lines().collect::<Vec<_>>(), wanted, "advice.refSyntax {label}");
        assert!(!s.native_root.join("w").exists());
    }
}

/// Git makes the worktree for a folder called `@` and then fails ("could not find created worktree"), so this code
/// refuses it before it makes anything. The app itself never lets the main worktree be locked: its own message.
#[test]
fn a_folder_called_at_is_refused_and_the_main_worktree_is_not_locked_from_the_app() {
    let s = sides("wt_at");
    let before = dump(&s.native, &s.native_root);
    let outcome = native_side(&s, &new("wts/@", "at", "main"));
    assert!(matches!(outcome, Outcome::Refused(_)), "{outcome:?}");
    assert_eq!(before, dump(&s.native, &s.native_root), "a refusal changed something");
    assert!(!branches(&s.native).contains(&"at".to_string()));
    for call in [lock("repo", None), unlock("repo"), relocate("repo", "wts/x")] {
        assert_eq!(native_side(&s, &call), Outcome::Failed(-1, "Choose a linked worktree.".to_string()));
    }
}

#[test]
fn post_checkout_runs_in_the_new_folder_and_a_failure_keeps_the_worktree() {
    let s = sides("wt_hook");
    let script = "#!/bin/sh\npwd > \"$(dirname \"$0\")/../hook-ran.txt\"\necho \"args: $@\" >> \"$(dirname \"$0\")/../hook-ran.txt\"\nenv | grep -c '^GIT_DIR=' >> \"$(dirname \"$0\")/../hook-ran.txt\"\nexit ${HOOK_EXIT:-0}\n";
    for side in [&s.git, &s.native] {
        let hooks = side.join(".git").join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        crate::common::write_hook(hooks.join("post-checkout"), script.replace("${HOOK_EXIT:-0}", "0")).unwrap();
    }
    run(&s, &[new("wts/hooked", "h1", "main")], "hook runs", false);
    for side in [&s.git, &s.native] {
        let ran = std::fs::read_to_string(side.join(".git").join("hook-ran.txt")).unwrap();
        let lines: Vec<&str> = ran.lines().collect();
        assert!(lines[0].ends_with("wts/hooked"), "{ran}");
        assert!(lines[1].starts_with("args: 0000000000000000000000000000000000000000 "), "{ran}");
        assert!(lines[1].ends_with(" 1"), "{ran}");
        assert_eq!(lines[2], "0", "GIT_DIR was set: {ran}");
    }
    for side in [&s.git, &s.native] {
        crate::common::write_hook(
            side.join(".git").join("hooks").join("post-checkout"),
            script.replace("${HOOK_EXIT:-0}", "3"),
        )
        .unwrap();
    }
    run(&s, &[new("wts/hooked2", "h2", "main")], "hook fails", false);
    assert!(s.native_root.join("wts").join("hooked2").join("a.txt").exists());
}

#[test]
fn a_failure_in_the_middle_removes_exactly_what_the_call_made() {
    let s = sides("wt_undo");
    // a file where the admin folder's name must go makes the second step fail after the branch exists
    let worktrees = s.native.join(".git").join("worktrees");
    std::fs::create_dir_all(&worktrees).unwrap();
    // `worktrees/blocked` is a file, not a folder: the id is taken and cannot be made a folder, so the loop cannot
    // pick it, and the call still succeeds with the next number
    std::fs::write(worktrees.join("blocked"), "x").unwrap();
    let before = dump(&s.native, &s.native_root);
    let outcome = native_side(&s, &new("wts/blocked", "u1", "main"));
    assert_eq!(outcome, Outcome::Done, "{outcome:?}");
    let _ = before;
    // an unwritable target: the folder's parent is a file
    std::fs::write(s.native_root.join("notafolder"), "x").unwrap();
    let before = dump(&s.native, &s.native_root);
    let outcome = native_side(&s, &new("notafolder/inside", "u2", "main"));
    assert!(matches!(outcome, Outcome::Failed(..)), "{outcome:?}");
    assert_eq!(before, dump(&s.native, &s.native_root), "the failed call left something behind");
    assert!(!branches(&s.native).contains(&"u2".to_string()));
}

// ------------------------------------------------------------------------------ the review of T5c (F1 to F8)

/// What a failpoint hook does at a named step of the build: it can break the step (`Some(false)`), and it runs code of
/// the test (another program at work) before that.
fn fail_at(step: &'static str, before: impl Fn() + 'static) {
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
        if name == step {
            before();
            Some(false)
        } else {
            None
        }
    })));
}

/// The admin folder the one worktree being made has: the only entry of `.git/worktrees` that is new.
fn admin_folders(repo: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(repo.join(".git").join("worktrees"))
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default()
}

/// F1: a failed add removes the parent folders it made only while they are empty. Another program's files in them
/// stay (Git removes the worktree's own folder only), and an empty parent goes.
#[test]
fn f1_a_failed_add_leaves_files_that_another_program_put_in_the_folders_it_made() {
    let s = sides("wt_f1");
    let sibling = s.native_root.join("fresh").join("sibling").join("keep.txt");
    let hook_sibling = sibling.clone();
    fail_at("add:checkout", move || {
        std::fs::create_dir_all(hook_sibling.parent().unwrap()).unwrap();
        std::fs::write(&hook_sibling, "theirs").unwrap();
    });
    let outcome = native_side(&s, &new("fresh/wt", "f1", "main"));
    sgd_core::native_write::set_failpoint(None);
    assert!(matches!(outcome, Outcome::Failed(..)), "{outcome:?}");
    assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "theirs", "another program's file was deleted");
    assert!(!s.native_root.join("fresh").join("wt").exists(), "the worktree's own folder is still there");
    assert!(admin_folders(&s.native).is_empty());
    assert!(!branches(&s.native).contains(&"f1".to_string()));

    // with nothing of anybody else's in it, the parent goes too
    fail_at("add:checkout", || {});
    let outcome = native_side(&s, &new("lonely/wt", "f1b", "main"));
    sgd_core::native_write::set_failpoint(None);
    assert!(matches!(outcome, Outcome::Failed(..)), "{outcome:?}");
    assert!(!s.native_root.join("lonely").exists(), "an empty parent folder was left behind");
}

/// F2: the settings a branch of that name had before come back as they were when the add fails.
#[test]
fn f2_a_failed_add_keeps_the_settings_the_branch_had_before() {
    let s = sides("wt_f2");
    let config = s.native.join(".git").join("config");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("[branch \"x\"]\n\tdescription = keep me\n");
    std::fs::write(&config, &text).unwrap();
    fail_at("add:checkout", || {});
    let outcome = native_side(&s, &new("wts/x", "x", "origin/topic"));
    sgd_core::native_write::set_failpoint(None);
    assert!(matches!(outcome, Outcome::Failed(..)), "{outcome:?}");
    assert_eq!(std::fs::read_to_string(&config).unwrap(), text, "the config is not what it was");
    assert!(!branches(&s.native).contains(&"x".to_string()));
    assert!(!config.with_file_name("config.lock").exists());
}

/// N4 of the recheck: another program changes the branch's own section between our settings and our undo. Only what we
/// added goes (F2a: a key added to the section; F2b: a key the section had; F2d: one of our values changed; F2e: a
/// section from before, with its old value, and another change elsewhere).
#[test]
fn n4_an_undo_after_another_program_changed_the_branchs_own_section_takes_out_only_our_settings() {
    type Edit = fn(&str) -> String;
    let cases: [(&str, &str, Edit, &str); 5] = [
        // (name, text before, what the other program does, what must be left)
        (
            "F2a",
            "",
            |t| t.replace("\tmerge = refs/heads/topic\n", "\tmerge = refs/heads/topic\n\tdescription = theirs\n"),
            "[branch \"x\"]\n\tdescription = theirs\n",
        ),
        (
            "F2b",
            "[branch \"x\"]\n\tdescription = keep me\n",
            |t| t.replace("keep me", "changed by them"),
            "[branch \"x\"]\n\tdescription = changed by them\n",
        ),
        ("F2d", "", |t| t.replace("remote = origin", "remote = upstream"), "[branch \"x\"]\n\tremote = upstream\n"),
        // (Git takes an address there too)
        (
            "F2d address",
            "",
            |t| t.replace("remote = origin", "remote = https://user:secret@example.com/r.git"),
            "[branch \"x\"]\n\tremote = https://user:secret@example.com/r.git\n",
        ),
        (
            "F2e",
            "[branch \"x\"]\n\tremote = old\n",
            |t| format!("{t}[extra]\n\tfrom = them\n"),
            "[branch \"x\"]\n\tremote = old\n[extra]\n\tfrom = them\n",
        ),
    ];
    for (name, before, other, left) in cases {
        let s = sides(&format!("wt_n4_{name}"));
        let config = s.native.join(".git").join("config");
        let base = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, format!("{base}{before}")).unwrap();
        let start = std::fs::read_to_string(&config).unwrap();
        let path = config.clone();
        fail_at("add:checkout", move || {
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, other(&text)).unwrap();
        });
        let outcome = native_side(&s, &new("wts/x", "x", "origin/topic"));
        sgd_core::native_write::set_failpoint(None);
        let Outcome::Failed(_, message) = &outcome else { panic!("{name}: {outcome:?}") };
        let now = std::fs::read_to_string(&config).unwrap();
        let expected = match name {
            "F2a" | "F2d" => format!("{base}{left}"),
            "F2b" => format!("{base}{left}"),
            _ => format!("{base}{left}"),
        };
        assert_eq!(now, expected, "{name}: the configuration after the undo (it started as {start:?})");
        if name == "F2d" {
            assert!(message.contains("branch.x.remote = upstream"), "{name}: the kept value is not named: {message}");
        }
        if name == "F2d address" {
            assert!(message.contains("branch.x.remote"), "{name}: the kept setting is not named: {message}");
            assert!(!message.contains("secret") && !message.contains("example.com"), "{message}");
        }
    }
}

/// F3: the folder of a registered worktree that is missing (locked or not) is not a place to move to.
#[test]
fn f3_a_worktree_is_not_moved_onto_the_folder_of_a_missing_registered_one() {
    let s = sides("wt_f3");
    run(
        &s,
        &[
            new("wts/gone", "g1", "main"),
            new("wts/gone2", "g2", "main"),
            lock("wts/gone2", Some("keep")),
            new("wts/mover", "m1", "main"),
        ],
        "setup",
        false,
    );
    for root in [&s.git_root, &s.native_root] {
        std::fs::remove_dir_all(root.join("wts").join("gone")).unwrap();
        std::fs::remove_dir_all(root.join("wts").join("gone2")).unwrap();
    }
    run(
        &s,
        &[relocate("wts/mover", "wts/gone"), relocate("wts/mover", "wts/gone2"), relocate("wts/mover", "wts/free")],
        "move onto missing ones",
        false,
    );
}

/// Moves `wts/one` to `to` and dies between the folder and the registration.
fn die_while_moving(s: &Sides, to: &str) {
    set_failpoint(Some(Box::new(|name| (name == "close:gitdir").then_some(true))));
    let call = relocate("wts/one", to);
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| native_side(s, &call)));
    set_failpoint(None);
    assert!(ended.is_err(), "it did not stop: {ended:?}");
    // (what the write was at: nobody reads a file of this name)
    for admin in admin_folders(&s.native) {
        for file in std::fs::read_dir(admin).unwrap().flatten() {
            if file.file_name().to_string_lossy().starts_with("gitdir.sgd-") {
                std::fs::remove_file(file.path()).unwrap();
            }
        }
    }
}

/// A move that died after it moved the folder: the same move again, or one to the folder where it is now, writes the
/// registration as `git worktree repair` does, and nothing else.
#[test]
fn a_move_that_was_stopped_halfway_is_finished_by_the_next_one() {
    for (label, to, again) in
        [("a new name", "wts/two", "wts/two"), ("into a folder", "wts", "wts/one"), ("its parent", "deep/one", "deep")]
    {
        // (into `wts` under its own name it does not move at all: the folder starts elsewhere)
        let start = if label == "into a folder" { "first/one" } else { "wts/one" };
        let s = sides("wt_stopped_move");
        run(&s, &[new(start, "one", "main"), new("wts/other", "other-one", "main")], "setup", false);
        let now = if label == "into a folder" { "wts/one" } else { to };
        for root in [&s.git_root, &s.native_root] {
            std::fs::create_dir_all(root.join("deep")).unwrap();
            write(&root.join(start), "a.txt", "staged\n");
            git_ok(&root.join(start), &["add", "a.txt"]);
        }
        if start == "wts/one" {
            die_while_moving(&s, to);
        } else {
            std::fs::rename(s.native_root.join(start), s.native_root.join(now)).unwrap();
        }
        std::fs::rename(s.git_root.join(start), s.git_root.join(now)).unwrap();
        assert_eq!(dump(&s.native, &s.native_root), dump(&s.git, &s.git_root), "{label}: the state in between");
        git_ok(&s.git, &["worktree", "repair", s.git_root.join(now).to_str().unwrap()]);
        assert_eq!(native_side(&s, &relocate(start, again)), Outcome::Done, "{label}");
        assert_eq!(dump(&s.native, &s.native_root), dump(&s.git, &s.git_root), "{label}: not as repaired");
        let status = git_ok(&s.native_root.join(now), &["status", "--porcelain"]);
        assert_eq!(status, "M  a.txt\n", "{label}: what was staged");
        // and it is a worktree like any other
        run(&s, &[relocate(now, "wts/three"), lock("wts/three", None)], label, false);
    }
}

/// A registration that cannot be written: the folder goes back to its place. When that fails too, the error says where it
/// is, and the same move again finishes it.
#[test]
fn a_move_that_cannot_be_registered_goes_back_or_says_where_the_folder_is() {
    for goes_back in [true, false] {
        let s = sides("wt_unregistered_move");
        run(&s, &[new("wts/one", "one", "main")], "setup", false);
        write(&s.native_root.join("wts/one"), "a.txt", "mine\n");
        let before = dump(&s.native, &s.native_root);
        let fails = move |step: &str| step == "close:gitdir" || step == "worktree-move:back" && !goes_back;
        set_failpoint(Some(Box::new(move |step| fails(step).then_some(false))));
        let git = native();
        let worktree = worktree_named(&git, &location(&s.native), &s.native_root.join("wts/one")).unwrap();
        let moved = git.move_worktree(&location(&s.native), &worktree, &s.native_root.join("wts/two"));
        set_failpoint(None);
        let error = moved.expect_err("it was not registered");
        let is_partial = sgd_core::native_write::partial_write(&error).is_some();
        assert_eq!(is_partial, !goes_back, "{error:#}");
        if goes_back {
            assert_eq!(dump(&s.native, &s.native_root), before, "{error:#}");
            continue;
        }
        let said = format!("{error:#}").replace('\\', "/");
        for part in ["The folder is now at '", "/wts/two'", "could not be moved back", "again finishes it"] {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert_eq!(std::fs::read_to_string(s.native_root.join("wts/two/a.txt")).unwrap(), "mine\n");
        assert_eq!(native_side(&s, &relocate("wts/one", "wts/two")), Outcome::Done);
        let status = git_ok(&s.native_root.join("wts/two"), &["status", "--porcelain"]);
        assert_eq!(status, " M a.txt\n");
        assert!(!git_ok(&s.native, &["worktree", "list", "--porcelain"]).contains("prunable"));
    }
}

/// Only the folder of this very worktree is taken, only when it is gone from its place, and with the checks of a move.
#[test]
fn a_moved_folder_that_is_not_proved_or_not_free_is_refused_with_nothing_changed() {
    let moved = |root: &Path| std::fs::rename(root.join("wts/one"), root.join("wts/two")).unwrap();
    type Change<'a> = &'a dyn Fn(&Path);
    let not_there = "choose the folder where it is now";
    let cases: [(&str, Change, &str, &str); 9] = [
        ("nothing at the target", &moved, "wts/none", not_there),
        (
            "a folder of somebody else",
            &|root| {
                moved(root);
                write(root, "wts/mine/file", "x");
            },
            "wts/mine",
            not_there,
        ),
        (
            "a file",
            &|root| {
                moved(root);
                write(root, "wts/file", "x");
            },
            "wts/file",
            "already exists",
        ),
        (
            "a locked worktree",
            &|root| {
                git_ok(
                    &root.join("repo"),
                    &["worktree", "lock", "--reason", "keep", root.join("wts/one").to_str().unwrap()],
                );
                moved(root);
            },
            "wts/two",
            "cannot move a locked working tree, lock reason: keep",
        ),
        (
            "it names another worktree",
            &|root| {
                moved(root);
                std::fs::copy(root.join("wts/other/.git"), root.join("wts/two/.git")).unwrap();
            },
            "wts/two",
            not_there,
        ),
        ("another worktree", &moved, "wts/other", not_there),
        (
            "it names it by a relative path",
            &|root| {
                moved(root);
                std::fs::write(root.join("wts/two/.git"), "gitdir: ../../repo/.git/worktrees/one\n").unwrap();
            },
            "wts/two",
            not_there,
        ),
        (
            "another worktree is registered there",
            &|root| {
                moved(root);
                let gitdir = |id: &str| root.join("repo/.git/worktrees").join(id).join("gitdir");
                let place = std::fs::read_to_string(gitdir("one")).unwrap().replace("wts/one", "wts/two");
                std::fs::write(gitdir("other"), place).unwrap();
            },
            "wts/two",
            "registered as the folder of another worktree, 'other'",
        ),
        (
            "a submodule was there",
            &|root| {
                moved(root);
                std::fs::create_dir_all(root.join("repo/.git/worktrees/one/modules/gone")).unwrap();
            },
            "wts/two",
            "containing submodules cannot be moved",
        ),
    ];
    for (label, change, to, says) in cases {
        let s = sides("wt_not_the_moved_one");
        run(&s, &[new("wts/one", "one", "main"), new("wts/other", "other-one", "main")], "setup", false);
        change(&s.native_root);
        let before = dump(&s.native, &s.native_root);
        let outcome = native_side(&s, &relocate("wts/one", to));
        assert!(
            matches!(&outcome, Outcome::Failed(128, said) | Outcome::Refused(said) if said.contains(says)),
            "{label}: {outcome:?}"
        );
        assert_eq!(dump(&s.native, &s.native_root), before, "{label}: something changed");
    }
    // a copy, with the worktree still at its place: an ordinary move into that folder, as with Git
    let s = sides("wt_not_the_moved_one");
    run(&s, &[new("wts/one", "one", "main")], "setup", false);
    for root in [&s.git_root, &s.native_root] {
        std::fs::create_dir_all(root.join("wts/copy")).unwrap();
        std::fs::copy(root.join("wts/one/.git"), root.join("wts/copy/.git")).unwrap();
    }
    run(&s, &[relocate("wts/one", "wts/copy")], "a copy", false);
    assert!(s.native_root.join("wts/copy/one/a.txt").exists());
}

/// F4: `<admin>/modules` is a refusal as for Git, and an index that cannot be read is not "no submodules".
#[test]
fn f4_a_worktree_with_a_modules_folder_or_an_unreadable_index_is_not_moved() {
    let s = sides("wt_f4");
    run(&s, &[new("wts/sub", "s1", "main"), new("wts/plain", "s2", "main")], "setup", false);
    for root in [&s.git, &s.native] {
        let admin = root.join(".git").join("worktrees").join("sub");
        std::fs::create_dir_all(admin.join("modules").join("deinitialised")).unwrap();
    }
    run(&s, &[relocate("wts/sub", "wts/sub-moved"), relocate("wts/plain", "wts/plain-moved")], "modules", false);

    // an index of a kind this engine cannot read (not an index at all): refused, nothing moved
    let admin = s.native.join(".git").join("worktrees").join("plain");
    std::fs::write(admin.join("index"), b"not an index").unwrap();
    let outcome = native_side(&s, &relocate("wts/plain-moved", "wts/again"));
    assert!(matches!(outcome, Outcome::Refused(_)), "{outcome:?}");
    assert!(s.native_root.join("wts").join("plain-moved").exists());
    assert!(!s.native_root.join("wts").join("again").exists());
}

/// F5: the new worktree's index is written under an `index.lock` of ours and moved into place whole: while it is
/// written, the lock is there and `index` is not.
#[test]
fn f5_the_index_of_the_new_worktree_is_written_under_its_own_lock() {
    let s = sides("wt_f5");
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(bool, bool)>::new()));
    let sink = seen.clone();
    let root = s.native.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
        if name == "add:index" {
            for admin in admin_folders(&root) {
                sink.borrow_mut().push((admin.join("index.lock").exists(), admin.join("index").exists()));
            }
        }
        None
    })));
    let outcome = native_side(&s, &new("wts/five", "f5", "main"));
    sgd_core::native_write::set_failpoint(None);
    assert_eq!(outcome, Outcome::Done);
    assert_eq!(*seen.borrow(), vec![(true, false)], "the lock is ours and the index is not written in place");
    let admin = admin_folders(&s.native).remove(0);
    assert!(admin.join("index").exists());
    assert!(!admin.join("index.lock").exists());
}

/// F5: when the add fails after the index was written into the locked copy, nothing of it is left.
#[test]
fn f5_a_failed_add_leaves_no_index_lock_and_no_half_written_index() {
    let s = sides("wt_f5b");
    fail_at("add:index", || {});
    let before = dump(&s.native, &s.native_root);
    let outcome = native_side(&s, &new("wts/five", "f5b", "main"));
    sgd_core::native_write::set_failpoint(None);
    assert!(matches!(outcome, Outcome::Failed(..)), "{outcome:?}");
    assert_eq!(before, dump(&s.native, &s.native_root), "the failed call left something behind");
}

/// F7: a folder name that ends in a dot or a space is refused before anything is made (Windows takes the dot or the
/// space off, so the folder would not be the one asked for; Git fails after it made the branch).
#[cfg(windows)]
#[test]
fn f7_a_folder_name_ending_in_a_dot_or_a_space_is_refused_before_anything_is_made() {
    let s = sides("wt_f7");
    let before = dump(&s.native, &s.native_root);
    for folder in ["wts/foo.", "wts/bar ", "wts/baz. ", "dots./inside"] {
        let outcome = native_side(&s, &new(folder, "f7", "main"));
        match &outcome {
            Outcome::Failed(128, text) => assert!(text.contains("Invalid argument"), "{folder}: {text}"),
            other => panic!("{folder}: {other:?}"),
        }
        assert_eq!(before, dump(&s.native, &s.native_root), "{folder}: something was made");
        assert!(!branches(&s.native).contains(&"f7".to_string()), "{folder}");
    }
}

/// F8: while the worktree is made, its admin folder holds Git's `locked` file ("initializing"), so that a
/// `git worktree prune` cannot take the half-made entry; it is gone when the add is done.
#[test]
fn f8_the_worktree_is_marked_as_initializing_while_it_is_made() {
    let s = sides("wt_f8");
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let sink = seen.clone();
    let root = s.native.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
        if name == "add:checkout" || name == "add:index" {
            for admin in admin_folders(&root) {
                sink.borrow_mut().push(std::fs::read_to_string(admin.join("locked")).unwrap_or_default());
            }
        }
        None
    })));
    let outcome = native_side(&s, &new("wts/eight", "f8", "main"));
    sgd_core::native_write::set_failpoint(None);
    assert_eq!(outcome, Outcome::Done);
    assert_eq!(*seen.borrow(), vec!["initializing\n".to_string(), "initializing\n".to_string()]);
    assert!(admin_folders(&s.native).iter().all(|admin| !admin.join("locked").exists()));
}

/// The files of a new worktree are converted by the attribute files of their own folders, as Git converts them: this
/// is the lookup (libgit2's `collect_attr_files`, which the app's libgit2 patch speeds up) of a checkout, compared
/// byte for byte (a nested `.gitattributes` with `eol=crlf`, one that turns the conversion off again below it, a
/// root rule, and `info/attributes`).
#[test]
fn the_attribute_files_of_every_folder_convert_the_files_of_a_new_worktree_as_git_converts_them() {
    let s = sides("wt_attributes");
    for repo in [&s.git, &s.native] {
        write(repo, ".gitattributes", "*.cfg text eol=lf\n");
        write(repo, "sub/.gitattributes", "*.txt text eol=crlf\n");
        write(repo, "sub/deep/.gitattributes", "b.txt -text\n");
        write(repo, "sub/deep/c.txt", "c\nc\n");
        write(repo, "sub/deep/x.cfg", "x\nx\n");
        write(repo, "sub/d.txt", "d\nd\n");
        write(repo, "other/e.txt", "e\ne\n");
        git_ok(repo, &["add", "."]);
        git_dated_ok(repo, T0, &["commit", "-q", "-m", "attributes"]);
        write(repo, ".git/info/attributes", "other/*.txt text eol=crlf\n");
    }
    run(&s, &[new("wts/attrs", "attrs", "main"), new("deep/er/still/attrs2", "attrs2", "main")], "attributes", false);
    // the conversion happened (a worktree of the oracle has CRLF where the rules say so)
    let converted = std::fs::read(s.native_root.join("wts/attrs/sub/d.txt")).unwrap();
    assert_eq!(converted, b"d\r\nd\r\n");
    let kept = std::fs::read(s.native_root.join("deep/er/still/attrs2/sub/deep/b.txt")).unwrap();
    assert_eq!(kept, b"b\n");
}

/// L2 of the review of the guards: a panic inside the build (an injected "death" at a named step, which the app's guard
/// catches further up) leaves nothing half made: no admin folder with its "initializing" mark, no branch, no files.
#[test]
fn l2_a_panic_in_the_build_undoes_what_was_made_before_it_goes_on() {
    let s = sides("wt_l2");
    let before = dump(&s.native, &s.native_root);
    sgd_core::native_write::set_failpoint(Some(Box::new(|name| (name == "add:index").then_some(true))));
    let panicked =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| native_side(&s, &new("fresh/wt", "l2", "main"))));
    sgd_core::native_write::set_failpoint(None);
    assert!(panicked.is_err(), "the panic is not swallowed");
    assert!(admin_folders(&s.native).is_empty(), "the admin folder of the half-made worktree is still there");
    assert!(!branches(&s.native).contains(&"l2".to_string()));
    assert!(!s.native_root.join("fresh").exists(), "the files and their parent folder are still there");
    assert_eq!(before, dump(&s.native, &s.native_root));
}
