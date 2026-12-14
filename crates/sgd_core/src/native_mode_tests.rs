//! The built-in engine (`Git::native`) starts nothing: every way to run a Git program records the attempt and fails
//! with `Unsupported`, and the other questions a command Git answers with a process are answered without one.

use super::*;

fn folder() -> PathBuf {
    std::env::temp_dir()
}

#[test]
fn a_native_git_has_no_program_and_says_so() {
    let git = Git::native(Vec::new());
    assert!(git.is_native());
    assert!(git.executable().is_none());
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn every_way_to_run_git_is_refused_and_recorded() {
    let git = Git::native(Vec::new());
    let before = Git::cli_attempts_total();
    let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();

    let run = git.run(&folder(), &["status", "--porcelain"]).unwrap_err();
    let owned = git
        .run_with(&folder(), &args(&["-c", "core.quotepath=false", "log", "-n", "1"]), &RunOptions::default())
        .unwrap_err();
    let helper = git.inner.process.start_helper(&folder(), &args(&["diff-tree", "--stdin"])).unwrap_err();
    let stream = git
        .inner
        .process
        .run_owned(&folder(), &args(&["fetch", "origin"]), &RunOptions { interactive: true, ..Default::default() })
        .unwrap_err();

    for (error, operation) in [(&run, "status"), (&owned, "log"), (&helper, "diff-tree --stdin"), (&stream, "fetch")] {
        let found = unsupported(error).unwrap_or_else(|| panic!("{error:#} is not Unsupported"));
        assert_eq!(found.operation, operation);
        assert!(
            error.to_string().starts_with(&format!("{operation} isn't supported by the built-in Git engine yet ("))
        );
    }
    assert_eq!(git.cli_attempts(), ["status", "log", "diff-tree --stdin", "fetch"]);
    assert!(Git::cli_attempts_total() >= before + 4);
}

#[test]
fn the_attempt_list_is_bounded_but_the_count_is_not() {
    let git = Git::native(Vec::new());
    for _ in 0..100 {
        let _ = git.run(&folder(), &["status"]);
    }
    assert_eq!(git.cli_attempts().len(), 64);
}

#[test]
fn locations_version_and_warm_up_start_nothing() {
    let git = Git::native(Vec::new());
    let location = RepositoryLocation {
        common_directory: folder().join("simplegit-none").join(".git"),
        git_directory: folder().join("simplegit-none").join(".git"),
        worktree_path: Some(folder().join("simplegit-none")),
        is_bare: false,
    };
    assert!(git.version().is_none());
    git.warm_up(&location);
    let locations = git.locations().current().expect("the built-in engine knows its locations at once");
    assert!(locations.git_version.is_none());
    assert!(git.locations().confirmed().is_some());
    assert!(git.local_client_path().is_none());
    assert!(git.cli_attempts().is_empty(), "{:?}", git.cli_attempts());
}

#[test]
fn unsupported_is_not_a_git_error_a_cancellation_or_an_io_error() {
    let unsupported_error = unsupported_error("fetch", "it needs a Git program");
    assert!(unsupported(&unsupported_error).is_some());
    // Found through added context as well.
    let wrapped = unsupported_error.context("while fetching");
    assert_eq!(unsupported(&wrapped).unwrap().requirement, "it needs a Git program");
    assert_eq!(
        wrapped.chain().last().unwrap().to_string(),
        "fetch isn't supported by the built-in Git engine yet (it needs a Git program)."
    );

    assert!(unsupported(&git_error("fatal: not a git repository", 128)).is_none());
    assert!(unsupported(&anyhow::anyhow!("a plain error")).is_none());
    assert!(unsupported(&anyhow::Error::new(std::io::Error::other("disk"))).is_none());
    assert!(unsupported(&anyhow::Error::new(cancel::Cancelled)).is_none());
}

#[test]
fn the_engine_is_described_for_settings_and_diagnostics() {
    assert!(engine_description().starts_with("built-in (libgit2 1."), "{}", engine_description());
}
