//! Goes with the command route: these tests are about that route, or need the old mixed mode, a command Git whose reads go
//! in-process. That mode declines in a process where the built-in engine has run, so they stand in a program of their own.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, Progress, ReadOptions, ReadRoute, RepositoryStatus, RunOptions, is_cancelled};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

/// Reads the status both ways and compares; returns whether the in-process route answered.
fn assert_equivalent(git: &Git, checkout: &Path) -> bool {
    let location = git.open(checkout).expect("open");
    let read = git.status(&location).expect("status");
    let native = git.last_route("status") == Some("native");
    let command = common::oracle::workspace_status(checkout).expect("git status");
    assert_eq!(describe(&command), describe(&read), "the public read must agree with Git whichever route it takes");
    native
}

#[test]
fn declines_rather_than_differs_for_renames_attributes_and_new_index_formats() {
    let sandbox = Sandbox::new("declines_rather_than_differs");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "old name.txt", "same content for rename detection\nline two\nline three\n");
    sandbox.write(&repo, "sub/.gitattributes", "*.txt text eol=crlf\n");
    sandbox.write(&repo, "sub/x.txt", "x\n");
    sandbox.commit(&repo, "base");
    let git = common::git();
    git.set_read_options(ReadOptions { status: ReadRoute::Native, ..ReadOptions::default() });

    run(&repo, &["mv", "old name.txt", "new name.txt"]);
    assert_equivalent(&git, &repo); // staged rename: native declines, Git pairs it
    run(&repo, &["mv", "new name.txt", "old name.txt"]);

    sandbox.write(&repo, "sub/.gitattributes", "*.txt filter=custom\n");
    assert_equivalent(&git, &repo);

    sandbox.write(&repo, "intent.txt", "intent\n");
    run(&repo, &["add", "--intent-to-add", "intent.txt"]); // index version 3
    assert!(!assert_equivalent(&git, &repo));
}

#[test]
fn route_choice_follows_the_index_header() {
    let sandbox = Sandbox::new("route_choice_follows_the_index_header");
    let repo = sandbox.init("repo");
    for index in 0..50 {
        sandbox.write(&repo, &format!("f{index}.txt"), &format!("{index}\n"));
    }
    sandbox.commit(&repo, "files");
    let git = common::git();
    git.set_read_options(ReadOptions { native_status_entry_limit: 10, ..ReadOptions::default() });
    let location = git.open(&repo).unwrap();
    let opened = git.native_handles_opened();
    git.status(&location).unwrap();
    assert_eq!(git.native_handles_opened(), opened, "above the limit: no native work at all");
    assert_eq!(git.last_route("status"), Some("command"));

    // Under the limit the same read goes in-process.
    git.set_read_options(ReadOptions::default());
    git.status(&location).unwrap();
    assert_eq!(git.last_route("status"), Some("native"));
}

#[test]
fn replace_references_leave_the_stash_list_to_git() {
    let sandbox = Sandbox::new("replace_references_leave_the_stash_list_to_git");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    let first = sandbox.commit(&repo, "First");
    sandbox.write(&repo, "a.txt", "b\n");
    let second = sandbox.commit(&repo, "Second");
    run(&repo, &["replace", &second, &first]);
    sandbox.write(&repo, "a.txt", "c\n");
    run(&repo, &["stash", "push", "--quiet"]);
    let git = common::git();
    let location = git.open(&repo).unwrap();
    assert_eq!(git.stashes(&location).unwrap().len(), 1);
    assert_eq!(git.last_route("stash"), Some("command"));
}

