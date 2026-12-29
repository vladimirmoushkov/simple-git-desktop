//! The app ends while a commit runs and nobody asked the person first: the Dock's Quit, logging out, Windows shutting down.
//! What was being written is there whole or not at all, and no lock file stays, which would stop the next write.
//!
//! Each case is a process of its own with the app's real loop and no window, which really ends. A program without the usual
//! harness: macOS runs that loop on the main thread only.

#[path = "../../sgd_core/tests/common/mod.rs"]
mod common;

use futures::StreamExt as _;
use sgd_core::native_write::set_failpoint;
use sgd_workspace::operations::{OperationOptions, OperationTracker};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

/// In the app the window holds it.
struct Kept(#[allow(dead_code)] gpui::Entity<OperationTracker>);

impl gpui::Global for Kept {}

const TASK: &str = "SGD_QUIT_TASK";
const NAMES: [&str; 3] = [
    "a_quit_during_a_commit_leaves_all_of_it_or_nothing_and_no_lock",
    "a_quit_ends_a_hook_that_goes_on_and_the_commit_with_it",
    "a_write_that_hangs_does_not_hold_the_quit",
];

/// The app's real loop without a window. On macOS that of `headless` ends without a word to the app, so there it is the one that the
/// app itself has, only without an icon in the Dock.
fn app_without_a_window() -> gpui::Application {
    #[cfg(target_os = "macos")]
    return gpui_platform::application().with_windowing(gpui::WindowingRequest::Headless);
    #[cfg(not(target_os = "macos"))]
    gpui_platform::headless()
}

/// A commit in the folder, and the app quits when it has come to `step` (`hook`: when the hook has begun). The write goes on
/// after `rest`, as on a slow disk.
fn app_that_quits(step: String, rest: Duration, folder: PathBuf) {
    app_without_a_window().run(move |cx| {
        let git = common::native([]);
        let location = git.open(&folder).unwrap();
        let (tell, mut told) = futures::channel::mpsc::unbounded::<()>();
        let begun = folder.join(".git").join("hook-begun");
        let waits_for_hook = step == "hook";
        let tracker = gpui::AppContext::new(cx, OperationTracker::new);
        cx.set_global(Kept(tracker.clone()));
        let commit =
            OperationTracker::run(&tracker, "Committing…", OperationOptions::WRITE, None, cx, |handle| async move {
                let mut told = false;
                set_failpoint(Some(Box::new(move |now: &str| {
                    if now == step && !std::mem::replace(&mut told, true) {
                        let _ = tell.unbounded_send(());
                        std::thread::sleep(rest);
                    }
                    None
                })));
                let made = git.commit(&location, "Made at the end", None, None, handle.cancel());
                set_failpoint(None);
                println!("ENDED|{}", made.is_ok());
                std::io::stdout().flush().unwrap();
                made
            });
        cx.spawn(async move |cx| {
            if waits_for_hook {
                while !begun.exists() {
                    cx.background_executor().timer(Duration::from_millis(5)).await;
                }
            } else {
                told.next().await;
            }
            cx.update(|cx| cx.quit());
            drop(commit);
        })
        .detach();
    });
    // (as the app's own `main` ends: whatever still runs ends with it)
    std::process::exit(0);
}

struct Ended {
    /// What the commit said, when it had ended before the process did.
    said: Option<bool>,
    is_made: bool,
    locks: Vec<PathBuf>,
}

fn locks(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap) {
        let path = entry.path();
        match path.is_dir() {
            true => locks(&path, found),
            false if path.extension().is_some_and(|end| end == "lock") => found.push(path),
            false => (),
        }
    }
}

