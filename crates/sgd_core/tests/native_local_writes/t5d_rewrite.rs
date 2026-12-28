//! T5d item 1: undo the last commit and squash commits without a Git program, against the Git command line
//! version of the same two actions (`common/git_does.rs`).

use super::git_does::{Plain, Writes as _};
use super::support::*;
use sgd_core::native_write::{set_failpoint, squash_commits, undo_commit};
use sgd_core::{Cancel, Identity};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

/// The plain commands for the copy of Git, with the same dates the native engine gets.
fn oracle(time: i64) -> Plain {
    let mut variables = base_variables();
    variables.extend(dated(time));
    Plain::with(variables)
}

fn more_commits(d: &Path, count: usize) {
    for i in 0..count {
        write(d, &format!("f{i}.txt"), &format!("file {i}\n"));
        git_ok(d, &["add", &format!("f{i}.txt")]);
        git_dated_ok(d, T0 + 200 + 10 * i as i64, &["commit", "-q", "-m", &format!("commit {i}\n\nbody {i}")]);
    }
}

fn ids(d: &Path, range: &str) -> Vec<String> {
    git_ok(d, &["rev-list", "--reverse", range]).lines().map(str::to_string).collect()
}

fn install_hooks(d: &Path) {
    let folder = git_dir(d).join("hooks");
    std::fs::create_dir_all(&folder).unwrap();
    for name in ["reference-transaction", "post-index-change", "post-checkout", "post-rewrite"] {
        let body = format!(
            "#!/bin/sh\n{{\necho \"== {name} $*\"\nif [ {name} = reference-transaction ]; then while read -r line; do echo \"stdin: $line\"; done; fi\n}} >> .git/hooklog\n"
        );
        std::fs::write(folder.join(name), body).unwrap();
    }
}

fn hook_log(d: &Path) -> String {
    let log = hook_view(&read(&git_dir(d), "hooklog"));
    let mut lines: Vec<String> = log.lines().map(str::to_string).collect();
    // the order of post-index-change against the ref announcements is Git's own; what must match is what ran
    lines.sort();
    lines.join("\n")
}

fn orig_head(d: &Path) -> String {
    read(&git_dir(d), "ORIG_HEAD").trim().to_string()
}

fn no_residue(d: &Path) {
    let leftovers = lock_files(d);
    assert!(leftovers.is_empty(), "lock or temporary files left: {leftovers:?}");
}

struct Done {
    oracle: anyhow::Result<sgd_core::UndoCommitResult>,
    native: anyhow::Result<sgd_core::UndoCommitResult>,
}

fn undo_pair(pair: &Pair, branch: &str, time: i64) -> Done {
    let expected = head_id(&pair.git);
    let oracle_result = oracle(time).undo_commit_with_placement(&location(&pair.git), branch, &expected);
    let native_expected = head_id(&pair.native);
    let native_result = undo_commit(&native_dated(time), &pair.location(), branch, &native_expected, &Cancel::new());
    Done { oracle: oracle_result, native: native_result }
}

fn assert_equal_after(what: &str, pair: &Pair) {
    assert_same(what, pair);
    assert_eq!(orig_head(&pair.git), orig_head(&pair.native), "{what}: ORIG_HEAD");
    assert_eq!(hook_log(&pair.git), hook_log(&pair.native), "{what}: hooks");
    no_residue(&pair.native);
    assert!(git_try(&pair.native, &["fsck", "--no-dangling"]).ok(), "{what}: fsck");
}

fn assert_undo(what: &str, pair: &Pair, branch: &str, time: i64) {
    let done = undo_pair(pair, branch, time);
    let oracle = done.oracle.unwrap_or_else(|e| panic!("{what}: Git's undo failed: {e}"));
    let native = done.native.unwrap_or_else(|e| panic!("{what}: native undo failed: {e}"));
    assert_eq!(oracle, native, "{what}: the result");
    assert_equal_after(what, pair);
}

/// The first commit is packed at an older version, beside a reference whose name is not UTF-8: the branch must be gone after
/// the undo, not back at that version.
#[test]
fn undo_of_the_first_commit_removes_a_packed_branch_beside_a_name_that_is_not_utf8() {
    let sb = Sandbox::new("t5d_undo_packed_bytes");
    let pair = Pair::empty(&sb);
    pair.both(super::packed_bytes::first_commit_packed_and_amended);
    assert_undo("the first commit, packed", &pair, "main", T0 + 900);
    assert_eq!(branch_id(&pair.native, "main"), None);
    super::packed_bytes::assert_same_packed("the first commit, packed", &pair);
}

#[test]
fn undo_matches_git_with_a_clean_index() {
    let sb = Sandbox::new("t5d_undo_clean");
    let pair = Pair::new(&sb);
    pair.both(install_hooks);
    pair.both(|d| more_commits(d, 3));
    assert_undo("undo", &pair, "main", T0 + 900);
    // the commit's file is now untracked, and the index holds the parent's tree
    assert_eq!(git_ok(&pair.native, &["status", "--porcelain"]).trim(), "?? f2.txt");
}

