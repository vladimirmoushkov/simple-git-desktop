//! A commit with nothing staged, a stash, the staging of a folder and the guard of a switch ask the ignore rules of the status
//! the app shows, so a `!` line counts in all of them as it does for Git.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use std::path::Path;
use support::*;

const RULES: [&str; 7] = [
    "",
    "*.log\n!keep.log\n",
    "out/*\n!out/keep/\n",
    "out\n!out\n",
    "/out/\n!/out/\n",
    "out/keep\n!out/keep/\n",
    "out/**\n!out/keep/\n!out/keep/**\n",
];

fn new_files(d: &Path) {
    for name in ["out/keep/new.txt", "out/other/new.txt", "out/x.log", "keep.log", "deep/er/new.txt", "deep/er.txt"] {
        write(d, name, "new\n");
    }
}

fn with_rules(name: &str, rules: &str) -> (Sandbox, Pair) {
    let sb = Sandbox::new(name);
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "tracked/one.txt", "one\n");
        write(d, "gone.txt", "gone\n");
        write(d, ".gitignore", rules);
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 100, &["commit", "-q", "-m", "rules"]);
    });
    (sb, pair)
}

#[test]
fn a_commit_with_nothing_staged_lists_what_git_lists() {
    for rules in RULES {
        for (changed, new) in [(false, false), (false, true), (true, false), (true, true)] {
            let (_sb, pair) = with_rules("nothing_staged", rules);
            pair.both(|d| {
                if new {
                    new_files(d);
                    write(d, "tracked/new.txt", "new\n");
                }
                if changed {
                    write(d, "tracked/one.txt", "two and more\n");
                    std::fs::remove_file(d.join("gone.txt")).unwrap();
                }
            });
            let oracle = git_try(&pair.git, &["commit", "-m", "nothing"]);
            assert_eq!(oracle.code, 1, "{}", oracle.text());
            let git = native();
            let error =
                git.commit(&pair.location(), "nothing", None, None, &Cancel::new()).expect_err("nothing staged");
            let failed = error.downcast_ref::<sgd_core::GitError>().expect("a Git error");
            assert_eq!(failed.message.trim(), oracle.stdout.trim(), "{rules:?}, changed {changed}, new {new}");
            assert_eq!(failed.exit_code, 1);
            assert_eq!(git.cli_attempts(), Vec::<String>::new());
        }
    }
}

/// Every folder of the checkout, the empty ones too.
fn folders(d: &Path) -> Vec<String> {
    fn walk(top: &Path, at: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(at).unwrap().flatten() {
            if entry.file_name() != ".git" && entry.file_type().unwrap().is_dir() {
                found.push(entry.path().strip_prefix(top).unwrap().to_string_lossy().replace('\\', "/"));
                walk(top, &entry.path(), found);
            }
        }
    }
    let mut found = Vec::new();
    walk(d, d, &mut found);
    found.sort();
    found
}

#[test]
fn a_stash_leaves_the_folders_git_leaves() {
    // with the rules committed, and with rules that go into the stash themselves
    for rules in RULES {
        for committed in [true, false] {
            let (_sb, pair) = with_rules("stash_folders", if committed { rules } else { "" });
            pair.both(|d| {
                write(d, ".gitignore", rules);
                new_files(d);
                for empty in ["out/keep/empty/er", "out/empty", "empty/er"] {
                    std::fs::create_dir_all(d.join(empty)).unwrap();
                }
            });
            git_dated_ok(&pair.git, T0 + 200, &["stash", "push", "-q", "--include-untracked"]);
            let git = native_dated(T0 + 200);
            let made = git.stash(&pair.location(), None, true, &Cancel::new()).unwrap();
            assert!(made.created);
            let what = format!("{rules:?}, committed {committed}");
            assert_eq!(folders(&pair.native), folders(&pair.git), "{what}");
            let status = |d: &Path| git_ok(d, &["status", "--porcelain", "--untracked-files=all"]);
            assert_eq!(status(&pair.native), status(&pair.git), "{what}");
            assert_eq!(git.cli_attempts(), Vec::<String>::new());
        }
    }
}

