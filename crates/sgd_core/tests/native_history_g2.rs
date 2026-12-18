//! G2 fix round, History: D10 (commits in another encoding) and D12 (a dangling remote HEAD must not refuse the list of
//! unpublished commits) must equal what Git answers, with no program started by the built-in engine.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, ReadOptions, ReadRoute};
use std::io::Write;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

fn oracle() -> Git {
    let git = common::git();
    git.set_read_options(ReadOptions {
        history: ReadRoute::Command,
        commit_files: ReadRoute::Command,
        ..ReadOptions::default()
    });
    git
}

/// Feeds raw bytes to `git fast-import` (messages in another encoding are not text).
fn fast_import(checkout: &Path, stream: &[u8]) {
    let mut command = std::process::Command::new(common::git_executable());
    command
        .current_dir(checkout)
        .args(["fast-import", "--quiet"])
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().expect("start git");
    child.stdin.take().unwrap().write_all(stream).expect("write to git");
    let output = child.wait_with_output().expect("wait for git");
    assert!(output.status.success(), "fast-import: {}", String::from_utf8_lossy(&output.stderr));
}

/// A commit for a fast-import stream: author and message are raw bytes, `encoding` the header (None: no header).
fn commit(mark: usize, seconds: i64, author: &[u8], message: &[u8], encoding: Option<&str>, parent: bool) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(format!("commit refs/heads/main\nmark :{mark}\nauthor ").as_bytes());
    out.extend_from_slice(author);
    out.extend_from_slice(
        format!(" <a@example.com> {seconds} +0100\ncommitter Ada Example <ada@example.com> {seconds} +0100\n")
            .as_bytes(),
    );
    if let Some(encoding) = encoding {
        out.extend_from_slice(format!("encoding {encoding}\n").as_bytes());
    }
    out.extend_from_slice(format!("data {}\n", message.len()).as_bytes());
    out.extend_from_slice(message);
    out.push(b'\n');
    if parent {
        out.extend_from_slice(format!("from :{}\n", mark - 1).as_bytes());
    }
    out.extend_from_slice(format!("M 100644 inline f{mark}.txt\ndata 2\n{}\n\n", mark % 10).as_bytes());
    out
}

fn pages(git: &Git, checkout: &Path, search: Option<&str>) -> String {
    let location = git.open(checkout).expect("open");
    let tip = run(checkout, &["rev-parse", "main"]).trim().to_string();
    let result = match search {
        Some(search) => git.history_search_page(&location, &tip, search, 0, 50),
        None => git.history_page(&location, &tip, 0, 50),
    }
    .unwrap_or_else(|error| panic!("{search:?}: {error:#}"));
    result.items.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join("\n")
}

