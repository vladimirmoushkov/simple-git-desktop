//! `pull_with_progress` without a Git program (T7b, item 4, first half): the fetch of the branch's remote and what
//! `git pull --ff-only --no-rebase` then decides, word for word. Every case makes two clones of one repository, changes
//! both the same way, lets the installed Git pull in one and the engine in the other, and compares the sentences (the tail
//! of Git's text: its fetch report comes first) and the state: HEAD, the references and the working folder. A fast-forward,
//! which has to change the working folder, is refused by name and changes nothing but the fetched references.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

const NO_SYSTEM: [(&str, &str); 1] = [("GIT_CONFIG_NOSYSTEM", "1")];
const FIXED_DATES: [(&str, &str); 2] =
    [("GIT_AUTHOR_DATE", "2026-01-02T03:04:05+0000"), ("GIT_COMMITTER_DATE", "2026-01-02T03:04:05+0000")];

fn native() -> Git {
    common::git_executable();
    let empty = std::env::temp_dir().join(format!("simplegit-pull-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    Git::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Git's pull in `clone`: whether it worked, and what it printed.
fn git_pull(clone: &Path) -> (bool, String) {
    let temp = std::env::temp_dir();
    let output = std::process::Command::new(common::git_executable())
        .arg("-C")
        .arg(clone)
        .current_dir(clone)
        .args(["pull", "--ff-only", "--no-rebase"])
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CEILING_DIRECTORIES", temp.parent().unwrap_or(&temp))
        .output()
        .expect("run git pull");
    let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    (output.status.success(), said.replace("\r\n", "\n").trim().to_string())
}

fn state(clone: &Path) -> String {
    format!(
        "{}\n{}\n{}",
        run(clone, &["rev-parse", "HEAD"]),
        run(clone, &["for-each-ref", "--format=%(refname) %(objectname)"]),
        run(clone, &["status", "--porcelain"])
    )
}

/// One case: `on_server` changes the server's repository, `on_clone` both clones, after they were made.
fn case(name: &str, on_server: impl Fn(&Sandbox, &Path), on_clone: impl Fn(&Path)) -> (bool, String, String, String) {
    let sandbox = Sandbox::new(name);
    let server = sandbox.init("server");
    sandbox.write(&server, "a.txt", "a\n");
    sandbox.commit(&server, "one");
    let oracle = sandbox.path(&["oracle"]);
    let ours = sandbox.path(&["ours"]);
    for clone in [&oracle, &ours] {
        run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&server), &text(clone)]);
    }
    on_server(&sandbox, &server);
    for clone in [&oracle, &ours] {
        on_clone(clone);
    }
    let (worked, said) = git_pull(&oracle);
    let git = native();
    let location = git.open(&ours).unwrap();
    let attempts = Git::cli_attempts_total();
    let outcome = git.pull_with_progress(&location, None, &Cancel::new(), None);
    assert_eq!(Git::cli_attempts_total(), attempts, "{name}: the engine tried the command line");
    assert_eq!(git.processes_started(), 0, "{name}: the engine started a Git program");
    let ours_said = match &outcome {
        Ok(()) => String::new(),
        Err(error) => format!("{error:#}"),
    };
    assert_eq!(worked, outcome.is_ok(), "{name}: Git said {said:?}, the engine {ours_said:?}");
    // the same references afterwards (the fetch wrote them in both), the same HEAD
    let (a, b) = (state(&oracle), state(&ours));
    drop(sandbox);
    (worked, said, ours_said, format!("{a}\n---\n{b}"))
}

fn tail_matches(name: &str, git_said: &str, ours: &str) {
    let ours = ours.replace("\r\n", "\n");
    let ours = ours.trim();
    assert!(git_said.ends_with(ours), "{name}: Git said\n{git_said}\nthe engine said\n{ours}");
}

fn same_state(name: &str, both: &str) {
    let (a, b) = both.split_once("\n---\n").unwrap();
    assert_eq!(a, b, "{name}: the two clones differ afterwards");
}

fn commit_on(sandbox: &Sandbox, repo: &Path, file: &str, message: &str) {
    sandbox.write(repo, file, message);
    sandbox.commit(repo, message);
}