fn quit_at(step: &str, rest: Duration) -> Ended {
    let sandbox = common::Sandbox::new("quit");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "First");
    sandbox.write(&repo, "a.txt", "two\n");
    common::run(&repo, &["add", "a.txt"]);
    if step == "hook" {
        let hook = "#!/bin/sh\n: > .git/hook-begun\nexec sleep 30\n";
        common::write_hook(repo.join(".git").join("hooks").join("pre-commit"), hook).unwrap();
    }
    let begun = Instant::now();
    let child = Command::new(std::env::current_exe().unwrap())
        .env(TASK, format!("{step}\n{}\n{}", rest.as_millis(), repo.display()))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{step}: {output:?}");
    assert!(begun.elapsed() < Duration::from_secs(20), "{step}: the quit waited for what hangs");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let said = text.lines().find_map(|line| line.strip_prefix("ENDED|")).map(|made| made == "true");
    let subject = common::run(&repo, &["log", "-1", "--format=%s"]).trim().to_string();
    let staged = common::run(&repo, &["diff", "--cached", "--name-only"]).trim().to_string();
    let is_made = match (subject.as_str(), staged.as_str()) {
        ("Made at the end", "") => true,
        ("First", "a.txt") => false,
        half => panic!("{step}: half a commit: {half:?}"),
    };
    common::run(&repo, &["fsck", "--strict"]);
    let mut found = Vec::new();
    locks(&repo.join(".git"), &mut found);
    Ended { said, is_made, locks: found }
}

/// As `quit_at`, for a write that has the time to end. (GPUI gives 200 ms, which a computer under load can need for
/// something else. A quit that does not wait never ends the write.)
fn quit_in_time_at(step: &str, rest: Duration) -> Ended {
    for _ in 0..10 {
        let ended = quit_at(step, rest);
        if ended.said.is_some() {
            assert_eq!(ended.said, Some(ended.is_made), "{step}");
            assert!(ended.locks.is_empty(), "{step}: {:?}", ended.locks);
            return ended;
        }
    }
    panic!("{step}: the app never waited for the write");
}

fn a_quit_during_a_commit() {
    // While the index is locked, between the two, while the branch is, and when the commit is made.
    for step in ["index:locked", "index:written", "commit:object", "head:locked", "commit:state"] {
        quit_in_time_at(step, Duration::from_millis(30));
        // (longer than it is waited for without a Cancel)
        let ended = quit_in_time_at(step, Duration::from_millis(120));
        assert!(ended.is_made || step != "commit:state", "a commit that was made is gone");
    }
}

fn a_quit_during_a_hook() {
    assert!(!quit_in_time_at("hook", Duration::ZERO).is_made);
}

fn a_quit_during_a_write_that_hangs() {
    let ended = quit_at("index:locked", Duration::from_secs(60));
    assert!(ended.said.is_none() && !ended.is_made);
}

fn main() -> ExitCode {
    if let Ok(task) = std::env::var(TASK) {
        let parts: Vec<&str> = task.split('\n').collect();
        app_that_quits(parts[0].to_string(), Duration::from_millis(parts[1].parse().unwrap()), parts[2].into());
        unreachable!("the process has ended");
    }
    // (`cargo test -- --list` asks for the names)
    if std::env::args().any(|argument| argument == "--list") {
        NAMES.iter().for_each(|name| println!("{name}: test"));
        return ExitCode::SUCCESS;
    }
    println!("\nrunning {} tests", NAMES.len());
    let bodies = [a_quit_during_a_commit, a_quit_during_a_hook, a_quit_during_a_write_that_hangs];
    let mut failed = 0;
    for (name, body) in NAMES.iter().zip(bodies) {
        let is_right = std::panic::catch_unwind(body).is_ok();
        failed += usize::from(!is_right);
        println!("test {name} ... {}", if is_right { "ok" } else { "FAILED" });
    }
    // (the lines of the usual harness: tools/ci/test-parts.py reads them)
    let (word, passed) = (if failed == 0 { "ok" } else { "FAILED" }, NAMES.len() - failed);
    println!("\ntest result: {word}. {passed} passed; {failed} failed; 0 ignored; 0 measured; 0 filtered out\n");
    if failed == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