#[test]
fn undo_keeps_what_is_already_staged() {
    let sb = Sandbox::new("t5d_undo_staged");
    let pair = Pair::new(&sb);
    pair.both(|d| more_commits(d, 2));
    pair.both(|d| {
        write(d, "staged.txt", "s\n");
        git_ok(d, &["add", "staged.txt"]);
        write(d, "f0.txt", "edited\n");
    });
    let done = undo_pair(&pair, "main", T0 + 900);
    let (oracle, native) = (done.oracle.unwrap(), done.native.unwrap());
    assert!(native.staged && oracle.staged, "an index that differs is kept");
    assert_equal_after("undo with staged changes", &pair);
}

#[test]
fn undo_with_unstaged_untracked_and_ignored_files_around() {
    let sb = Sandbox::new("t5d_undo_around");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, ".gitignore", "ign/\n*.log\n");
        git_ok(d, &["add", ".gitignore"]);
        git_dated_ok(d, T0 + 100, &["commit", "-q", "-m", "ignore"]);
        more_commits(d, 2);
        write(d, "f0.txt", "edited but not staged\n");
        write(d, "new.txt", "untracked\n");
        write(d, "ign/x", "ignored\n");
        write(d, "a.log", "ignored\n");
    });
    assert_undo("undo around", &pair, "main", T0 + 901);
}

#[test]
fn undo_a_root_commit_leaves_the_branch_unborn() {
    let sb = Sandbox::new("t5d_undo_root");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        install_hooks(d);
        write(d, "a.txt", "a\n");
        git_ok(d, &["add", "a.txt"]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "root"]);
    });
    assert_undo("undo root", &pair, "main", T0 + 5);
    assert_eq!(branch_id(&pair.native, "main"), None);
    assert_eq!(git_ok(&pair.native, &["status", "--porcelain"]).trim(), "?? a.txt");
    // the reflog line of an undo that leaves the branch unborn has no message, and Git writes no tab then
    let last = |d: &Path| read(&git_dir(d), "logs/HEAD").lines().last().unwrap_or("").to_string();
    assert!(!last(&pair.git).contains('\t'), "git: {:?}", last(&pair.git));
    assert!(!last(&pair.native).contains('\t'), "native: {:?}", last(&pair.native));
}

#[test]
fn undo_a_merge_commit_goes_to_the_first_parent() {
    let sb = Sandbox::new("t5d_undo_merge");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_dated_ok(d, T0 + 300, &["merge", "-q", "--no-ff", "-m", "merge other", "other"]);
    });
    assert_undo("undo merge", &pair, "main", T0 + 901);
}

#[test]
fn undo_with_an_intent_to_add_entry_matches_git() {
    let sb = Sandbox::new("t5d_undo_ita");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        more_commits(d, 1);
        write(d, "ita.txt", "i\n");
        git_ok(d, &["add", "-N", "ita.txt"]);
    });
    assert_undo("undo ita", &pair, "main", T0 + 902);
}

/// `git ls-files -v`: the marks a person has put on files (`S` skip-worktree, a small letter assume-unchanged).
fn marks(d: &Path) -> String {
    git_ok(d, &["ls-files", "-v"])
}

/// What the commit did not touch stays as it is: `git reset` keeps the marks of these files.
#[test]
fn undo_keeps_the_marks_of_files_the_commit_did_not_change() {
    for change in ["edit", "add", "delete"] {
        let sb = Sandbox::new("t5d_undo_marks");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            for name in ["changed.txt", "skipped.txt", "assumed.txt"] {
                write(d, name, name);
            }
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + 200, &["commit", "-q", "-m", "one"]);
            match change {
                "edit" => write(d, "changed.txt", "another text\n"),
                "add" => write(d, "new.txt", "new\n"),
                _ => std::fs::remove_file(d.join("changed.txt")).unwrap(),
            }
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + 210, &["commit", "-q", "-m", "two"]);
            git_ok(d, &["update-index", "--skip-worktree", "skipped.txt"]);
            git_ok(d, &["update-index", "--assume-unchanged", "assumed.txt"]);
        });
        assert_undo(change, &pair, "main", T0 + 900);
        assert_eq!(marks(&pair.native), "h assumed.txt\nH changed.txt\nS skipped.txt\n", "{change}");
        assert_eq!(marks(&pair.git), marks(&pair.native), "{change}");
    }
}

/// Git leaves a skip-worktree mark on a file the commit changed, and then no status shows what was undone. Here the mark goes.
#[test]
fn undo_shows_the_change_of_a_file_marked_skip_worktree() {
    let sb = Sandbox::new("t5d_undo_marked_change");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        write(d, "a.txt", "one\n");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 200, &["commit", "-q", "-m", "one"]);
        write(d, "a.txt", "two, longer\n");
        git_dated_ok(d, T0 + 210, &["commit", "-q", "-am", "two"]);
        git_ok(d, &["update-index", "--skip-worktree", "a.txt"]);
    });
    let done = undo_pair(&pair, "main", T0 + 900);
    done.oracle.unwrap();
    done.native.unwrap();
    let status = |d: &Path| git_ok(d, &["status", "--porcelain"]);
    assert_eq!((marks(&pair.git).as_str(), status(&pair.git).as_str()), ("S a.txt\n", ""), "Git");
    assert_eq!((marks(&pair.native).as_str(), status(&pair.native).as_str()), ("H a.txt\n", " M a.txt\n"), "ours");
}

