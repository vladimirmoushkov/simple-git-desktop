//! The G2 review's findings on the built-in status (`review-g2.md`, D1-D14): what it answers must equal
//! `git status --porcelain=v2 --branch --untracked-files=all` read through the command Git (the oracle), and what it
//! declines it declines for the file concerned, with a reason. The built-in engine never starts a program.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryStatus};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    Git::native(Vec::new())
}

fn describe(status: &RepositoryStatus) -> String {
    let mut text = format!(
        "{:?}|{:?}|{:?}|{}|{}|{:?}",
        status.head, status.branch, status.upstream, status.ahead, status.behind, status.operation
    );
    for change in &status.changes {
        text.push_str(&format!("\n{change:?}"));
    }
    text
}

/// The built-in status of `checkout` must equal Git's, with no program started.
fn assert_same(checkout: &Path, what: &str) -> RepositoryStatus {
    let oracle = common::git();
    let location = oracle.open(checkout).expect("open (oracle)");
    let want = oracle.status_recursive(&location).expect("git status");
    let built_in = native();
    let location = built_in.open(checkout).expect("open");
    let got =
        built_in.status(&location).unwrap_or_else(|error| panic!("{what}: the built-in status failed: {error:#}"));
    assert_eq!(describe(&want), describe(&got), "{what}");
    assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
    got
}

fn repo(sandbox: &Sandbox, files: &[(&str, &str)]) -> PathBuf {
    let path = sandbox.init("repo");
    for (name, text) in files {
        sandbox.write(&path, name, text);
    }
    sandbox.commit(&path, "base");
    path
}

/// D4: a new or cloned empty repository whose branch is not `init.defaultBranch` opens.
#[test]
fn d4_an_empty_repository_on_any_branch_name_has_a_status() {
    let sandbox = Sandbox::new("g2_d4");
    let path = sandbox.path(&["trunk-repo"]);
    std::fs::create_dir_all(&path).unwrap();
    run(&path, &["init", "--quiet", "--initial-branch=trunk"]);
    assert_same(&path, "an empty repository on trunk");
    sandbox.write(&path, "first.txt", "one\n");
    assert_same(&path, "an empty repository on trunk with an untracked file");
}

/// The rows of `status` without those of `except`, as `describe` writes them.
fn describe_without(status: &RepositoryStatus, except: &[&str]) -> String {
    let mut copy = status.clone();
    copy.changes.retain(|change| !except.contains(&change.path.as_str()));
    describe(&copy)
}

/// The built-in status equals Git's for every path but `unread`, which it names (with a reason) instead of giving
/// a row: a refusal covers the file it concerns and nothing else.
fn assert_same_but(checkout: &Path, unread: &[&str], what: &str) -> RepositoryStatus {
    let oracle = common::git();
    let location = oracle.open(checkout).expect("open (oracle)");
    let want = oracle.status_recursive(&location).expect("git status");
    let built_in = native();
    let location = built_in.open(checkout).expect("open");
    let got =
        built_in.status(&location).unwrap_or_else(|error| panic!("{what}: the built-in status failed: {error:#}"));
    assert_eq!(describe_without(&want, unread), describe_without(&got, unread), "{what}");
    let mut named: Vec<&str> = got.unread.iter().map(|path| path.path.as_str()).collect();
    named.sort_unstable();
    let mut expected = unread.to_vec();
    expected.sort_unstable();
    assert_eq!(named, expected, "{what}: the paths named as unread");
    assert!(got.unread.iter().all(|path| !path.reason.is_empty()), "{what}: {:?}", got.unread);
    assert!(got.changes.iter().all(|change| !unread.contains(&change.path.as_str())), "{what}: no row for them");
    assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
    got
}

