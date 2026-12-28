//! G2 fix round, History: D10 (commits in another encoding) and D12 (a dangling remote HEAD must not refuse the list of
//! unpublished commits) must equal what Git answers, with no program started by the built-in engine.

mod common;

use common::{Sandbox, oracle, run};
use sgd_core::{Commit, Git};
use std::io::Write;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

/// Feeds raw bytes to `git fast-import` (messages in another encoding are not text).
fn fast_import(checkout: &Path, stream: &[u8]) {
    let mut command = common::command();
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

fn rows(commits: &[Commit]) -> String {
    commits.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join("\n")
}

fn pages(git: &Git, checkout: &Path, search: Option<&str>) -> String {
    let location = git.open(checkout).expect("open");
    let tip = run(checkout, &["rev-parse", "main"]).trim().to_string();
    let result = match search {
        Some(search) => git.history_search_page(&location, &tip, search, 0, 50),
        None => git.history_page(&location, &tip, 0, 50),
    }
    .unwrap_or_else(|error| panic!("{search:?}: {error:#}"));
    rows(&result.items)
}

/// The same page as Git lists it. The words and patterns of a search are those the app asks Git for.
fn gits_pages(checkout: &Path, search: Option<&str>) -> String {
    let tip = run(checkout, &["rev-parse", "main"]).trim().to_string();
    let criteria = match search {
        // History-search patterns from the engine (history_arguments): to be written out at the removal.
        Some(search) => {
            let git = native();
            git.history_arguments(&git.open(checkout).expect("open"), &tip, Some(search)).expect("the search")
        }
        None => vec![tip],
    };
    let mut args = vec!["--max-count=50"];
    args.extend(criteria.iter().map(String::as_str));
    rows(&oracle::log(checkout, &args).unwrap())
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
        b"Caf\xe9 au lait\n\nThe body, as Jos\xe9 said",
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
    let want = gits_pages(&path, None);
    let got = pages(&built_in, &path, None);
    assert_eq!(want, got);
    assert!(got.contains("Café au lait") && got.contains("José"), "{got}");
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
    for query in ["café", "quoted", "au lait", "stray", "José"] {
        let want = gits_pages(&path, Some(query));
        assert!(!want.is_empty(), "Git finds nothing for {query:?}");
        assert_eq!(want, pages(&built_in, &path, Some(query)), "the search {query:?}");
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

/// D12: Git skips a remote-tracking symbolic reference whose target is gone; so does the built-in read.
#[test]
fn d12_a_dangling_remote_head_does_not_refuse_the_unpublished_commits() {
    let sandbox = Sandbox::new("g2_d12");
    let path = remote_tracking(&sandbox);
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let range = built_in.list_unpublished_commits(&location, 50).unwrap_or_else(|e| panic!("{e:#}"));
    let want = format!("{:?}", oracle::unpublished(&path, 50));
    let got = format!("{range:?}");
    assert_eq!(want, got);
    assert!(got.contains("second, not published") && !got.contains("first"), "{got}");
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

/// Git stops with an error where a commit is missing. History ended there without a word, and the files of the commit above
/// were all shown as added. An undo does not take that commit for the first one either.
#[test]
fn a_missing_parent_is_an_error_like_gits() {
    let sandbox = Sandbox::new("missing_parent");
    let repo = sandbox.init("repo");
    for text in ["one\n", "two\n"] {
        sandbox.write(&repo, "a.txt", text);
        sandbox.commit(&repo, text.trim());
    }
    let id = |name: &str| run(&repo, &["rev-parse", name]).trim().to_string();
    let (head, missing) = (id("HEAD"), id("HEAD~1"));
    std::fs::remove_file(repo.join(".git/objects").join(&missing[..2]).join(&missing[2..])).unwrap();
    let mut wrong = Vec::new();
    if let Ok(history) = oracle::log(&repo, &[&head]) {
        wrong.push(format!("Git shows a history: {history:?}"));
    }
    if let Ok(files) = oracle::commit_files(&repo, &head, None) {
        wrong.push(format!("Git lists the files: {files:?}"));
    }
    let git = native();
    let at = git.open(&repo).unwrap();
    if let Ok(history) = git.history_page(&at, &head, 0, 50) {
        wrong.push(format!("the engine shows a history: {history:?}"));
    }
    if let Ok(files) = git.commit_files(&at, &head, None) {
        wrong.push(format!("the engine lists the files: {files:?}"));
    }
    let git = native();
    let undone = git.undo_commit(&git.open(&repo).unwrap(), "main", &head);
    let main = run(&repo, &["for-each-ref", "--format=%(objectname)", "refs/heads/main"]);
    if undone.is_ok() || main.trim() != head {
        wrong.push(format!("the undo: {undone:?}, main is at {main:?}"));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The boundary of a shallow clone names parents that are not there, and is no damage: History ends there and its files are
/// shown as added, as with Git, in a linked worktree too. A grafted repository is still refused for its grafts, by the name
/// of what is not followed and not as one with a missing commit.
#[test]
fn a_shallow_boundary_and_a_graft_are_no_damage() {
    let sandbox = Sandbox::new("shallow_boundary");
    let full = sandbox.init("full");
    for number in 1..=4 {
        sandbox.write(&full, "a.txt", &format!("{number}\n"));
        sandbox.commit(&full, &format!("commit {number}"));
    }
    let address =
        format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, full.display().to_string().replace('\\', "/"));
    for depth in 1..=2usize {
        let name = format!("shallow{depth}");
        run(&sandbox.root, &["clone", "--quiet", "--depth", &depth.to_string(), &address, &name]);
        let shallow = sandbox.path(&[&name]);
        let linked = sandbox.path(&[&format!("linked{depth}")]);
        run(&shallow, &["worktree", "add", "--quiet", "--detach", linked.to_str().unwrap()]);
        for checkout in [&shallow, &linked] {
            let id = |name: &str| run(checkout, &["rev-parse", name]).trim().to_string();
            let (head, boundary) = (id("HEAD"), id(if depth == 1 { "HEAD" } else { "HEAD~1" }));
            let theirs = (
                oracle::log(checkout, &["--max-count=50", &head]).unwrap(),
                oracle::commit_files(checkout, &boundary, None).unwrap(),
            );
            let git = native();
            let at = git.open(checkout).unwrap();
            let history = git.history_page(&at, &head, 0, 50).unwrap();
            let ours = (history.items, git.commit_files(&at, &boundary, None).unwrap());
            assert_eq!(theirs, ours, "depth {depth}, {}", checkout.display());
            assert_eq!(ours.0.len(), depth);
            assert_eq!(ours.1[0].code, 'A');
        }
    }
    let ids = run(&full, &["rev-list", "HEAD"]);
    let ids: Vec<&str> = ids.lines().collect();
    std::fs::write(full.join(".git/info/grafts"), format!("{} {}\n", ids[0], ids[2])).unwrap();
    let git = native();
    let error = git.history_page(&git.open(&full).unwrap(), "HEAD", 0, 50).expect_err("a graft");
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
    assert!(format!("{error:#}").contains("grafted"), "{error:#}");
}