/// The index remembers the sides of a conflict that was resolved (`git checkout -m` brings it back with them).
#[test]
fn undo_keeps_the_record_of_a_resolved_conflict() {
    let sb = Sandbox::new("t5d_undo_resolved");
    let pair = Pair::empty(&sb);
    let record = |d: &Path| git_ok(d, &["ls-files", "--resolve-undo"]);
    pair.both(|d| {
        let commit = |text: &str, at: i64| {
            write(d, "u.txt", text);
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + at, &["commit", "-q", "-m", text.trim()]);
        };
        write(d, "z.txt", "z\n");
        commit("base\n", 200);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        commit("side\n", 210);
        git_ok(d, &["switch", "-q", "main"]);
        commit("main\n", 220);
        assert!(!git_try(d, &["merge", "side"]).ok());
        commit("both\n", 230);
        write(d, "z.txt", "another z\n");
        git_dated_ok(d, T0 + 240, &["commit", "-q", "-am", "z"]);
        assert_eq!(record(d).lines().count(), 3, "the record must be there before the undo");
    });
    // (not the command line version of the app: its `read-tree --reset` drops the record, `git reset` keeps it)
    git_dated_ok(&pair.git, T0 + 900, &["reset", "-q", "HEAD~1"]);
    let tip = head_id(&pair.native);
    undo_commit(&native_dated(T0 + 900), &pair.location(), "main", &tip, &Cancel::new()).unwrap();
    assert_eq!(staged(&pair.git), staged(&pair.native));
    assert_eq!(record(&pair.native).lines().count(), 3);
    assert_eq!(record(&pair.git), record(&pair.native));
}

/// A file that became a folder, a folder that became a file, and (where a file can have one) a name that is not UTF-8.
#[test]
fn undo_of_files_and_folders_that_took_each_others_names() {
    let sb = Sandbox::new("t5d_undo_file_folder");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        #[cfg(target_os = "linux")]
        let odd = |text: &str| {
            use std::os::unix::ffi::OsStrExt;
            for name in [&b"caf\xe9.txt"[..], format!("{}\u{e9}", text.trim()).as_bytes()] {
                std::fs::write(d.join(std::ffi::OsStr::from_bytes(name)), text).unwrap();
            }
        };
        #[cfg(not(target_os = "linux"))]
        let odd = |_: &str| {};
        odd("one\n");
        write(d, "file", "a file\n");
        write(d, "folder/x/deep.txt", "deep\n");
        write(d, "folder/y.txt", "y\n");
        write(d, "folder.txt", "sorts between\n");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 200, &["commit", "-q", "-m", "one"]);
        std::fs::remove_file(d.join("file")).unwrap();
        std::fs::remove_dir_all(d.join("folder")).unwrap();
        write(d, "file/now/a/folder.txt", "f\n");
        write(d, "folder", "now a file\n");
        odd("two, longer\n");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 210, &["commit", "-q", "-m", "two"]);
    });
    assert_undo("names that changed their kind", &pair, "main", T0 + 900);
    assert_eq!(staged(&pair.git), staged(&pair.native));
}

#[test]
fn undo_with_an_unmerged_index_keeps_it() {
    let sb = Sandbox::new("t5d_undo_unmerged");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "u.txt", "base\n");
        git_ok(d, &["add", "u.txt"]);
        git_dated_ok(d, T0 + 130, &["commit", "-q", "-m", "u base"]);
        git_ok(d, &["switch", "-q", "-c", "other2"]);
        write(d, "u.txt", "other\n");
        git_dated_ok(d, T0 + 140, &["commit", "-q", "-am", "u other"]);
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "u.txt", "main\n");
        git_dated_ok(d, T0 + 150, &["commit", "-q", "-am", "u main"]);
        // an unmerged index without a merge in progress: what `git stash pop` leaves after a conflict
        let _ = git_try(d, &["merge", "other2"]);
        git_ok(d, &["merge", "--quit"]);
    });
    assert_undo("undo unmerged", &pair, "main", T0 + 903);
}