/// D3: `git rm --cached` of a file that is still there: a staged deletion and an untracked file, as Git lists them.
#[test]
fn d3_a_file_removed_from_the_index_and_still_there_is_two_rows() {
    let sandbox = Sandbox::new("g2_d3");
    let path = repo(&sandbox, &[("a", "one\n"), ("dir/b.txt", "two\n"), ("dir/c.txt", "three\n"), ("keep.txt", "k\n")]);
    run(&path, &["rm", "--cached", "--quiet", "a"]);
    let got = assert_same(&path, "rm --cached of a file");
    assert!(got.changes.iter().any(|c| c.path == "a" && c.index_code == 'D'), "{got:?}");
    assert!(got.changes.iter().any(|c| c.path == "a" && c.is_untracked), "{got:?}");
    run(&path, &["rm", "--cached", "--quiet", "-r", "dir"]);
    assert_same(&path, "rm --cached of a folder");
    sandbox.write(&path, "dir/b.txt", "edited\n");
    sandbox.write(&path, "keep.txt", "edited too\n");
    assert_same(&path, "and edits beside them");
    // Ignored afterwards: only the staged deletion is left.
    sandbox.write(&path, ".gitignore", "a\n");
    assert_same(&path, "the removed file ignored");
}

fn blob(path: &Path, text: &str) -> String {
    common::run_input(path, text, &["hash-object", "-w", "--stdin"]).trim().to_string()
}

/// D5: a tracked symbolic link where `core.symlinks` is off (what `git init` writes on Windows) is a file holding the
/// link's text; the status is Git's.
#[test]
fn d5_a_tracked_symlink_with_core_symlinks_off_has_a_status() {
    let sandbox = Sandbox::new("g2_d5_symlink");
    let path = repo(&sandbox, &[("target.txt", "target\n"), ("other.txt", "other\n")]);
    run(&path, &["config", "core.symlinks", "false"]);
    let id = blob(&path, "target.txt");
    run(&path, &["update-index", "--add", "--cacheinfo", &format!("120000,{id},link")]);
    run(&path, &["commit", "--quiet", "-m", "a link"]);
    sandbox.write(&path, "link", "target.txt");
    assert_same(&path, "the link as a file with the link's text");
    sandbox.write(&path, "link", "somewhere/else");
    sandbox.write(&path, "other.txt", "edited\n");
    assert_same(&path, "the link's text edited");
    std::fs::remove_file(path.join("link")).unwrap();
    assert_same(&path, "the link's file deleted");
}

/// D5: assume-unchanged and skip-worktree entries: Git does not look at their working files; the status is Git's.
#[test]
fn d5_assume_unchanged_and_skip_worktree_entries_have_a_status() {
    let sandbox = Sandbox::new("g2_d5_flags");
    let path = repo(
        &sandbox,
        &[("assumed.txt", "a\n"), ("skipped.txt", "s\n"), ("deleted-assumed.txt", "d\n"), ("normal.txt", "n\n")],
    );
    run(&path, &["update-index", "--assume-unchanged", "assumed.txt", "deleted-assumed.txt"]);
    run(&path, &["update-index", "--skip-worktree", "skipped.txt"]);
    assert_same(&path, "flags set, nothing edited");
    sandbox.write(&path, "assumed.txt", "edited\n");
    sandbox.write(&path, "skipped.txt", "edited\n");
    sandbox.write(&path, "normal.txt", "edited\n");
    std::fs::remove_file(path.join("deleted-assumed.txt")).unwrap();
    assert_same(&path, "flagged files edited or deleted");
    run(&path, &["update-index", "--no-assume-unchanged", "assumed.txt"]);
    assert_same(&path, "one flag cleared");
}

