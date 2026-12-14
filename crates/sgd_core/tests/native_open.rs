//! Opening a repository without a Git program (`Git::native`), case by case against `git rev-parse` of the installed
//! Git, which only these tests run (the oracle). Each case compares the git directory, the common directory, the
//! working folder and bare-ness; the cases that Git rejects compare the failure's kind.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Git, RepositoryLocation, unsupported};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    Git::native(Vec::new())
}

/// Two paths name the same place (long or short names, case on Windows, either slash).
fn same(left: &Path, right: &Path) -> bool {
    let key = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    key(left) == key(right)
}

struct Answer {
    common: PathBuf,
    git_directory: PathBuf,
    bare: bool,
    top_level: Option<PathBuf>,
}

/// What `git rev-parse` says from `directory`, or None when Git fails.
fn oracle(environment: &[(&str, &str)], directory: &Path) -> Option<Answer> {
    let output = std::process::Command::new(common::git_executable())
        .current_dir(directory)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
            "--absolute-git-dir",
            "--is-bare-repository",
            "--is-inside-work-tree",
            "--show-toplevel",
        ])
        .envs(environment.iter().copied())
        .output()
        .expect("run git");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let lines: Vec<&str> = text.lines().collect();
    // Inside a bare repository Git exits 128 at `--show-toplevel` after printing the first four answers.
    if lines.len() >= 4 && lines[2] == "true" && lines[3] == "false" {
        return Some(Answer { common: lines[0].into(), git_directory: lines[1].into(), bare: true, top_level: None });
    }
    if !output.status.success() || lines.len() != 5 {
        return None;
    }
    Some(Answer {
        common: lines[0].into(),
        git_directory: lines[1].into(),
        bare: false,
        top_level: Some(lines[4].into()),
    })
}

fn assert_same_as_git(location: &RepositoryLocation, expected: &Answer, case: &str) {
    assert!(same(&location.git_directory, &expected.git_directory), "{case}: git dir {location:?}");
    assert!(same(&location.common_directory, &expected.common), "{case}: common dir {location:?}");
    assert_eq!(location.is_bare, expected.bare, "{case}: bare");
    match (&location.worktree_path, &expected.top_level) {
        (Some(ours), Some(theirs)) => assert!(same(ours, theirs), "{case}: working folder {ours:?} vs {theirs:?}"),
        (None, None) => {}
        (ours, theirs) => panic!("{case}: working folder {ours:?} vs {theirs:?}"),
    }
}

fn compare(path: &Path, case: &str) {
    let git = native();
    let expected = oracle(&[], path).unwrap_or_else(|| panic!("{case}: Git itself failed here"));
    let location = git.open(path).unwrap_or_else(|error| panic!("{case}: {error:#}"));
    assert_same_as_git(&location, &expected, case);
    assert!(git.cli_attempts().is_empty(), "{case}: {:?}", git.cli_attempts());
}

#[test]
fn an_ordinary_checkout() {
    let sandbox = Sandbox::new("open_ordinary");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    compare(&repo, "ordinary");
}

#[test]
fn a_subfolder_opens_the_checkout_above() {
    let sandbox = Sandbox::new("open_subfolder");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "deep/er/a.txt", "one\n");
    sandbox.commit(&repo, "first");
    compare(&repo.join("deep").join("er"), "subfolder");
}