#[test]
fn undo_refuses_like_the_git_version() {
    let sb = Sandbox::new("t5d_undo_refuse");
    let pair = Pair::new(&sb);
    pair.both(|d| more_commits(d, 1));
    let stale = head_id(&pair.native);
    let before = snapshot(&pair.native);
    let native = native_dated(T0 + 910);
    let location = pair.location();
    // another branch
    assert!(undo_commit(&native, &location, "other", &stale, &Cancel::new()).is_err());
    // not the tip
    let parent = git_ok(&pair.native, &["rev-parse", "HEAD^"]).trim().to_string();
    assert!(undo_commit(&native, &location, "main", &parent, &Cancel::new()).is_err());
    // not an id
    assert!(undo_commit(&native, &location, "main", "main", &Cancel::new()).is_err());
    // an operation in progress
    for state in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"] {
        std::fs::write(git_dir(&pair.native).join(state), format!("{stale}\n")).unwrap();
        let error = undo_commit(&native, &location, "main", &stale, &Cancel::new()).unwrap_err();
        assert!(error.to_string().contains("operation in progress"), "{state}: {error}");
        std::fs::remove_file(git_dir(&pair.native).join(state)).unwrap();
    }
    std::fs::create_dir_all(git_dir(&pair.native).join("rebase-merge")).unwrap();
    assert!(undo_commit(&native, &location, "main", &stale, &Cancel::new()).is_err());
    std::fs::remove_dir_all(git_dir(&pair.native).join("rebase-merge")).unwrap();
    // a lock held by somebody else: nothing changes, their lock stays
    for lock in ["index.lock", "HEAD.lock"] {
        std::fs::write(git_dir(&pair.native).join(lock), "").unwrap();
        let error = undo_commit(&native, &location, "main", &stale, &Cancel::new()).unwrap_err();
        assert!(sgd_core::native_write::lock_held(&error).is_some(), "{lock}: {error}");
        assert!(git_dir(&pair.native).join(lock).exists());
        std::fs::remove_file(git_dir(&pair.native).join(lock)).unwrap();
    }
    assert_eq!(before, snapshot(&pair.native), "refusals change nothing");
    assert_eq!(orig_head(&pair.native), "");
}

#[test]
fn undo_stops_at_a_hook_that_refuses_and_changes_nothing_but_orig_head_like_git() {
    let sb = Sandbox::new("t5d_undo_hook");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        more_commits(d, 1);
        let folder = git_dir(d).join("hooks");
        std::fs::create_dir_all(&folder).unwrap();
        // refuse the move of the branch, not the write of ORIG_HEAD
        crate::common::write_hook(
            folder.join("reference-transaction"),
            "#!/bin/sh\nif [ \"$1\" = prepared ]; then if grep -q refs/heads/main; then exit 1; fi; fi\n",
        )
        .unwrap();
    });
    let done = undo_pair(&pair, "main", T0 + 911);
    assert!(done.oracle.is_err() && done.native.is_err(), "Git: {:?}\nthe engine: {:?}", done.oracle, done.native);
    assert_same("a refused undo", &pair);
    assert_eq!(orig_head(&pair.git), orig_head(&pair.native));
    no_residue(&pair.native);
}

/// `ORIG_HEAD` is there from the first undo when the second one writes it.
#[test]
fn the_reference_hook_is_told_of_a_second_undo_as_by_git() {
    let sb = Sandbox::new("t5d_undo_hook_twice");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        more_commits(d, 3);
        let folder = git_dir(d).join("hooks");
        std::fs::create_dir_all(&folder).unwrap();
        // (where Git cannot be asked for its folder, nothing is written at all)
        let git = crate::common::git_in_sh();
        crate::common::write_hook(
            folder.join("reference-transaction"),
            format!(
                "#!/bin/sh\nfolder=$({git} rev-parse --git-dir) || exit 1\n{{ echo \"== $1\"; cat; }} >> \"$folder/told\"\n"
            ),
        )
        .unwrap();
    });
    for time in [T0 + 912, T0 + 913] {
        let done = undo_pair(&pair, "main", time);
        done.oracle.unwrap();
        done.native.unwrap();
        assert_same("an undo with a hook", &pair);
    }
    let told = |d: &Path| std::fs::read_to_string(git_dir(d).join("told")).unwrap();
    assert_eq!(told(&pair.git).matches("ORIG_HEAD").count(), 6, "{}", told(&pair.git));
    assert_eq!(told(&pair.git), told(&pair.native));
}

// ---------------------------------------------------------------------------------------------------------- squash

fn squash_pair(
    pair: &Pair,
    branch: &str,
    selection: &dyn Fn(&Path) -> Vec<String>,
    message: &str,
    identity: Option<&Identity>,
    time: i64,
) -> (anyhow::Result<()>, anyhow::Result<String>) {
    let (git_head, native_head) = (head_id(&pair.git), head_id(&pair.native));
    let oracle_result =
        oracle(time).squash_commits(&location(&pair.git), branch, &git_head, &selection(&pair.git), message, identity);
    let native_result = squash_commits(
        &native_dated(time),
        &pair.location(),
        branch,
        &native_head,
        &selection(&pair.native),
        message,
        identity,
        &Cancel::new(),
    );
    (oracle_result, native_result)
}