/// The abort of a merge that says what is lost with it: the edition that starts Git has neither the count nor the abort, for
/// that would not look at what was confirmed.
#[test]
fn a_merge_is_not_counted_or_aborted_by_name() {
    let sandbox = Sandbox::new("old_route_abort_merge");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "base\n");
    sandbox.commit(&repo, "base");
    run(&repo, &["switch", "-q", "-c", "side"]);
    sandbox.write(&repo, "a.txt", "side\n");
    sandbox.commit(&repo, "side");
    run(&repo, &["switch", "-q", "main"]);
    sandbox.write(&repo, "a.txt", "main\n");
    sandbox.commit(&repo, "main");
    let merge = common::command().current_dir(&repo).args(["merge", "-q", "side"]).output().expect("start git");
    assert_eq!(merge.status.code(), Some(1), "fixture: a conflict");
    let files =
        || ["a.txt", ".git/index", ".git/MERGE_HEAD", ".git/HEAD"].map(|name| std::fs::read(repo.join(name)).unwrap());
    let (git, start) = (common::git(), files());
    let location = git.open(&repo).expect("open");
    let counted = git.count_lost_with_merge(&location).map(drop);
    for outcome in [counted, git.abort_merge(&location, &["a.txt".into()], None, &Cancel::new()).map(drop)] {
        let error = outcome.unwrap_err();
        assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
        assert!(error.to_string().contains("only the built-in engine"), "{error:#}");
    }
    assert_eq!(files(), start);
}

/// The in-process read of a command Git's instance reports what the command route reports for the same checkout.
#[test]
fn the_in_process_status_reports_what_the_command_route_reports() {
    let sandbox = Sandbox::new("the_in_process_status_reports_what_the_command_route_reports");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "Initial commit");
    sandbox.write(&repo, "a.txt", "edited\n");
    // The edit was made in the second the index was written: such a "racy" file makes the in-process read give way to the
    // command route when the machine is slow. An index stamped later than the file makes the first read a plain one.
    let index = std::fs::File::options().write(true).open(repo.join(".git").join("index")).unwrap();
    index.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
    drop(index);
    let git = common::git();
    let mut options = git.read_options();
    options.status = ReadRoute::Native;
    git.set_read_options(options);
    git.locations().confirmed();
    let location = git.open(&repo).unwrap();
    let read = git.status(&location).unwrap();
    assert_eq!(git.last_route("status"), Some("native"), "the in-process read answered");
    assert_eq!(read.submodule_content, git.status_command(&location).unwrap().submodule_content);
    assert!(!read.submodule_content);
}

// ------------------------------------------------------------ the submodules in the status that Git gives

/// A superproject with one submodule, libs/lib-a.
fn superproject(sandbox: &Sandbox) -> PathBuf {
    let sup = sandbox.init("super");
    sandbox.write(&sup, "README.md", "super\n");
    let library = sup.join("libs").join("lib-a");
    std::fs::create_dir_all(&library).unwrap();
    run(&library, &["init", "--quiet", "--initial-branch=main"]);
    sandbox.write(&library, "src/one.txt", "lib-a one\n");
    sandbox.commit(&library, "Import lib-a");
    sandbox.write(&sup, ".gitmodules", "[submodule \"libs/lib-a\"]\n\tpath = libs/lib-a\n\turl = ../lib-a.git\n");
    sandbox.commit(&sup, "Add the library");
    sup
}

fn command_core() -> Git {
    let git = common::git();
    let mut options = git.read_options();
    options.status = ReadRoute::Command;
    git.set_read_options(options);
    git
}

#[test]
fn without_a_rule_the_status_leaves_the_content_out() {
    let sandbox = Sandbox::new("without_a_rule_the_status_leaves_the_content_out");
    let sup = superproject(&sandbox);
    let git = command_core();
    let location = git.open(&sup).unwrap();
    assert!(git.can_leave_submodule_content(&location));
    assert!(sgd_core::status_arguments(true).iter().all(|argument| *argument != "--ignore-submodules=dirty"));
    assert!(sgd_core::status_arguments(false).contains(&"--ignore-submodules=dirty"));
    // A bare repository has no submodule content to leave out.
    let bare = sandbox.path(&["bare.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", bare.to_str().unwrap()]);
    assert!(git.can_leave_submodule_content(&git.open(&bare).unwrap()));
}