/// D5: an intent-to-add entry is that file's problem only: it is named, and every other row is Git's.
#[test]
fn d5_an_intent_to_add_entry_is_refused_for_that_file_only() {
    let sandbox = Sandbox::new("g2_d5_intent");
    let path = repo(&sandbox, &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    sandbox.write(&path, "new.txt", "new\n");
    run(&path, &["add", "-N", "new.txt"]);
    sandbox.write(&path, "a.txt", "edited\n");
    sandbox.write(&path, "untracked.txt", "u\n");
    assert_same_but(&path, &["new.txt"], "an intent-to-add file");
}

/// D5: a path that is not valid text is that file's problem only.
#[test]
fn d5_an_index_path_that_is_not_text_is_refused_for_that_file_only() {
    let sandbox = Sandbox::new("g2_d5_bytes");
    let path = repo(&sandbox, &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let id = blob(&path, "odd");
    // `update-index --index-info` reads the path as bytes, so a name no text holds can be put into the index.
    let mut line = format!("100644 {id}\t").into_bytes();
    line.extend_from_slice(b"odd-\xe9-name.txt\n");
    let mut child = std::process::Command::new(common::git_executable())
        .current_dir(&path)
        .args(["update-index", "--add", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("start git");
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), &line).unwrap();
    assert!(child.wait().unwrap().success());
    sandbox.write(&path, "a.txt", "edited\n");
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let got = built_in.status(&location).expect("the status of the other files");
    assert!(got.changes.iter().any(|c| c.path == "a.txt"), "{got:?}");
    assert_eq!(got.unread.len(), 1, "{got:?}");
    assert!(got.unread[0].path.contains("odd-"), "{got:?}");
    assert!(built_in.cli_attempts().is_empty());
}

fn attributes_repo(sandbox: &Sandbox) -> PathBuf {
    let path = repo(
        sandbox,
        &[
            (".gitattributes", "*.psd filter=lfs diff=lfs merge=lfs -text\n*.raw -filter\n*.up filter=up\n"),
            ("a.txt", "a\n"),
            ("b.raw", "raw\n"),
            ("c.up", "lower\n"),
        ],
    );
    path
}

/// D2: a rule counts only for the files it matches: one that matches no file (or switches the filter off) changes
/// nothing, and a file it does match is named, the others keep their rows.
#[test]
fn d2_an_attribute_rule_concerns_the_files_it_matches() {
    let sandbox = Sandbox::new("g2_d2");
    let path = attributes_repo(&sandbox);
    sandbox.write(&path, "a.txt", "edited\n");
    sandbox.write(&path, "b.raw", "edited raw\n");
    sandbox.write(&path, "d.txt", "untracked\n");
    assert_same(&path, "a filter rule that matches no file, and a rule that switches the filter off");
    run(&path, &["config", "filter.up.clean", "cat"]);
    run(&path, &["config", "filter.up.smudge", "cat"]);
    sandbox.write(&path, "c.up", "edited under a filter\n");
    assert_same_but(&path, &["c.up"], "a file a configured filter applies to");
    // The filter is not configured: Git does nothing with the attribute.
    run(&path, &["config", "--unset", "filter.up.clean"]);
    run(&path, &["config", "--unset", "filter.up.smudge"]);
    assert_same(&path, "an attribute naming a filter that is not configured");
}

/// D8: replace refs change what Git's status counts and shows; libgit2 ignores them, so the status is refused (the
/// checkout still opens, see D1).
#[test]
fn d8_a_replace_ref_refuses_the_status() {
    let sandbox = Sandbox::new("g2_d8");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    sandbox.write(&path, "a.txt", "two\n");
    let second = sandbox.commit(&path, "second");
    sandbox.write(&path, "a.txt", "three\n");
    sandbox.commit(&path, "third");
    run(&path, &["replace", &second, "HEAD"]);
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let error = built_in.status(&location).expect_err("a replace ref");
    let found = sgd_core::unsupported(&error).unwrap_or_else(|| panic!("not Unsupported: {error:#}"));
    assert!(found.requirement.contains("replace"), "{found:?}");
    assert!(built_in.cli_attempts().is_empty());
}

/// D1 (core part): a status the engine refuses still gives HEAD, the branch and the operation, with the reason.
#[test]
fn d1_a_refused_status_still_gives_head_and_the_branch() {
    let sandbox = Sandbox::new("g2_d1");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    run(&path, &["config", "core.splitindex", "true"]);
    sandbox.write(&path, "a.txt", "two\n");
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    assert!(built_in.status(&location).is_err(), "the status itself is refused");
    let got = built_in.status_or_refusal(&location).expect("the basics");
    assert_eq!(got.branch.as_deref(), Some("main"));
    assert_eq!(got.head.as_deref(), Some(run(&path, &["rev-parse", "HEAD"]).trim()));
    assert!(got.changes.is_empty() && got.unread.is_empty());
    assert!(got.refused.as_deref().is_some_and(|reason| reason.contains("split")), "{got:?}");
    assert!(built_in.cli_attempts().is_empty());
}