fn assert_squash(
    what: &str,
    pair: &Pair,
    selection: &dyn Fn(&Path) -> Vec<String>,
    message: &str,
    identity: Option<&Identity>,
) {
    let (oracle, native) = squash_pair(pair, "main", selection, message, identity, T0 + 950);
    oracle.unwrap_or_else(|e| panic!("{what}: Git's squash failed: {e}"));
    let tip = native.unwrap_or_else(|e| panic!("{what}: native squash failed: {e}"));
    assert_eq!(tip, head_id(&pair.native));
    assert_eq!(head_id(&pair.git), head_id(&pair.native), "{what}: the commit objects must be identical");
    for rev in ["HEAD", "HEAD~1", "HEAD~2"] {
        let g = git_try(&pair.git, &["cat-file", "-p", rev]);
        let n = git_try(&pair.native, &["cat-file", "-p", rev]);
        assert_eq!((g.ok(), g.stdout), (n.ok(), n.stdout), "{what}: {rev}");
    }
    assert_equal_after(what, pair);
}

#[test]
fn squash_the_newest_commits_matches_git() {
    let sb = Sandbox::new("t5d_squash_newest");
    let pair = Pair::new(&sb);
    pair.both(install_hooks);
    pair.both(|d| more_commits(d, 4));
    assert_squash("squash newest", &pair, &|d| ids(d, "HEAD~2..HEAD"), "squashed\n\nbody", None);
}

/// The message of a squash is taken as it is given, whatever `commit.cleanup` says, and an undo makes none.
#[test]
fn squash_and_undo_are_the_same_with_a_cleanup_setting() {
    let sb = Sandbox::new("t5d_squash_cleanup");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "commit.cleanup", "scissors"]);
        more_commits(d, 4);
    });
    let message = "squashed\n\n# kept\n# ------------------------ >8 ------------------------\nbelow";
    assert_squash("squash with scissors", &pair, &|d| ids(d, "HEAD~2..HEAD"), message, None);
    assert_undo("undo with scissors", &pair, "main", T0 + 960);
}

#[test]
fn squash_in_the_middle_replays_what_comes_after() {
    let sb = Sandbox::new("t5d_squash_middle");
    let pair = Pair::new(&sb);
    pair.both(|d| more_commits(d, 5));
    assert_squash("squash middle", &pair, &|d| ids(d, "HEAD~4..HEAD~2"), "middle", None);
}

#[test]
fn squash_including_the_root_commit() {
    let sb = Sandbox::new("t5d_squash_root");
    let pair = Pair::new(&sb);
    pair.both(|d| more_commits(d, 2));
    assert_squash("squash root", &pair, &|d| ids(d, "HEAD~1"), "with root", None);
}

#[test]
fn squash_with_the_identity_of_the_app() {
    let sb = Sandbox::new("t5d_squash_identity");
    let pair = Pair::new(&sb);
    pair.both(|d| more_commits(d, 3));
    let identity = Identity { name: "App Person".into(), email: "app@example.com".into() };
    assert_squash("squash identity", &pair, &|d| ids(d, "HEAD~2..HEAD"), "by the app", Some(&identity));
}

#[test]
fn squash_replays_authors_and_zones_of_the_later_commits() {
    let sb = Sandbox::new("t5d_squash_authors");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        for (i, (name, zone)) in
            [("Ann Author", "+0530"), ("Bo Builder", "-0800"), ("Cy Coder", "+0000")].iter().enumerate()
        {
            write(d, &format!("g{i}.txt"), "g\n");
            git_ok(d, &["add", &format!("g{i}.txt")]);
            let date = format!("{} {zone}", T0 + 300 + i as i64 * 7);
            let env = [
                ("GIT_AUTHOR_NAME".to_string(), name.to_string()),
                ("GIT_AUTHOR_EMAIL".to_string(), "who@example.com".to_string()),
                ("GIT_AUTHOR_DATE".to_string(), date.clone()),
                ("GIT_COMMITTER_NAME".to_string(), "Committer".to_string()),
                ("GIT_COMMITTER_EMAIL".to_string(), "c@example.com".to_string()),
                ("GIT_COMMITTER_DATE".to_string(), date),
            ];
            let out = git_try_env(d, &env, &["commit", "-q", "-m", &format!("by {name}\n\nTrailer: {i}")]);
            assert!(out.ok(), "{}", out.text());
        }
    });
    assert_squash("squash authors", &pair, &|d| ids(d, "HEAD~4..HEAD~2"), "two with a tail", None);
}

