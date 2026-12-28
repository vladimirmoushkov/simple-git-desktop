//! The in-process first History pages, and the in-process answer to a search for a commit ID, must equal `git log`
//! (order, parents, author, date, subject). Port of `HistoryTests.cs` (its date and subject cases are unit tests in
//! `native.rs`).

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Commit, Git};
use std::path::{Path, PathBuf};

fn git_log(repo: &Path, tip: &str, count: usize) -> String {
    run(
        repo,
        &[
            "-c",
            "core.quotepath=false",
            "log",
            "-z",
            "--no-notes",
            "--format=%H%x00%P%x00%an%x00%aI%x00%s",
            "--encoding=UTF-8",
            &format!("--max-count={count}"),
            tip,
            "--",
        ],
    )
}

fn describe(commits: &[Commit]) -> String {
    commits
        .iter()
        .map(|c| format!("{}\0{}\0{}\0{}\0{}\0", c.id, c.parents.join(" "), c.author, c.date, c.subject))
        .collect()
}

fn assert_history(git: &Git, repo: &Path, pages: usize, page_size: usize) {
    let location = git.open(repo).unwrap();
    let tip = run(repo, &["rev-parse", "HEAD"]).trim().to_string();
    let mut commits = Vec::new();
    let mut native_pages = 0;
    for page in 0..pages {
        let read = git.history_page(&location, &tip, page, page_size).unwrap();
        if git.last_route("history") == Some("native") {
            native_pages += 1;
        }
        commits.extend(read.items);
        if !read.has_next {
            break;
        }
    }
    let expected = git_log(repo, &tip, commits.len());
    assert_eq!(expected.trim_end_matches('\0'), describe(&commits).trim_end_matches('\0'));
    assert!(native_pages > 0, "the in-process walk really answered");
}

