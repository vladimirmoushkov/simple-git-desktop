//! Reference names that are valid in Git but cannot be loose files here (`a<b`, `aux`, `x|y`), names that differ only in
//! capitals (`Main` and `main`), and what a clone that had to fall back to a plain fetch (a name that is not text) keeps:
//! `refs/remotes/origin/HEAD`, every tag, and one download of the pack. Git keeps such references in `packed-refs`, and so
//! does the engine. Same rules as `native_g2.rs`: gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, count_launches, init, run_git, serial, try_git};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

fn engine() -> Git {
    init();
    harness::git(harness::engine_variables())
}

/// The engine for a repository with a hook: on Windows it runs that with the `sh` of Git for Windows, whose own settings stay out.
fn engine_with_hooks() -> Git {
    init();
    let mut variables = vec![("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string())];
    for name in ["ProgramFiles", "LOCALAPPDATA"] {
        if let Ok(value) = std::env::var(name) {
            variables.push((name.to_string(), value));
        }
    }
    harness::git(variables)
}

fn no_launch<T>(body: impl FnOnce() -> T) -> T {
    let attempts = Git::cli_attempts_total();
    let (value, launched) = count_launches(body);
    assert_eq!(launched, 0, "the engine started a process");
    assert_eq!(Git::cli_attempts_total(), attempts, "the engine tried the command line");
    value
}

const ODD: [&str; 5] = ["a<b", "aux", "x|y", "Main", "main"];

/// A server whose repository has the branches `ODD` (the odd ones only in `packed-refs`, which Git reads on any system) and
/// a tag on a commit no branch reaches.
fn serve_odd(name: &str, scratch: &Scratch) -> (harness::Server, PathBuf) {
    let server = harness::backend(name, &[]);
    let bare = server.bare(name);
    let seed = scratch.work(&format!("seed-{name}"));
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main:main"]);
    run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    run_git(&bare, &["pack-refs", "--all"]);
    let tip = run_git(&bare, &["rev-parse", "main"]);
    let packed = bare.join("packed-refs");
    let mut text = std::fs::read_to_string(&packed).unwrap();
    text = text.replace(" sorted", "");
    for odd in ODD {
        if odd != "main" {
            text.push_str(&format!("{tip} refs/heads/{odd}\n"));
        }
    }
    std::fs::write(&packed, text).unwrap();
    (server, bare)
}

fn refs_of(repo: &Path) -> String {
    run_git(repo, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

#[test]
fn a_clone_keeps_branch_names_that_are_not_file_names_and_names_that_differ_in_capitals() {
    gated!();
    let scratch = Scratch::new("refnames_clone");
    let (server, _bare) = serve_odd("refnames-clone", &scratch);
    let address = format!("http://127.0.0.1:{}/refnames-clone.git", server.port);
    let oracle = scratch.path("oracle");
    let (git_worked, said) = try_git(&scratch.dir, &["clone", "--quiet", &address, oracle.to_str().unwrap()]);
    println!("Git's own clone: worked={git_worked} {said}");
    let git = engine();
    let ours = scratch.path("ours");
    let (_, notes) = no_launch(|| git.clone_repository_noticing(&address, &ours, None, &Cancel::new(), None))
        .unwrap_or_else(|error| panic!("the clone failed: {error:#}"));
    assert!(notes.is_empty(), "something was left out: {notes:?}");
    let list = refs_of(&ours);
    for odd in ODD {
        assert!(list.contains(&format!("refs/remotes/origin/{odd} ")), "refs/remotes/origin/{odd} is missing:\n{list}");
    }
    if git_worked {
        assert_eq!(list, refs_of(&oracle), "not the references Git's clone has");
    }
    run_git(&ours, &["fsck", "--no-dangling"]);
}

#[test]
fn a_fetch_keeps_them_too_and_names_a_reference_it_cannot_keep() {
    gated!();
    let scratch = Scratch::new("refnames_fetch");
    let (server, _bare) = serve_odd("refnames-fetch", &scratch);
    let address = format!("http://127.0.0.1:{}/refnames-fetch.git", server.port);
    let git = engine();
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &address]);
    let location = git.open(&work).unwrap();
    let said = no_launch(|| git.fetch_noticing(&location, None, &Cancel::new(), None))
        .unwrap_or_else(|error| panic!("the fetch failed: {error:#}"));
    assert!(said.is_empty(), "something was left out: {said:?}");
    let list = refs_of(&work);
    for odd in ODD {
        assert!(list.contains(&format!("refs/remotes/origin/{odd} ")), "refs/remotes/origin/{odd} is missing:\n{list}");
    }
    run_git(&work, &["fsck", "--no-dangling"]);
    // a second fetch changes nothing and reports nothing
    let again = no_launch(|| git.fetch_noticing(&location, None, &Cancel::new(), None)).unwrap();
    assert!(again.is_empty(), "{again:?}");
    assert_eq!(refs_of(&work), list);
}

/// A name that differs only in capitals from a reference whose loose file is there already cannot be kept (its file would
/// answer for it): it is named, not dropped silently, and nothing else is lost.
#[test]
fn a_reference_that_cannot_be_kept_is_named() {
    gated!();
    let scratch = Scratch::new("refnames_unkept");
    let (server, _bare) = serve_odd("refnames-unkept", &scratch);
    let address = format!("http://127.0.0.1:{}/refnames-unkept.git", server.port);
    let git = engine();
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &address]);
    // a loose `refs/remotes/origin/main` is there from an earlier fetch
    let tip = run_git(&work, &["rev-parse", "HEAD"]);
    run_git(&work, &["update-ref", "refs/remotes/origin/main", &tip]);
    let location = git.open(&work).unwrap();
    let said = no_launch(|| git.fetch_noticing(&location, None, &Cancel::new(), None))
        .unwrap_or_else(|error| panic!("the fetch failed: {error:#}"));
    let said = said.join("\n");
    let list = refs_of(&work);
    if work.join(".GIT").exists() {
        assert!(said.contains("1 reference was not kept") && said.contains("refs/remotes/origin/Main"), "{said}");
    } else {
        // the file system tells capitals apart: both names have a file of their own, and nothing is left out
        assert!(said.is_empty() && list.contains("refs/remotes/origin/Main "), "{said}\n{list}");
    }
    for odd in ["a<b", "aux", "x|y"] {
        assert!(list.contains(&format!("refs/remotes/origin/{odd} ")), "refs/remotes/origin/{odd} is missing:\n{list}");
    }
    assert!(list.contains("refs/remotes/origin/main "), "{list}");
}