#[test]
fn squash_refusals_say_why_and_change_nothing() {
    let sb = Sandbox::new("t5d_squash_refuse");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        more_commits(d, 3);
        git_ok(d, &["switch", "-q", "-c", "side", "HEAD~2"]);
        write(d, "side.txt", "s\n");
        git_ok(d, &["add", "side.txt"]);
        git_dated_ok(d, T0 + 400, &["commit", "-q", "-m", "side"]);
        git_ok(d, &["switch", "-q", "main"]);
        git_dated_ok(d, T0 + 410, &["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
        more_commits_named(d, 1);
        git_ok(d, &["switch", "-q", "-c", "apart"]);
        for (at, name) in ["apart.txt", "alone.txt"].into_iter().enumerate() {
            write(d, name, "apart\n");
            git_ok(d, &["add", name]);
            git_dated_ok(d, T0 + 600 + at as i64, &["commit", "-q", "-m", name]);
        }
        git_ok(d, &["switch", "-q", "main"]);
    });
    // (refused in words of the app: Git has no command that is told what was selected)
    type Case = (&'static str, Box<dyn Fn(&Path) -> Vec<String>>, &'static str, &'static str);
    let line = "Select consecutive commits without merge commits.";
    let tail = "Squash across a merge is available only on a linear part of the current branch.";
    let cases: Vec<Case> = vec![
        ("one commit", Box::new(|d| ids(d, "HEAD~1..HEAD")), "x", "Select at least two commits."),
        ("not consecutive", Box::new(|d| vec![rev(d, "HEAD"), rev(d, "HEAD~2")]), "x", line),
        (
            "duplicate",
            Box::new(|d| vec![rev(d, "HEAD"), rev(d, "HEAD")]),
            "x",
            "An item with the same key has already been added.",
        ),
        ("a merge in the selection", Box::new(|d| vec![rev(d, "HEAD~1"), rev(d, "HEAD~2")]), "x", line),
        ("a merge in the tail", Box::new(|d| vec![rev(d, "HEAD~3"), rev(d, "HEAD~4")]), "x", tail),
        ("not an id", Box::new(|d| vec![rev(d, "HEAD"), "abc".to_string()]), "x", "A full Git object ID is required."),
        ("a branch that was merged", Box::new(|d| vec![rev(d, "side"), rev(d, "side~1")]), "x", tail),
        (
            "another branch",
            Box::new(|d| vec![rev(d, "apart"), rev(d, "apart~1")]),
            "x",
            "Select commits from the current branch.",
        ),
        ("blank message", Box::new(|d| ids(d, "HEAD~2..HEAD")), "  ", "A commit message is required."),
    ];
    for (what, selection, message, words) in cases {
        let (tip, selection) = (head_id(&pair.native), selection(&pair.native));
        let (engine, at, cancel) = (native_dated(T0 + 960), pair.location(), Cancel::new());
        let native = squash_commits(&engine, &at, "main", &tip, &selection, message, None, &cancel);
        assert_eq!(native.expect_err(what).to_string(), words, "{what}");
        assert_same(&format!("refused: {what}"), &pair);
    }
    // stale tip and wrong branch
    let stale = rev(&pair.native, "HEAD~1");
    let selection = ids(&pair.native, "HEAD~4..HEAD~2");
    let error =
        squash_commits(&native_dated(T0), &pair.location(), "main", &stale, &selection, "x", None, &Cancel::new())
            .unwrap_err();
    assert!(error.to_string().contains("changed"), "{error}");
    assert!(
        squash_commits(
            &native_dated(T0),
            &pair.location(),
            "side",
            &head_id(&pair.native),
            &selection,
            "x",
            None,
            &Cancel::new()
        )
        .is_err()
    );
}

fn more_commits_named(d: &Path, count: usize) {
    for i in 0..count {
        write(d, &format!("after{i}.txt"), "after\n");
        git_ok(d, &["add", &format!("after{i}.txt")]);
        git_dated_ok(d, T0 + 500 + 10 * i as i64, &["commit", "-q", "-m", &format!("after {i}")]);
    }
}

fn rev(d: &Path, name: &str) -> String {
    git_ok(d, &["rev-parse", name]).trim().to_string()
}

#[test]
fn a_squash_that_cannot_be_signed_changes_nothing() {
    let sb = Sandbox::new("t5d_squash_sign");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        more_commits(d, 3);
        git_ok(d, &["config", "commit.gpgsign", "true"]);
        git_ok(d, &["config", "gpg.program", "/no/such/gpg"]);
    });
    let before = snapshot(&pair.native);
    let selection = ids(&pair.native, "HEAD~2..HEAD");
    let error = squash_commits(
        &native_dated(T0),
        &pair.location(),
        "main",
        &head_id(&pair.native),
        &selection,
        "x",
        None,
        &Cancel::new(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("cannot run /no/such/gpg"), "{error}");
    assert_eq!(before, snapshot(&pair.native));
}

// ------------------------------------------------------------------------------------------------ failure injection

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Fail,
    Die,
}