#[test]
fn a_linked_worktree_has_its_own_git_directory_and_the_common_one() {
    let sandbox = Sandbox::new("open_linked");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    let linked = sandbox.path(&["linked"]);
    run(&repo, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    compare(&linked, "linked");
    compare(&repo, "main of a repository with a linked worktree");
    let location = native().open(&linked).unwrap();
    assert!(!same(&location.git_directory, &location.common_directory));
}

#[test]
fn a_dot_git_file_points_at_a_separate_git_directory() {
    let sandbox = Sandbox::new("open_dot_git_file");
    let repo = sandbox.path(&["repo"]);
    std::fs::create_dir_all(&repo).unwrap();
    let elsewhere = sandbox.path(&["elsewhere.git"]);
    run(&repo, &["init", "--quiet", "--initial-branch=main", "--separate-git-dir", elsewhere.to_str().unwrap()]);
    assert!(repo.join(".git").is_file());
    compare(&repo, ".git file");
}

#[test]
fn a_bare_repository() {
    let sandbox = Sandbox::new("open_bare");
    let bare = sandbox.path(&["bare.git"]);
    std::fs::create_dir_all(&bare).unwrap();
    run(&bare, &["init", "--quiet", "--bare", "--initial-branch=main"]);
    compare(&bare, "bare");
    assert!(native().open(&bare).unwrap().worktree_path.is_none());
}

#[test]
fn an_unborn_branch_and_a_detached_head() {
    let sandbox = Sandbox::new("open_unborn_detached");
    let repo = sandbox.init("repo");
    compare(&repo, "unborn");
    sandbox.write(&repo, "a.txt", "one\n");
    let id = sandbox.commit(&repo, "first");
    run(&repo, &["checkout", "--quiet", "--detach", &id]);
    compare(&repo, "detached");
}

#[test]
fn a_folder_that_is_not_a_repository_fails_as_git_does() {
    let sandbox = Sandbox::new("open_not_a_repository");
    let plain = sandbox.path(&["plain"]);
    std::fs::create_dir_all(&plain).unwrap();
    // The tests' folders sit under the temporary folder, which is not inside a repository.
    assert!(oracle(&[], &plain).is_none(), "Git found a repository above the temporary folder");
    let git = native();
    let error = git.open(&plain).unwrap_err();
    assert!(unsupported(&error).is_none(), "{error:#}");
    let git_error = error.downcast_ref::<sgd_core::GitError>().expect("a Git error");
    assert_eq!(git_error.exit_code, 128);
    assert!(git_error.message.contains("not a git repository"), "{}", git_error.message);
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn a_missing_path_fails_without_a_process() {
    let sandbox = Sandbox::new("open_missing");
    let git = native();
    let error = git.open(&sandbox.path(&["not-there"])).unwrap_err();
    assert!(unsupported(&error).is_none(), "{error:#}");
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn an_extension_libgit2_does_not_know_is_unsupported_not_guessed() {
    let sandbox = Sandbox::new("open_extension");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    run(&repo, &["config", "core.repositoryformatversion", "1"]);
    run(&repo, &["config", "extensions.handWrittenByATest", "true"]);
    let git = native();
    let error = git.open(&repo).unwrap_err();
    let found = unsupported(&error).unwrap_or_else(|| panic!("{error:#}"));
    assert_eq!(found.operation, "open");
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn another_object_format_is_unsupported_not_guessed() {
    let sandbox = Sandbox::new("open_sha256");
    let repo = sandbox.path(&["repo"]);
    std::fs::create_dir_all(&repo).unwrap();
    let made = std::process::Command::new(common::git_executable())
        .current_dir(&repo)
        .args(["init", "--quiet", "--object-format=sha256"])
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if !made {
        eprintln!("this Git cannot make a sha256 repository: case skipped, not counted as a pass");
        return;
    }
    let error = native().open(&repo).unwrap_err();
    assert!(unsupported(&error).is_some(), "{error:#}");
}

#[test]
fn git_ceiling_directories_stop_the_search_like_git() {
    let sandbox = Sandbox::new("open_ceiling");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "sub/a.txt", "one\n");
    sandbox.commit(&repo, "first");
    let sub = repo.join("sub");
    let ceiling = repo.to_str().unwrap().to_string();
    let git = Git::native([("GIT_CEILING_DIRECTORIES".to_string(), ceiling.clone())]);
    // Git must not climb into the ceiling folder itself, so the subfolder finds nothing.
    assert!(oracle(&[("GIT_CEILING_DIRECTORIES", &ceiling)], &sub).is_none());
    let error = git.open(&sub).unwrap_err();
    assert!(unsupported(&error).is_none(), "{error:#}");
    // The checkout's own folder is still opened.
    let expected = oracle(&[("GIT_CEILING_DIRECTORIES", &ceiling)], &repo);
    let location = git.open(&repo);
    assert_eq!(expected.is_some(), location.is_ok(), "{location:?}");
    // A ceiling above the checkout changes nothing.
    let above = sandbox.root.to_str().unwrap().to_string();
    let git = Git::native([("GIT_CEILING_DIRECTORIES".to_string(), above.clone())]);
    let expected = oracle(&[("GIT_CEILING_DIRECTORIES", &above)], &sub).expect("Git finds it");
    assert_same_as_git(&git.open(&sub).unwrap(), &expected, "ceiling above");
}

#[test]
fn core_worktree_is_unsupported_not_guessed() {
    let sandbox = Sandbox::new("open_core_worktree");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    let elsewhere = sandbox.path(&["elsewhere"]);
    std::fs::create_dir_all(&elsewhere).unwrap();
    run_with(&[], &repo, &["config", "core.worktree", elsewhere.to_str().unwrap()]);
    let error = native().open(&repo).unwrap_err();
    assert!(unsupported(&error).is_some(), "{error:#}");
}