/// D10: a commit with an `encoding` header (Latin-1, windows-1252) or with bytes that are not UTF-8 is read as
/// `git log --encoding=UTF-8` shows it, instead of being refused for the whole History.
#[test]
fn d10_commits_in_other_encodings_are_listed_as_git_lists_them() {
    let sandbox = Sandbox::new("g2_d10");
    let path = sandbox.init("repo");
    let mut stream = Vec::new();
    stream.extend(commit(
        1,
        1_700_000_000,
        b"Jos\xe9 Example",
        b"Caf\xe9 au lait\n\nThe body",
        Some("ISO-8859-1"),
        false,
    ));
    stream.extend(commit(2, 1_700_000_100, b"Ada Example", b"A \x93quoted\x94 title", Some("windows-1252"), true));
    stream.extend(commit(3, 1_700_000_200, b"Ada Example", b"Plain UTF-8 \xc3\xa9", None, true));
    stream.extend(commit(4, 1_700_000_300, b"Ada Example", b"No header and a stray \xe9 byte", None, true));
    stream.extend(commit(5, 1_700_000_400, b"Ada Example", b"Header says UTF-8 \xc3\xa9", Some("UTF-8"), true));
    stream.extend(commit(6, 1_700_000_500, b"Ada Example", b"Latin1 alias \xe8", Some("latin1"), true));
    fast_import(&path, &stream);
    run(&path, &["checkout", "--quiet", "-f", "main"]);
    let built_in = native();
    let want = pages(&oracle(), &path, None);
    let got = pages(&built_in, &path, None);
    assert_eq!(want, got);
    assert!(got.contains("Café au lait") && got.contains("José"), "{got}");
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
    for query in ["café", "quoted", "au lait", "stray", "José"] {
        assert_eq!(pages(&oracle(), &path, Some(query)), pages(&built_in, &path, Some(query)), "the search {query:?}");
    }
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

/// D9/D10: a commit in an encoding the built-in engine cannot convert (Git uses iconv) does not refuse the page: it
/// is listed with its text as it is (replacement characters for bytes that are not UTF-8) and a note on its subject;
/// the other commits are listed as Git lists them. A search of the messages, which would match on text that is not
/// converted, is refused by name.
#[test]
fn d10_an_encoding_it_cannot_convert_is_shown_with_a_note_and_not_searched() {
    let sandbox = Sandbox::new("g2_d10_other");
    let path = sandbox.init("repo");
    let mut stream = Vec::new();
    stream.extend(commit(1, 1_700_000_000, b"Ada Example", b"First, plain", None, false));
    stream.extend(commit(2, 1_700_000_100, b"Ada Example", b"Euro \xa4 sign", Some("ISO-8859-15"), true));
    stream.extend(commit(3, 1_700_000_200, b"Ada Example", b"Last, plain", None, true));
    fast_import(&path, &stream);
    run(&path, &["checkout", "--quiet", "-f", "main"]);
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let page = built_in
        .history_page(&location, run(&path, &["rev-parse", "main"]).trim(), 0, 50)
        .expect("one commit in another encoding does not refuse the page");
    let subjects: Vec<&str> = page.items.iter().map(|commit| commit.subject.as_str()).collect();
    assert_eq!(subjects.len(), 3, "{subjects:?}");
    assert_eq!(subjects[0], "Last, plain");
    assert_eq!(subjects[2], "First, plain");
    assert!(subjects[1].starts_with("Euro \u{fffd} sign "), "{subjects:?}");
    assert!(subjects[1].contains("ISO-8859-15") && subjects[1].contains("replacement"), "{subjects:?}");
    let error = built_in
        .history_search_page(&location, run(&path, &["rev-parse", "main"]).trim(), "sign", 0, 50)
        .expect_err("a search over text that is not converted is refused");
    assert!(format!("{error:#}").contains("encoding") || format!("{error:#}").contains("character set"), "{error:#}");
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

fn remote_tracking(sandbox: &Sandbox) -> PathBuf {
    let path = sandbox.init("repo");
    sandbox.write(&path, "a.txt", "one\n");
    sandbox.commit(&path, "first");
    run(&path, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    sandbox.write(&path, "b.txt", "two\n");
    sandbox.commit(&path, "second, not published");
    // `git remote add` plus a fetch would leave `origin/HEAD` pointing at a branch the remote has since deleted.
    run(&path, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/gone"]);
    path
}

fn unpublished(git: &Git, path: &Path) -> String {
    let location = git.open(path).expect("open");
    let range = git.list_unpublished_commits(&location, 50).unwrap_or_else(|e| panic!("{e:#}"));
    format!("{range:?}")
}

/// D12: Git skips a remote-tracking symbolic reference whose target is gone; so does the built-in read.
#[test]
fn d12_a_dangling_remote_head_does_not_refuse_the_unpublished_commits() {
    let sandbox = Sandbox::new("g2_d12");
    let path = remote_tracking(&sandbox);
    let built_in = native();
    let command = common::git();
    command.set_read_options(ReadOptions { sync_tips: ReadRoute::Command, ..ReadOptions::default() });
    let want = unpublished(&command, &path);
    let got = unpublished(&built_in, &path);
    assert_eq!(want, got);
    assert!(got.contains("second, not published") && !got.contains("first"), "{got}");
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}