fn inject<R>(step: &'static str, mode: Mode, call: impl FnOnce() -> R) -> (Option<R>, bool) {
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

fn remove_stale_locks(d: &Path) {
    for lock in ["HEAD.lock", "index.lock", "ORIG_HEAD.lock", "refs/heads/main.lock"] {
        let _ = std::fs::remove_file(git_dir(d).join(lock));
    }
}

/// After a failure or a death at `step`: the branch is at the old tip or at the new one and every object is there, the
/// index file is whole (the old one or the new one), and a second run after the clean-up succeeds.
#[test]
fn undo_that_fails_or_dies_at_any_step_loses_nothing() {
    for step in ["undo:orig-head", "undo:branch", "undo:index"] {
        for mode in [Mode::Fail, Mode::Die] {
            let sb = Sandbox::new("t5d_undo_inject");
            let pair = Pair::new(&sb);
            pair.both(|d| more_commits(d, 2));
            let d = &pair.native;
            let tip = head_id(d);
            let before_index = staged(d);
            let git = native_dated(T0 + 970);
            let location = pair.location();
            let (outcome, hit) = inject(step, mode, || undo_commit(&git, &location, "main", &tip, &Cancel::new()));
            assert!(hit, "{step}: the step must run");
            let label = format!("undo {step} {mode:?}");
            match (&outcome, mode) {
                (Some(Err(_)), Mode::Fail) => {}
                (None, Mode::Die) => {}
                other => panic!("{label}: unexpected outcome {other:?}"),
            }
            if mode == Mode::Fail {
                no_residue(d);
                // a failed undo changed nothing the person can see: the branch and the index are as they were
                assert_eq!(head_id(d), tip, "{label}: branch");
                assert_eq!(staged(d), before_index, "{label}: index");
            } else {
                // a death leaves its lock files; the data is whole
                let now = branch_id(d, "main").unwrap();
                let parent = rev(d, &format!("{tip}^"));
                assert!(
                    now == tip || now == parent,
                    "{label}: the branch names a commit that is not its old or new tip"
                );
                assert!(git_try(d, &["fsck", "--no-dangling"]).ok(), "{label}: fsck");
                let parsed = git_try(d, &["ls-files", "-s"]);
                assert!(parsed.ok(), "{label}: the index must still read");
                remove_stale_locks(d);
            }
            // the repository is usable and a new undo does what the first one meant to do
            let tip_now = head_id(d);
            let again = undo_commit(&native_dated(T0 + 971), &location, "main", &tip_now, &Cancel::new());
            assert!(again.is_ok(), "{label}: a second undo must work: {:?}", again.err());
        }
    }
}

#[test]
fn squash_that_fails_or_dies_leaves_the_branch_alone() {
    for mode in [Mode::Fail, Mode::Die] {
        let sb = Sandbox::new("t5d_squash_inject");
        let pair = Pair::new(&sb);
        pair.both(|d| more_commits(d, 3));
        let d = &pair.native;
        let tip = head_id(d);
        let selection = ids(d, "HEAD~2..HEAD");
        let git = native_dated(T0 + 980);
        let location = pair.location();
        let (outcome, hit) = inject("squash:ref", mode, || {
            squash_commits(&git, &location, "main", &tip, &selection, "x", None, &Cancel::new())
        });
        assert!(hit);
        match (&outcome, mode) {
            (Some(Err(_)), Mode::Fail) | (None, Mode::Die) => {}
            other => panic!("{mode:?}: unexpected {other:?}"),
        }
        assert_eq!(head_id(d), tip, "{mode:?}: the branch did not move");
        assert!(git_try(d, &["fsck", "--no-dangling"]).ok());
        remove_stale_locks(d);
        assert!(
            squash_commits(&git, &location, "main", &tip, &selection, "x", None, &Cancel::new()).is_ok(),
            "{mode:?}: a second squash works"
        );
    }
}

// -------------------------------------------------------------------------- the public calls of the History view

/// `Git::squash_commits` and `Git::undo_commit_with_placement` in native mode (the calls the view makes, with the
/// write lock around them) against the same calls with the command line: the same commits, files and refs, and the
/// built-in engine asked for no Git program.
#[test]
fn the_public_squash_and_undo_calls_reach_the_engine_and_equal_the_command_lines() {
    let sb = Sandbox::new("t5d_public_squash");
    let pair = Pair::new(&sb);
    pair.both(|d| more_commits(d, 5));
    let git_head = head_id(&pair.git);
    let native_head = head_id(&pair.native);
    let native = native_dated(T0 + 960);
    let identity = Identity { name: "App Person".into(), email: "app@example.com".into() };
    for (what, range, message) in
        [("squash", "HEAD~3..HEAD~1", "public squash\n\nbody"), ("squash again", "HEAD~2..HEAD", "again")]
    {
        let _ = (&git_head, &native_head);
        let g = head_id(&pair.git);
        let n = head_id(&pair.native);
        let o = oracle(T0 + 960).squash_commits(
            &location(&pair.git),
            "main",
            &g,
            &ids(&pair.git, range),
            message,
            Some(&identity),
        );
        let r =
            native.squash_commits(&pair.location(), "main", &n, &ids(&pair.native, range), message, Some(&identity));
        assert!(o.is_ok() && r.is_ok(), "{what}: {o:?} / {r:?}");
        assert_eq!(head_id(&pair.git), head_id(&pair.native), "{what}: the commits must be identical");
        assert_equal_after(what, &pair);
    }
    // one commit, and an expected head that is not the branch's: refused in words of the app
    let (tip, one) = (head_id(&pair.native), ids(&pair.native, "HEAD~1..HEAD"));
    let r = native.squash_commits(&pair.location(), "main", &tip, &one, "again", Some(&identity));
    assert_eq!(r.unwrap_err().to_string(), "Select at least two commits.");
    assert_equal_after("one commit", &pair);
    let changed = "The selected branch or HEAD changed, or Git has an operation in progress. Refresh and try again.";
    let stale = "0123456789".repeat(4);
    let mut cases = vec![(stale.clone(), changed.to_string())];
    if tip.len() == 64 {
        let words = format!("fatal: '{stale}' is not an object id: it has 40 characters instead of 64");
        cases = vec![(stale, words), ("01234567".repeat(8), changed.to_string())];
    }
    for (stale, words) in cases {
        let selection = ids(&pair.native, "HEAD~2..HEAD");
        let r = native.squash_commits(&pair.location(), "main", &stale, &selection, "x", None);
        assert_eq!(r.unwrap_err().to_string(), words);
        assert_equal_after("stale squash", &pair);
    }
    // and undo through the public call
    let o = oracle(T0 + 980).undo_commit_with_placement(&location(&pair.git), "main", &head_id(&pair.git)).unwrap();
    let r = native.undo_commit_with_placement(&pair.location(), "main", &head_id(&pair.native)).unwrap();
    assert_eq!(o, r);
    assert_equal_after("undo", &pair);
    assert!(native.cli_attempts().is_empty(), "{:?}", native.cli_attempts());
}

/// The public call and the plain commands: the answer (text of a refusal), the commits, files, index, refs and state.
fn public_squash(
    pair: &Pair,
    selection: &dyn Fn(&Path) -> Vec<String>,
    message: &str,
    time: i64,
) -> anyhow::Result<()> {
    let (g, n) = (head_id(&pair.git), head_id(&pair.native));
    let native = native_dated(time);
    let o = oracle(time).squash_commits(&location(&pair.git), "main", &g, &selection(&pair.git), message, None);
    let r = native.squash_commits(&pair.location(), "main", &n, &selection(&pair.native), message, None);
    assert!(native.cli_attempts().is_empty(), "{:?}", native.cli_attempts());
    match (o, r) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(a), Err(b)) => {
            assert_eq!(a.to_string(), b.to_string(), "the refusals differ");
            Err(a)
        }
        (a, b) => panic!("git {a:?}, native {b:?}"),
    }
}