#[test]
fn merges_equal_dates_clock_skew_and_odd_messages_match_git_log() {
    let sandbox = Sandbox::new("merges_equal_dates_clock_skew_and_odd_messages");
    let repo = sandbox.init("repo");
    let mut counter = 0;
    // The committer date goes only to the Git process that commits (never the test process's environment).
    let mut commit = |date: i64, message: &str, author: Option<&str>, file: &str| {
        sandbox.write(&repo, file, &format!("{counter}\n"));
        counter += 1;
        run(&repo, &["add", file]);
        let message_file = sandbox.path(&[&format!("message-{counter}.txt")]);
        std::fs::write(&message_file, message).unwrap();
        let committed = format!("{date} -0700");
        run_with(
            &[("GIT_COMMITTER_DATE", &committed)],
            &repo,
            &[
                "-c",
                &format!("user.name={}", author.unwrap_or("A U Thor")),
                "commit",
                "--quiet",
                "--cleanup=verbatim",
                "--allow-empty-message",
                &format!("--date={date} +0530"),
                "-F",
                message_file.to_str().unwrap(),
            ],
        );
    };

    commit(1_600_000_000, "root", None, "f.txt");
    for index in 0..30 {
        commit(1_600_000_100 + index * 10, &format!("line {index}\n\nbody"), None, "f.txt");
    }
    commit(
        1_600_001_000,
        "\n\n  leading blank lines and indent  \nsecond line of the subject\t\n\nbody\n",
        None,
        "f.txt",
    );
    commit(1_600_001_000, "same date as the previous commit\r\nwith CRLF\r\n\r\nbody", None, "f.txt");
    commit(1_600_000_500, "clock skew: older than its parent", None, "f.txt");
    commit(1_600_001_100, "", Some("Ünïcødé Äuthor"), "f.txt");
    let main = run(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    for branch in 0..3 {
        run(&repo, &["checkout", "--quiet", "-b", &format!("b{branch}"), &format!("{main}~{}", 5 + branch * 3)]);
        for index in 0..6 {
            commit(
                1_600_000_200 + branch * 50 + index * 37,
                &format!("branch {branch} commit {index}"),
                None,
                &format!("b{branch}.txt"),
            );
        }
    }
    run(&repo, &["checkout", "--quiet", "main"]);
    run_with(&[("GIT_COMMITTER_DATE", "1600002000 +0000")], &repo, &["merge", "--quiet", "--no-edit", "b0"]);
    run_with(
        &[("GIT_COMMITTER_DATE", "1600002000 +0000")],
        &repo,
        &["merge", "--quiet", "--no-edit", "-s", "ours", "b1", "b2"],
    );
    for index in 0..5 {
        commit(1_600_002_000, &format!("after merges {index} (same date as the merges)"), None, "f.txt");
    }

    let git = common::native([]);
    assert_history(&git, &repo, 2, 200);
    assert_history(&git, &repo, 4, 7); // pages cross the in-process/`git log --skip` boundary only past 256
}

fn fixture(tier: &str) -> PathBuf {
    let root = std::env::var_os("SIMPLE_GIT_DESKTOP_SCALE_FIXTURES")
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../artifacts/fixtures"));
    root.join(tier).join("repo")
}

/// Read-only on the generated scale fixtures; skipped when they are not present. Two pages of 200 cross the
/// in-process limit (256): the second page comes from `git log --skip`.
fn fixture_first_pages_match_git_log(tier: &str) {
    let repo = fixture(tier);
    if !repo.is_dir() {
        eprintln!("skipped: fixture {} is not present", repo.display());
        return;
    }
    assert_history(&common::native([]), &repo, 2, 200);
}

#[test]
fn fixture_first_pages_match_git_log_medium() {
    fixture_first_pages_match_git_log("medium");
}

#[test]
fn fixture_first_pages_match_git_log_large() {
    fixture_first_pages_match_git_log("large");
}

#[test]
fn search_by_commit_id_matches_rev_parse_and_git_log_without_a_process() {
    let sandbox = Sandbox::new("search_by_commit_id");
    let repo = sandbox.init("repo");
    let mut ids = Vec::new();
    for index in 0..12 {
        sandbox.write(&repo, "f.txt", &format!("{index}\n"));
        run(&repo, &["add", "f.txt"]);
        run(&repo, &["commit", "--quiet", "-m", &format!("commit {index}\n\nbody {index}")]);
        ids.push(run(&repo, &["rev-parse", "HEAD"]).trim().to_string());
    }
    // A branch named like another commit's abbreviated ID: Git resolves the ref first, and so must the search.
    let shadowed = ids[2][..8].to_string();
    run(&repo, &["branch", &shadowed, &ids[9]]);
    // An annotated tag's own ID peels to its commit (^{commit}).
    run(&repo, &["tag", "-a", "-m", "annotated", "v1", &ids[5]]);
    let tag_object = run(&repo, &["rev-parse", "v1"]).trim().to_string();

    let git = common::native([]);
    let location = git.open(&repo).unwrap();
    let tip = ids.last().unwrap().clone();
    // The first History page reads Git's version and locations once per instance, as the app does when it opens.
    git.history_page(&location, &tip, 0, 1).unwrap();
    for query in [
        ids[3].clone(),
        ids[4][..10].to_string(),
        ids[7][..7].to_uppercase(),
        shadowed.clone(),
        tag_object[..12].to_string(),
    ] {
        let resolved =
            run(&repo, &["rev-parse", "--verify", "--quiet", &format!("{query}^{{commit}}")]).trim().to_string();
        let expected = git_log(&repo, &resolved, 1);
        let started = git.processes_started();
        let page = git.history_search_page(&location, &tip, &query, 0, 200).unwrap();
        assert_eq!(expected.trim_end_matches('\0'), describe(&page.items).trim_end_matches('\0'), "{query}");
        assert_eq!(git.last_route("history"), Some("native"), "answered in-process: {query}");
        assert_eq!(git.processes_started(), started, "no process for {query}");
    }
    let page = git.history_search_page(&location, &tip, &shadowed, 0, 200).unwrap();
    assert_eq!(page.items[0].id, ids[9]);
    // Not an object: the messages are searched (in-process too).
    let page = git.history_search_page(&location, &tip, "deadbeef00", 0, 200).unwrap();
    assert_eq!(git.last_route("history"), Some("native"));
    assert!(page.items.is_empty());
}

#[test]
fn search_by_words_matches_every_word_with_one_typing_mistake() {
    let sandbox = Sandbox::new("search_by_words");
    let repo = sandbox.init("repo");
    for message in ["Fix the parser crash", "Add a parser", "Fixes for the crash handler", "Unrelated change"] {
        sandbox.write(&repo, "f.txt", &format!("{message}\n"));
        sandbox.commit(&repo, message);
    }
    let git = common::native([]);
    let location = git.open(&repo).unwrap();
    let tip = run(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    let subjects = |search: &str| -> Vec<String> {
        git.history_search_page(&location, &tip, search, 0, 200).unwrap().items.into_iter().map(|c| c.subject).collect()
    };
    assert_eq!(subjects("crash"), ["Fixes for the crash handler", "Fix the parser crash"]);
    assert_eq!(subjects("PARSER crash"), ["Fix the parser crash"]);
    assert_eq!(subjects("parsr"), ["Add a parser", "Fix the parser crash"]); // one letter missing
    assert_eq!(
        subjects("  "),
        ["Unrelated change", "Fixes for the crash handler", "Add a parser", "Fix the parser crash"]
    );
    assert!(subjects("--").is_empty()); // no words: the text itself, fixed and ignoring case
}
