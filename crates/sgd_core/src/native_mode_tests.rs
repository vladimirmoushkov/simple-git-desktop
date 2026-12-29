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
    let stream = git
        .inner
        .process
        .run_owned(&folder(), &args(&["fetch", "origin"]), &RunOptions { interactive: true, ..Default::default() })
        .unwrap_err();

    for (error, operation) in [(&run, "status"), (&owned, "log"), (&stream, "fetch")] {
        let found = unsupported(error).unwrap_or_else(|| panic!("{error:#} is not Unsupported"));
        assert_eq!(found.operation, format!("do \"{operation}\""));
        assert!(!error.to_string().contains("Git program"), "{error}");
        assert!(error.to_string().starts_with(&format!("Simple Git Desktop can't do \"{operation}\" yet: ")));
    }
    assert_eq!(git.cli_attempts(), ["status", "log", "fetch"]);
    assert!(Git::cli_attempts_total() >= before + 3);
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
fn locations_and_version_start_nothing() {
    let git = Git::native(Vec::new());
    assert!(git.version().is_none());
    let locations = git.locations().current().expect("the built-in engine knows its locations at once");
    assert!(locations.git_version.is_none());
    assert!(git.locations().confirmed().is_some());
    assert!(git.local_client_path().is_none());
    assert!(git.cli_attempts().is_empty(), "{:?}", git.cli_attempts());
}

#[test]
fn unsupported_is_not_a_git_error_a_cancellation_or_an_io_error() {
    let unsupported_error = unsupported_error("fetch the remote", "that is not available yet");
    assert!(unsupported(&unsupported_error).is_some());
    // Found through added context as well.
    let wrapped = unsupported_error.context("while fetching");
    assert_eq!(unsupported(&wrapped).unwrap().requirement, "that is not available yet");
    assert_eq!(
        wrapped.chain().last().unwrap().to_string(),
        "Simple Git Desktop can't fetch the remote yet: that is not available yet."
    );

    assert!(unsupported(&git_error("fatal: not a git repository", 128)).is_none());
    assert!(unsupported(&anyhow::anyhow!("a plain error")).is_none());
    assert!(unsupported(&anyhow::Error::new(std::io::Error::other("disk"))).is_none());
    assert!(unsupported(&anyhow::Error::new(cancel::Cancelled)).is_none());
}

#[test]
fn busy_is_its_own_error_never_unsupported() {
    let error = busy_error("status", "the index changed while it was read");
    assert!(unsupported(&error).is_none());
    assert!(!is_cancelled(&error));
    let found = busy(&error).expect("busy");
    assert_eq!(found.operation, "status");
    let text = found.to_string();
    assert!(text.contains("F5") && !text.contains("Git program") && !text.contains("can't"), "{text}");
    assert!(busy(&unsupported_error("status", "x")).is_none());
    assert!(busy(&git_error("fatal", 128)).is_none());
}

#[test]
fn a_transient_decline_is_retried_then_returned_and_others_are_not() {
    use crate::process::Decline;
    let pause = std::time::Duration::from_millis(1);
    // Two races, then a read: three calls, the answer.
    let mut calls = 0;
    let result = crate::reads::read_with_retries(
        || {
            calls += 1;
            if calls < 3 { Err(Decline::transient("changed")) } else { Ok(calls) }
        },
        pause,
    );
    assert_eq!(result.unwrap(), 3);
    // Always racing: the first call and three retries, then the transient decline.
    let mut calls = 0;
    let result: Result<(), Decline> = crate::reads::read_with_retries(
        || {
            calls += 1;
            Err(Decline::transient("changed"))
        },
        pause,
    );
    assert_eq!(calls, 4);
    assert!(result.unwrap_err().is_transient());
    // A decline that is not a race is returned at once.
    let mut calls = 0;
    let result: Result<(), Decline> = crate::reads::read_with_retries(
        || {
            calls += 1;
            Err(Decline::new("a merge is in progress"))
        },
        pause,
    );
    assert_eq!(calls, 1);
    assert!(!result.unwrap_err().is_transient());
}

#[test]
fn the_ownership_message_names_the_top_folder_and_is_no_command() {
    let top = folder().join(format!("simplegit-owner-{}", std::process::id()));
    let deep = top.join("a").join("b");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::create_dir_all(top.join(".git")).unwrap();
    let found = crate::native_open::top_level_of(&deep, &[]);
    assert!(crate::native::same_path(&found, &top), "{found:?}");
    // A ceiling folder stops the search before it.
    let above = crate::native_open::top_level_of(&deep, &[top.as_path()]);
    assert!(crate::native::same_path(&above, &deep), "{above:?}");
    let text = crate::native_open::ownership_message(&found);
    assert!(text.contains(&top.display().to_string()), "{text}");
    assert!(!text.contains("git config") && !text.contains("call:") && !text.contains("--global"), "{text}");
    assert!(!text.contains("fatal"), "{text}");
    let _ = std::fs::remove_dir_all(&top);
}

#[test]
fn the_engine_is_described_for_settings_and_diagnostics() {
    let description = engine_description();
    let version = description.strip_prefix("built-in (libgit2 ").and_then(|rest| rest.strip_suffix(')'));
    assert!(version.is_some_and(|version| version.split('.').count() == 3), "{description}");
}

#[test]
fn the_built_in_engines_configuration_context_never_reads_the_owners_home() {
    // Alone, this test is the first thing in the process to build a context. The unit tests share libgit2's search
    // paths: a context built before the test environment was in place (the owner's real HOME) claimed them for the
    // whole run, and every later command-route alignment declined ("configuration folders differ"): twelve parity tests
    // failed in a parallel run and passed alone.
    let git = Git::native(Vec::new());
    let found = git.config_context().locations().config_global;
    assert!(
        found.iter().any(|file| file.to_string_lossy().contains("simplegit-core-tests")),
        "the context reads {found:?}, not the private test home"
    );
}

#[test]
fn a_command_gits_alignment_works_after_the_built_in_engine_took_the_search_paths() {
    // It claims a configuration of its own, not the one the unit tests share: in a process of its own.
    crate::network_stage::in_own_process(
        "native_mode_tests::a_command_gits_alignment_works_after_the_built_in_engine_took_the_search_paths",
        alignment_after_the_built_in_claim,
    );
}

fn alignment_after_the_built_in_claim() {
    // The built-in engine's own global, XDG and program-data folders (the test home's), with the system folder of the
    // test's Git: where that is (Git for Windows' etc under Program Files, a portable Git elsewhere, /etc on Linux) is
    // not the engine's choice to make in a test, and a different one would make every later alignment in this process
    // (the parity tests') refuse, whichever test came first.
    let engine = Git::native(Vec::new());
    let Some(mut claimed) = engine.config_context().search_paths() else {
        return; // an unsupported variable in this environment: nothing is claimed
    };
    let git = crate::index_tests::common::git();
    let locations = git.locations().current().expect("known locations");
    let system = locations.config_system.as_deref().and_then(Path::parent).expect("the system file's folder");
    claimed.system = Some(system.to_path_buf());
    crate::config_context::set_search_paths(claimed, crate::config_context::Owner::Native).expect("the engine claims");
    crate::native::align_search_paths(&locations).expect("the same folders are the same configuration");
}
