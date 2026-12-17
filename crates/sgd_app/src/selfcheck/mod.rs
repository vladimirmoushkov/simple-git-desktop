//! `--selfcheck` and `--shots`: the headless modes of the binary (C#: `Desktop/Shots`, `AreaRunner`). CI and the
//! package smoke tests run them on the real executable, which is how a broken package is caught before a release.
//! Nothing is ever shown: the window and its shell run on GPUI's test platform (no native window), over the built-in
//! engine only (`Git::native`), on disposable repositories that `views::minigit` makes with libgit2 (the checks start no
//! Git program and need none on the machine), temporary settings, a private Git configuration and no network.
//!
//! - **`--selfcheck --area <name>`** runs the area's checks and exits with 0 when they all pass. The checks are the
//!   view tests themselves: a test written `#[sgd_selfcheck_macros::view_test]` is a `#[gpui::test]` under
//!   `cargo test` and is also registered here (`registry`), so the binary runs the same steps, one test context
//!   each, without a copy of them. `runner` runs an area in this process; `all` runs every area in a child process,
//!   as the C# app does. `package` has the checks that are only about the executable (its assets, its Git).
//! - **`--shots <dir> --area <name>`** renders the area's states to PNG files (`shots`).
//!
//! The areas are those of the C# app (`AGENTS.md`, "Headless self-checks and screenshots").

mod all;
mod isolation;
mod package;
mod registry;
mod runner;
pub mod shots;

pub use registry::Check;

use sgd_workspace::platform::PackagedApp;

use crate::cli::{Headless, HeadlessMode};

/// The areas `--selfcheck --area all` runs, one child process each (C#: `AreaRunner.Areas`). `cherrypick` runs alone
/// too; `history` runs its checks as well.
pub const AREAS: [&str; 6] = ["shell", "header", "changes", "settings", "history", "submodules"];

/// Runs the headless mode and returns the process's exit code: 0 when everything passed, 1 when a check failed, 2
/// when the command line or the machine cannot run it.
pub fn run(options: &Headless) -> i32 {
    match &options.mode {
        HeadlessMode::SelfCheck => run_checks(options),
        HeadlessMode::Shots(directory) => shots::run(directory, options),
    }
}

fn run_checks(options: &Headless) -> i32 {
    // The install tests read this line to see whether the checks ran inside the Microsoft Store package.
    println!("Package identity: {}", PackagedApp::full_name().unwrap_or("none"));
    if options.repository.is_some() || options.large.is_some() {
        eprintln!(
            "--repo and --large are not supported: the checks make their own disposable repositories (large \
             repositories are the bench's job, docs/RUST.md)."
        );
        return 2;
    }
    let area = options.area.as_str();
    if area == "all" {
        return all::run(options.filter.as_deref());
    }
    if !AREAS.contains(&area) && area != "cherrypick" {
        eprintln!("Unknown area \u{201c}{area}\u{201d}. Use one of: {} (or all with --selfcheck).", AREAS.join(", "));
        return 2;
    }
    runner::run_area(area, options.filter.as_deref(), options.list)
}