#[test]
fn a_folder_that_is_staged_takes_the_files_git_takes() {
    for rules in RULES {
        for folder in ["out", "out/keep", "tracked", "deep"] {
            let (_sb, pair) = with_rules("staged_folder", rules);
            pair.both(|d| {
                for name in ["out/old.txt", "out/keep/old.txt", "out/turns", "out/inner/was.txt", "tracked/two.txt"] {
                    write(d, name, "old\n");
                }
                git_ok(d, &["add", "--force", "out", "tracked"]);
                git_dated_ok(d, T0 + 200, &["commit", "-q", "-m", "tracked below the rules"]);
                new_files(d);
                write(d, "out/old.txt", "changed\n");
                write(d, "tracked/one.txt", "changed\n");
                write(d, "tracked/new.txt", "new\n");
                std::fs::remove_file(d.join("tracked/two.txt")).unwrap();
                // a file becomes a folder, and a folder a file
                std::fs::remove_file(d.join("out/turns")).unwrap();
                write(d, "out/turns/inside.txt", "new\n");
                std::fs::remove_dir_all(d.join("out/inner")).unwrap();
                write(d, "out/inner", "new\n");
            });
            let oracle = git_try(&pair.git, &["add", "--", folder]);
            let git = native();
            let mut row = git.status(&pair.location()).unwrap().changes.remove(0);
            row.path = folder.to_string();
            let what = format!("{rules:?}, {folder}: {}", oracle.text());
            let result = git.stage(&pair.location(), &[row]);
            assert_eq!(result.is_ok(), oracle.ok(), "{what} {result:?}");
            let index = |d: &Path| git_ok(d, &["ls-files", "--stage"]);
            assert_eq!(index(&pair.native), index(&pair.git), "{what}");
            assert_eq!(git.cli_attempts(), Vec::<String>::new());
        }
    }
}

/// A switch that turns a folder into a file, or a file into a folder, is refused where a rule matches the name, and goes as
/// Git's where a `!` line takes the name out again.
#[test]
fn a_switch_that_turns_a_folder_into_a_file_asks_the_same_rules() {
    let mut went = 0;
    for rules in RULES {
        for back in [false, true] {
            let (_sb, pair) = with_rules("turns", rules);
            pair.both(|d| {
                write(d, "out/old.txt", "old\n");
                git_ok(d, &["add", "--force", "out"]);
                git_dated_ok(d, T0 + 200, &["commit", "-q", "-m", "a folder"]);
                git_ok(d, &["switch", "-q", "-c", "turned"]);
                std::fs::remove_dir_all(d.join("out")).unwrap();
                write(d, "out", "a file\n");
                git_ok(d, &["rm", "-r", "-q", "--cached", "out"]);
                git_ok(d, &["add", "--force", "out"]);
                git_dated_ok(d, T0 + 300, &["commit", "-q", "-m", "a file"]);
                if !back {
                    git_ok(d, &["switch", "-q", "main"]);
                }
            });
            let to = if back { "main" } else { "turned" };
            // (asked while the name is the one, and while it is the other)
            let matches = || git_try(&pair.git, &["check-ignore", "--quiet", "--no-index", "out"]).ok();
            let first = matches();
            git_ok(&pair.git, &["switch", "-q", to]);
            let matched = first || matches();
            let before = head_id(&pair.native);
            let done = native().switch(&pair.location(), to, None, &Cancel::new());
            let what = format!("{rules:?}, back {back}, matched {matched}: {done:?}");
            assert_eq!(done.is_err(), matched, "{what}");
            if done.is_ok() {
                went += 1;
                assert_eq!(head_id(&pair.native), head_id(&pair.git), "{what}");
                assert_eq!(read(&pair.native, "out"), read(&pair.git, "out"), "{what}");
                assert_eq!(folders(&pair.native), folders(&pair.git), "{what}");
            } else {
                assert_eq!(head_id(&pair.native), before, "{what}");
            }
        }
    }
    assert!(went > 0);
}