/// With a `reference-transaction` hook a fetch leaves out only what the hook cannot be told of: names that no file can have here,
/// and `Main` beside `main` where they are one file. All of them are named, and a fetch without the hook brings them.
#[test]
fn with_a_hook_only_the_names_that_cannot_be_files_are_left_out() {
    gated!();
    let scratch = Scratch::new("refnames_hook");
    let (server, bare) = serve_odd("refnames-hook", &scratch);
    run_git(&bare, &["update-ref", "refs/heads/plain", "main"]);
    let address = format!("http://127.0.0.1:{}/refnames-hook.git", server.port);
    let git = engine_with_hooks();
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &address]);
    let hook = work.join(".git").join("hooks").join("reference-transaction");
    harness::write_hook(
        &work.join(".git"),
        "reference-transaction",
        "#!/bin/sh\ncat >>\"$(dirname \"$0\")/../heard\"\n",
    );
    let location = git.open(&work).unwrap();
    let said = git
        .fetch_noticing(&location, None, &Cancel::new(), None)
        .unwrap_or_else(|error| panic!("the fetch failed: {error:#}"))
        .join("\n");
    let mut left_out: Vec<&str> = if cfg!(windows) { vec!["a<b", "aux", "x|y"] } else { Vec::new() };
    if work.join(".GIT").exists() {
        left_out.extend(["Main", "main"]);
    }
    let heard = std::fs::read_to_string(work.join(".git").join("heard")).unwrap();
    let list = refs_of(&work);
    for name in ODD.iter().chain(&["plain"]) {
        let full = format!("refs/remotes/origin/{name}");
        let is_left_out = left_out.contains(name);
        assert_eq!(said.contains(&full), is_left_out, "{name}: {said}");
        assert_eq!(list.contains(&format!("{full} ")), !is_left_out, "{name}:\n{list}");
        assert_eq!(heard.contains(&format!(" {full}\n")), !is_left_out, "{name}:\n{heard}");
    }
    std::fs::remove_file(&hook).unwrap();
    let said = git.fetch_noticing(&location, None, &Cancel::new(), None).unwrap();
    assert!(said.is_empty(), "{said:?}");
    let list = refs_of(&work);
    for name in ODD.iter().chain(&["plain"]) {
        assert!(list.contains(&format!("refs/remotes/origin/{name} ")), "{name} is missing:\n{list}");
    }
}
