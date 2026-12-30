//! The errors that the engine tells apart (not supported, busy, Git's own words), and that its configuration is the test's.

use super::*;
use crate::errors::{busy_error, git_error, unsupported_error};

fn folder() -> PathBuf {
    std::env::temp_dir()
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
    use crate::errors::Decline;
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