fn a_private_global_configuration_is_the_one_checked_for_ignore_rules(ignore_rule: bool) {
    let sandbox =
        Sandbox::new(&format!("a_private_global_configuration_is_the_one_checked_for_ignore_rules_{ignore_rule}"));
    let sup = superproject(&sandbox);
    sandbox.write(
        &sup,
        "libs/lib-a/src/one.txt",
        "edited inside
",
    );
    let global = sandbox.write(
        &sandbox.root,
        "private.gitconfig",
        &format!(
            "[user]
	name = Core Tests
	email = core-tests@example.invalid
{}",
            if ignore_rule {
                "[diff]
	ignoreSubmodules = all
"
            } else {
                ""
            }
        ),
    );
    // As the self-checks run: a private global file, no system file. Git's own location report then names no system
    // file, so the variables alone must say which files Git reads.
    let git = Git::with_environment(
        common::git_executable(),
        vec![
            ("GIT_CONFIG_GLOBAL".to_string(), global.to_string_lossy().into_owned()),
            ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
        ],
    );
    let mut options = git.read_options();
    options.status = ReadRoute::Command;
    git.set_read_options(options);
    git.locations().confirmed();
    let location = git.open(&sup).unwrap();
    assert_eq!(!git.can_leave_submodule_content(&location), ignore_rule);
    let workspace = git.status_command(&location).unwrap();
    assert_eq!(workspace.submodule_content, ignore_rule);
    assert_eq!(
        git.status_recursive(&location).unwrap().changes.iter().any(|change| change.path == "libs/lib-a"),
        !ignore_rule
    );
    // Git's recursive status agrees: with the rule the submodule's edit is not reported.
    let recursive = run_with_global(&sup, &global, &["status", "--porcelain=v2", "--untracked-files=all", "-z"]);
    assert_eq!(recursive.contains("libs/lib-a"), !ignore_rule);
}

fn run_with_global(directory: &Path, global: &Path, args: &[&str]) -> String {
    common::run_with(&[("GIT_CONFIG_GLOBAL", global.to_str().unwrap()), ("GIT_CONFIG_NOSYSTEM", "1")], directory, args)
}

#[test]
fn a_private_global_configuration_without_a_rule_leaves_the_content_out() {
    a_private_global_configuration_is_the_one_checked_for_ignore_rules(false);
}

#[test]
fn a_private_global_configuration_with_a_rule_reads_gits_own_answer() {
    a_private_global_configuration_is_the_one_checked_for_ignore_rules(true);
}

// ------------------------------------------------------------ the words of a search, for `git log`

/// The words the command route asked `git log` for are those the tests ask it for now (`common/search_words.rs`).
#[test]
fn history_search_arguments() {
    let sandbox = Sandbox::new("history_search_arguments");
    let git = common::git();
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "fix the parser\n");
    let tip = sandbox.commit(&repo, "fix the parser");
    let location = git.open(&repo).unwrap();
    let texts = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    assert_eq!(git.history_arguments(&location, &tip, None).unwrap(), std::slice::from_ref(&tip));
    assert_eq!(git.history_arguments(&location, &tip, Some("  ")).unwrap(), std::slice::from_ref(&tip));
    assert_eq!(git.history_arguments(&location, &tip, Some(&tip[..10])).unwrap(), texts(&["--max-count=1", &tip]));
    let words = git.history_arguments(&location, &tip, Some("fix parser fix")).unwrap();
    assert_eq!(&words[..3], ["--extended-regexp", "--regexp-ignore-case", "--all-match"]);
    assert_eq!(words.len(), 3 + 2 + 1, "repeated words are searched once");
    assert_eq!(words.last().unwrap(), &tip);
    assert!(words[3].starts_with("--grep=fix") && words[4].starts_with("--grep=(parser|"));
    let symbols = git.history_arguments(&location, &tip, Some("*** ???")).unwrap();
    assert_eq!(symbols, texts(&["--fixed-strings", "--regexp-ignore-case", "--grep=*** ???", &tip]));
    // The pattern finds a commit despite one typing mistake.
    let mut args = texts(&["log", "--format=%s"]);
    args.extend(git.history_arguments(&location, &tip, Some("parsre")).unwrap());
    let found = run(&repo, &args.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(found.trim(), "fix the parser");

    let many = "one two three four five six seven eight nine ten eleven twelve thirteen";
    let long = "a".repeat(25);
    for search in [
        "",
        " ",
        &tip,
        &tip[..10],
        "abc1",
        "1234",
        "fix parser fix",
        "Parser PARSER",
        "*** ???",
        "coffee",
        "größe",
        many,
        &long,
    ] {
        let ours = common::search_words::search_words(&repo, &tip, search);
        assert_eq!(ours, git.history_arguments(&location, &tip, Some(search)).unwrap(), "{search:?}");
    }
}