#[test]
fn the_public_squash_of_the_root_the_middle_and_around_local_changes_equals_the_command_line() {
    // (name, commits made first, what is done before, the selection)
    type Prepare = Box<dyn Fn(&Path)>;
    type Selection = Box<dyn Fn(&Path) -> Vec<String>>;
    let cases: Vec<(&str, usize, Prepare, Selection)> = vec![
        ("root", 2, Box::new(|_| {}), Box::new(|d| ids(d, "HEAD~1"))),
        ("middle with replay", 5, Box::new(|_| {}), Box::new(|d| ids(d, "HEAD~4..HEAD~2"))),
        (
            "staged change",
            3,
            Box::new(|d| {
                write(d, "staged.txt", "staged\n");
                git_ok(d, &["add", "staged.txt"]);
            }),
            Box::new(|d| ids(d, "HEAD~2..HEAD")),
        ),
        (
            "dirty and untracked files",
            4,
            Box::new(|d| {
                write(d, "f0.txt", "edited, not staged\n");
                write(d, "untracked.txt", "u\n");
            }),
            Box::new(|d| ids(d, "HEAD~3..HEAD~1")),
        ),
    ];
    for (name, count, prepare, selection) in cases {
        let sb = Sandbox::new(&format!("t5d_public_squash_{}", name.replace(' ', "_")));
        let pair = Pair::new(&sb);
        pair.both(|d| more_commits(d, count));
        pair.both(|d| prepare(d));
        public_squash(&pair, &*selection, &format!("public {name}\n\nbody"), T0 + 990)
            .unwrap_or_else(|e| panic!("{name}: git refused: {e}"));
        assert_equal_after(name, &pair);
    }
    // a merge among the commits that come after the selection is refused in words of the app
    let sb = Sandbox::new("t5d_public_squash_tail_merge");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        more_commits(d, 3);
        git_ok(d, &["switch", "-q", "-c", "side", "HEAD~2"]);
        write(d, "side.txt", "s\n");
        git_ok(d, &["add", "side.txt"]);
        git_dated_ok(d, T0 + 400, &["commit", "-q", "-m", "side"]);
        git_ok(d, &["switch", "-q", "main"]);
        git_dated_ok(d, T0 + 410, &["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
        more_commits_named(d, 1);
    });
    let (tip, selected) = (head_id(&pair.native), ["HEAD~3", "HEAD~4"].map(|name| rev(&pair.native, name)));
    let engine = native_dated(T0 + 995);
    let refusal = engine.squash_commits(&pair.location(), "main", &tip, &selected, "x", None);
    let words = "Squash across a merge is available only on a linear part of the current branch.";
    assert_eq!(refusal.unwrap_err().to_string(), words);
    assert_equal_after("refused tail merge", &pair);
}