#[test]
fn up_to_date_is_not_an_error() {
    let (worked, _, ours, both) = case("pull_uptodate", |_, _| {}, |_| {});
    assert!(worked && ours.is_empty());
    same_state("up to date", &both);
}

#[test]
fn a_diverged_branch_is_refused_in_git_s_words() {
    let sandbox_files = |sandbox: &Sandbox, server: &Path| commit_on(sandbox, server, "s.txt", "server two");
    let (worked, said, ours, both) = case("pull_diverged", sandbox_files, |clone| {
        std::fs::write(clone.join("l.txt"), "local\n").unwrap();
        run(clone, &["add", "-A"]);
        // the same commit in both clones: the dates are fixed, so the ids are the same (and the two states compare equal)
        run_with(&FIXED_DATES, clone, &["commit", "--quiet", "-m", "local"]);
    });
    assert!(!worked);
    tail_matches("diverged", &said, &ours);
    assert!(ours.contains("fatal: Not possible to fast-forward, aborting."), "{ours}");
    same_state("diverged", &both);
}

#[test]
fn a_branch_with_no_tracking_information_says_so() {
    let (worked, said, ours, both) = case(
        "pull_nottracking",
        |_, _| {},
        |clone| {
            run(clone, &["branch", "--unset-upstream"]);
        },
    );
    assert!(!worked);
    tail_matches("no tracking", &said, &ours);
    same_state("no tracking", &both);
}

#[test]
fn a_merge_reference_the_server_does_not_have_is_named() {
    let (worked, said, ours, both) = case(
        "pull_missingref",
        |_, _| {},
        |clone| {
            run(clone, &["config", "branch.main.merge", "refs/heads/nope"]);
        },
    );
    assert!(!worked);
    tail_matches("missing ref", &said, &ours);
    same_state("missing ref", &both);
}

#[test]
fn a_detached_head_is_not_a_branch() {
    let (worked, said, ours, both) = case(
        "pull_detached",
        |_, _| {},
        |clone| {
            run(clone, &["checkout", "--quiet", "--detach"]);
        },
    );
    assert!(!worked);
    tail_matches("detached", &said, &ours);
    same_state("detached", &both);
}

#[test]
fn several_merge_references_cannot_be_fast_forwarded() {
    let (worked, said, ours, both) = case(
        "pull_several",
        |_, server| {
            run(server, &["branch", "other"]);
        },
        |clone| {
            run(clone, &["config", "--add", "branch.main.merge", "refs/heads/other"]);
        },
    );
    assert!(!worked);
    tail_matches("several", &said, &ours);
    same_state("several", &both);
}

/// Git moves the working folder; the engine does not do that yet and says so by name, leaving HEAD and the files as they
/// were (the fetch has written `origin/main` in both clones).
#[test]
fn a_fast_forward_is_refused_by_name_and_changes_only_the_fetched_references() {
    let sandbox = Sandbox::new("pull_ff");
    let server = sandbox.init("server");
    sandbox.write(&server, "a.txt", "a\n");
    sandbox.commit(&server, "one");
    let ours = sandbox.path(&["ours"]);
    run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&server), &text(&ours)]);
    commit_on(&sandbox, &server, "b.txt", "two");
    let before = run(&ours, &["rev-parse", "HEAD"]);
    let git = native();
    let location = git.open(&ours).unwrap();
    let error = git.pull_with_progress(&location, None, &Cancel::new(), None).unwrap_err();
    let said = format!("{error:#}");
    assert!(
        said.contains("not built into Simple Git Desktop yet") && sgd_core::unsupported(&error).is_some(),
        "{said}"
    );
    // the refusal says the fetch happened, which branch it updated and what to do now
    assert!(said.contains("The fetch did update origin/main."), "{said}");
    assert!(said.contains("merge --ff-only origin/main"), "{said}");
    assert_eq!(run(&ours, &["rev-parse", "HEAD"]), before, "HEAD moved");
    assert!(!ours.join("b.txt").exists(), "the working folder changed");
    assert_eq!(
        run(&ours, &["rev-parse", "origin/main"]),
        run(&server, &["rev-parse", "main"]),
        "the fetch did not happen"
    );
    let _ = PathBuf::new();
}