// ------------------------------------------------------------ the runner

#[test]
fn the_version_is_the_first_line_git_prints() {
    let git = common::git();
    assert!(git.read_version().unwrap().starts_with("git version "));
    git.validate_executable().unwrap();
}

const THROTTLE: &str = env!("CARGO_BIN_EXE_simplegit-throttle");

/// Deterministic incompressible bytes (a fixed-seed xorshift), so packs stay big.
fn random_bytes(seed: u64, length: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut data = Vec::with_capacity(length + 8);
    while data.len() < length {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        data.extend_from_slice(&state.to_le_bytes());
    }
    data.truncate(length);
    data
}

fn write_random(sandbox: &Sandbox, repo: &Path, files: usize, bytes: usize) {
    for index in 0..files {
        sandbox.write_bytes(repo, &format!("data/random-{index}.bin"), &random_bytes(7 + index as u64, bytes));
    }
}

fn assert_consistent(repository: &Path) {
    common::run(repository, &["fsck", "--no-progress", "--no-dangling"]);
    let mut locks = Vec::new();
    collect_locks(repository, &mut locks);
    assert!(locks.is_empty(), "lock files left behind: {locks:?}");
}

fn collect_locks(directory: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_locks(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "lock") {
            found.push(path);
        }
    }
}

/// A command for remote.*.uploadpack / receivepack that relays Git's stream in small, paused chunks.
fn throttle(name: &str, input: bool) -> String {
    format!("'{}' {} 16384 40 -- {name}", THROTTLE.replace('\\', "/"), if input { "in" } else { "out" })
}

fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if text.starts_with('/') { format!("file://{text}") } else { format!("file:///{text}") }
}

fn is_gone(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .expect("tasklist");
        !String::from_utf8_lossy(&output.stdout).contains(&format!(" {pid} "))
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| !status.success())
            .unwrap_or(true)
    }
}

/// A remote with a big first commit and a local shallow clone of it, a second big commit waiting on the remote.
/// Returns (remote, local, new tip).
fn fetch_fixture(sandbox: &Sandbox) -> (PathBuf, PathBuf, String) {
    let remote = sandbox.init("remote");
    write_random(sandbox, &remote, 8, 1_000_000);
    sandbox.commit(&remote, "big");
    let local = sandbox.path(&["local"]);
    common::run(
        &sandbox.root,
        &["clone", "--quiet", "--no-checkout", "--depth", "1", &file_url(&remote), local.to_str().unwrap()],
    );
    common::run(&local, &["config", "remote.origin.url", remote.to_str().unwrap()]);
    common::run(&local, &["config", "--unset", "remote.origin.fetch"]);
    common::run(&local, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    for index in 0..12 {
        let mut data = std::fs::read(remote.join("data").join(format!("random-{}.bin", index % 8))).unwrap();
        data.reverse();
        data.truncate(900_000);
        sandbox.write_bytes(&remote, &format!("data/more-{index}.bin"), &data);
    }
    let tip = sandbox.commit(&remote, "more");
    // Keep the pack: index-pack reports "Receiving objects".
    common::run(&local, &["config", "fetch.unpackLimit", "1"]);
    (remote, local, tip)
}

/// The whole tree dies on a cancellation: Git, the shell it starts for `uploadpack` and the throttle program. The
/// throttle writes its process ID where `SIMPLEGIT_THROTTLE_PIDFILE` says, a variable handed to this one instance
/// through `Git::with_environment` (which also proves the per-instance environment reaches the Git process).
#[test]
fn cancelling_a_fetch_ends_the_whole_process_tree() {
    let sandbox = Sandbox::new("cancelling_a_fetch_ends_the_whole_process_tree");
    let (_, local, _) = fetch_fixture(&sandbox);
    common::run(&local, &["config", "remote.origin.uploadpack", &throttle("git-upload-pack", false)]);
    let pid_file = sandbox.path(&["throttle.pid"]);
    let git = Git::with_environment(
        common::git_executable(),
        vec![("SIMPLEGIT_THROTTLE_PIDFILE".to_string(), pid_file.to_string_lossy().into_owned())],
    );
    let location = git.open(&local).unwrap();
    let cancel = Cancel::new();
    let sink = |report: Progress| {
        if report.phase == "Receiving objects" && report.can_cancel && report.percent.is_some_and(|p| p > 0) {
            cancel.cancel();
        }
    };
    let outcome = git.fetch_with_progress(&location, Some(&sink), &cancel, None);
    assert!(outcome.as_ref().err().is_some_and(is_cancelled), "{outcome:?}");

    let pid: u32 = std::fs::read_to_string(&pid_file)
        .expect("the throttle ran with the instance's environment")
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !is_gone(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(is_gone(pid), "the throttle process {pid} is still running after the cancellation");
    assert_consistent(&local.join(".git"));
}

#[test]
fn a_cancelled_run_stops_git_and_its_children_and_reports_a_cancellation() {
    let sandbox = Sandbox::new("a_cancelled_run_stops_git_and_its_children_and_reports_a_cancellation");
    let repo = sandbox.init("repo");
    let git = common::git();
    let cancel = Cancel::new();
    let args = ["-c", "alias.slow=!sleep 30", "slow"];
    let started = Instant::now();
    let error = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(800));
            cancel.cancel();
        });
        git.run_git(&repo, &args, &RunOptions { cancel: Some(cancel.clone()), ..Default::default() }).unwrap_err()
    });
    assert!(is_cancelled(&error), "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(20), "stopping took {:?}", started.elapsed());
}

#[test]
fn input_reaches_the_process_and_a_per_instance_environment_applies_to_it() {
    let sandbox = Sandbox::new("input_reaches_the_process_and_a_per_instance_environment_applies_to_it");
    let repo = sandbox.init("repo");
    let git = common::git();
    let hashed = git
        .run_git(
            &repo,
            &["hash-object", "--stdin"],
            &RunOptions { input: Some(b"hello\n".to_vec()), ..Default::default() },
        )
        .unwrap();
    assert_eq!(hashed.output.trim(), common::run_input(&repo, "hello\n", &["hash-object", "--stdin"]).trim());

    let named = Git::with_environment(
        common::git_executable(),
        vec![
            ("GIT_AUTHOR_NAME".to_string(), "Ivy Instance".to_string()),
            ("GIT_AUTHOR_EMAIL".to_string(), "ivy@example.com".to_string()),
        ],
    );
    let ident = named.run_git(&repo, &["var", "GIT_AUTHOR_IDENT"], &RunOptions::default()).unwrap();
    assert!(ident.output.starts_with("Ivy Instance <ivy@example.com>"), "{}", ident.output);
    // Another instance in the same process is unaffected.
    let other = git.run_git(&repo, &["var", "GIT_AUTHOR_IDENT"], &RunOptions::default()).unwrap();
    assert!(other.output.starts_with("Core Tests <core-tests@example.invalid>"), "{}", other.output);
}
