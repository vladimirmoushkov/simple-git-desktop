//! Wave 2 of the built-in History: pages past the first 256 commits, the message search, the files of a commit (root,
//! merge, explicit parent, renames, type changes, submodule pointers, bare and shallow repositories) and the names a
//! tip can have must equal what `git log`, `git diff` and `git rev-parse` answer (the oracle, with its in-process routes
//! switched off), and the built-in engine starts no program.

mod common;

use common::{Sandbox, oracle, run, run_input};
use sgd_core::Git;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

/// A history of `count` commits written through `git fast-import`: dates that repeat (several commits per second,
/// merges whose parents share a date), two side branches merged back, and a few messages with a body.
fn long_history(sandbox: &Sandbox, count: usize) -> PathBuf {
    let path = sandbox.init("repo");
    let mut stream = String::new();
    let mut mark = 0usize;
    let mut main_tip: Option<usize> = None;
    let mut side_tip: Option<usize> = None;
    for number in 0..count {
        mark += 1;
        // Several commits share a second; every 7th goes to the side branch, every 25th merges it back.
        let seconds = 1_700_000_000 + (number / 3) as i64;
        let message = if number % 11 == 0 {
            format!("Commit {number}\n\nThe body of commit {number} mentions Gradle and refactoring.")
        } else {
            format!("Commit {number} touches module{}", number % 5)
        };
        let on_side = number % 7 == 3;
        let branch = if on_side { "refs/heads/side" } else { "refs/heads/main" };
        stream.push_str(&format!("commit {branch}\nmark :{mark}\n"));
        stream.push_str(&format!("author Ada Example <ada@example.com> {seconds} +0100\n"));
        stream.push_str(&format!("committer Ada Example <ada@example.com> {seconds} +0100\n"));
        stream.push_str(&format!("data {}\n{message}\n", message.len()));
        let (own_tip, other_tip) = if on_side { (side_tip, main_tip) } else { (main_tip, side_tip) };
        if let Some(parent) = own_tip.or(other_tip) {
            stream.push_str(&format!("from :{parent}\n"));
        }
        if !on_side
            && number % 25 == 24
            && let Some(side) = side_tip
        {
            stream.push_str(&format!("merge :{side}\n"));
        }
        stream.push_str(&format!(
            "M 100644 inline f{}.txt\ndata {}\n{number}\n",
            number % 40,
            number.to_string().len()
        ));
        if on_side {
            side_tip = Some(mark);
        } else {
            main_tip = Some(mark);
        }
        stream.push('\n');
    }
    run_input(&path, &stream, &["fast-import", "--quiet"]);
    run(&path, &["checkout", "--quiet", "-f", "main"]);
    path
}

fn pages(git: &Git, checkout: &Path, tip: &str, search: Option<&str>, page_size: usize) -> Vec<String> {
    let location = git.open(checkout).expect("open");
    let mut text = Vec::new();
    for page in 0..40 {
        let result = match search {
            Some(search) => git.history_search_page(&location, tip, search, page, page_size),
            None => git.history_page(&location, tip, page, page_size),
        }
        .unwrap_or_else(|error| panic!("page {page}: {error:#}"));
        text.push(format!(
            "{page}:{}:{}",
            result.has_next,
            result.items.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join("|")
        ));
        if !result.has_next {
            break;
        }
    }
    text
}

/// The same pages as `git log` lists them.
fn gits_pages(checkout: &Path, tip: &str, search: Option<&str>, page_size: usize) -> Vec<String> {
    let criteria = match search.map(str::trim) {
        None => vec![tip.to_string()],
        // A commit ID names the one commit.
        Some(search) if sgd_core::looks_like_commit_id(search) => {
            let id = oracle::id(checkout, &format!("{search}^{{commit}}")).expect("the searched commit");
            vec!["--max-count=1".to_string(), id]
        }
        // History-search patterns from the engine (history_arguments): to be written out at the removal.
        Some(search) => {
            let git = native();
            git.history_arguments(&git.open(checkout).expect("open"), tip, Some(search)).expect("the search")
        }
    };
    let mut text = Vec::new();
    for page in 0..40 {
        let (max, skip) = (format!("--max-count={}", page_size + 1), format!("--skip={}", page * page_size));
        let mut args = vec![max.as_str(), skip.as_str()];
        args.extend(criteria.iter().map(String::as_str));
        let mut commits = oracle::log(checkout, &args).expect("git log");
        let has_next = commits.len() > page_size;
        commits.truncate(page_size);
        text.push(format!(
            "{page}:{has_next}:{}",
            commits.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join("|")
        ));
        if !has_next {
            break;
        }
    }
    text
}

/// A page that lists no commit compares nothing.
fn holds_commits(pages: &[String]) -> bool {
    pages.first().is_some_and(|page| page.contains("Commit {"))
}

#[test]
fn pages_past_256_commits_match_git_including_merges_and_equal_dates() {
    let sandbox = Sandbox::new("w2_history_paging");
    let path = long_history(&sandbox, 900);
    let tip = run(&path, &["rev-parse", "HEAD"]).trim().to_string();
    let built_in = native();
    let want = gits_pages(&path, &tip, None, 200);
    assert!(holds_commits(&want), "{want:?}");
    let got = pages(&built_in, &path, &tip, None, 200);
    assert!(want.len() >= 4, "{}", want.len());
    assert_eq!(want, got);
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
    // Another page size, so the boundaries fall elsewhere.
    assert_eq!(gits_pages(&path, &tip, None, 77), pages(&built_in, &path, &tip, None, 77));
    // From the side branch's tip as well.
    let side = run(&path, &["rev-parse", "side"]).trim().to_string();
    assert_eq!(gits_pages(&path, &side, None, 150), pages(&built_in, &path, &side, None, 150));
}

#[test]
fn the_message_search_matches_what_git_log_grep_finds() {
    let sandbox = Sandbox::new("w2_history_search");
    let path = long_history(&sandbox, 400);
    let tip = run(&path, &["rev-parse", "HEAD"]).trim().to_string();
    let built_in = native();
    for query in [
        "module3",
        "MODULE3",
        "commit 10",
        "gradle",
        "gradel",
        "gradlle",
        "grdle",
        "refactoring gradle",
        "refactorin gradel",
        "touches module4 commit",
        "mentions",
        "commit 1",
        "zzzz nothing",
        "!!",
        "touchs",
        "tuoches",
        "Ada",
        "ada@example.com",
        "the body of commit 22",
    ] {
        let want = gits_pages(&path, &tip, Some(query), 50);
        // (the search reads messages only: two of the queries are no words of any, two name the author)
        let found = !matches!(query, "zzzz nothing" | "!!" | "Ada" | "ada@example.com");
        assert_eq!(holds_commits(&want), found, "{query:?}");
        let got = pages(&built_in, &path, &tip, Some(query), 50);
        assert_eq!(want, got, "the search {query:?}");
    }
    // A commit ID, whole and shortened.
    let id = run(&path, &["rev-parse", "HEAD~5"]).trim().to_string();
    for query in [id.clone(), id[..10].to_string()] {
        assert_eq!(gits_pages(&path, &tip, Some(&query), 50), pages(&built_in, &path, &tip, Some(&query), 50));
    }
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

fn files(git: &Git, checkout: &Path, commit: &str, parent: Option<&str>) -> String {
    let location = git.open(checkout).expect("open");
    match git.commit_files(&location, commit, parent) {
        Ok(files) => files.iter().map(|f| format!("{f:?}")).collect::<Vec<_>>().join("\n"),
        Err(error) => format!("error: {error:#}"),
    }
}

fn assert_files_same(checkout: &Path, commit: &str, parent: Option<&str>, what: &str) {
    let built_in = native();
    let files_of_git = oracle::commit_files(checkout, commit, parent).expect("git diff-tree");
    assert!(!files_of_git.is_empty(), "{what}: nothing to compare");
    let want = files_of_git.iter().map(|f| format!("{f:?}")).collect::<Vec<_>>().join("\n");
    let got = files(&built_in, checkout, commit, parent);
    assert_eq!(want, got, "{what}");
    assert!(!got.starts_with("error"), "{what}: {got}");
    assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
}

const TEXT: &str = "line one of the file\nline two of the file\nline three of the file\nline four of the file\n";

#[test]
fn the_files_of_a_commit_match_git_for_roots_merges_renames_and_type_changes() {
    let sandbox = Sandbox::new("w2_commit_files");
    let origin = sandbox.init("origin");
    sandbox.write(&origin, "lib.txt", "one\n");
    sandbox.commit(&origin, "one");
    let path = sandbox.init("repo");
    sandbox.write(&path, "old name.txt", TEXT);
    sandbox.write(&path, "mod.txt", &format!("{TEXT}more\n"));
    sandbox.write(&path, "gone.txt", "gone\n");
    sandbox.write(&path, "plain.txt", "plain\n");
    let root = sandbox.commit(&path, "root");
    assert_files_same(&path, &root, None, "a root commit");
    run(&path, &["mv", "old name.txt", "new name.txt"]);
    sandbox.write(&path, "mod.txt", &format!("{TEXT}more\nmodified\n"));
    run(&path, &["rm", "--quiet", "gone.txt"]);
    sandbox.write(&path, "added.txt", "added\n");
    let second = sandbox.commit(&path, "rename, modify, delete, add");
    assert_files_same(&path, &second, None, "an exact rename with other changes");
    // An inexact rename.
    std::fs::create_dir_all(path.join("dir")).unwrap();
    run(&path, &["mv", "new name.txt", "dir/renamed.txt"]);
    sandbox.write(&path, "dir/renamed.txt", &format!("{TEXT}appended line\n"));
    let third = sandbox.commit(&path, "inexact rename");
    assert_files_same(&path, &third, None, "an inexact rename");
    assert_files_same(&path, &third, Some(&root), "against an explicit older parent");
    // A merge: the first parent by default, and each parent explicitly.
    run(&path, &["checkout", "--quiet", "-b", "side", &root]);
    sandbox.write(&path, "side.txt", "side\n");
    let side = sandbox.commit(&path, "side");
    run(&path, &["checkout", "--quiet", "main"]);
    run(&path, &["merge", "--quiet", "--no-ff", "-m", "merge", "side"]);
    let merge = run(&path, &["rev-parse", "HEAD"]).trim().to_string();
    assert_files_same(&path, &merge, None, "a merge against its first parent");
    assert_files_same(&path, &merge, Some(&side), "a merge against its second parent");
    // A type change and a submodule pointer.
    let id = common::run_input(&path, "plain.txt", &["hash-object", "-w", "--stdin"]);
    run(&path, &["update-index", "--cacheinfo", &format!("120000,{},plain.txt", id.trim())]);
    // (without `add -A`, which would put the file back)
    run(&path, &["commit", "--quiet", "-m", "a link"]);
    let typed = run(&path, &["rev-parse", "HEAD"]).trim().to_string();
    assert_files_same(&path, &typed, None, "a type change");
    run(&path, &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", origin.to_str().unwrap(), "sub"]);
    let with_submodule = sandbox.commit(&path, "submodule");
    assert_files_same(&path, &with_submodule, None, "a submodule added");
    sandbox.write(&origin, "lib.txt", "two\n");
    sandbox.commit(&origin, "two");
    run(&path.join("sub"), &["pull", "--quiet", "origin", "HEAD"]);
    let bumped = sandbox.commit(&path, "bump");
    assert_files_same(&path, &bumped, None, "a submodule pointer moved");
}

#[test]
fn bare_and_shallow_repositories_are_read_like_git_reads_them() {
    let sandbox = Sandbox::new("w2_bare_shallow");
    let path = long_history(&sandbox, 60);
    let bare = sandbox.path(&["bare.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", path.to_str().unwrap(), bare.to_str().unwrap()]);
    let tip = run(&bare, &["rev-parse", "main"]).trim().to_string();
    assert_eq!(gits_pages(&bare, &tip, None, 25), pages(&native(), &bare, &tip, None, 25));
    assert_files_same(&bare, &tip, None, "a commit of a bare repository");
    let shallow = sandbox.path(&["shallow"]);
    let url = format!("file://{}", path.to_str().unwrap().replace('\\', "/"));
    run(&sandbox.root, &["clone", "--quiet", "--depth", "5", &url, shallow.to_str().unwrap()]);
    let tip = run(&shallow, &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(gits_pages(&shallow, &tip, None, 3), pages(&native(), &shallow, &tip, None, 3));
    let boundary = run(&shallow, &["rev-list", "--max-count=1", "--skip=4", "HEAD"]).trim().to_string();
    assert_files_same(&shallow, &boundary, None, "the commit at the shallow boundary");
}

#[test]
fn tip_names_resolve_like_rev_parse_and_unknown_names_fail() {
    let sandbox = Sandbox::new("w2_names");
    let path = long_history(&sandbox, 30);
    run(&path, &["tag", "v1", "HEAD~3"]);
    run(&path, &["tag", "-a", "-m", "annotated", "v2", "HEAD~4"]);
    let built_in = native();
    for name in ["main", "HEAD", "side", "v1", "v2", "heads/main", "main~2"] {
        let want = gits_pages(&path, name, None, 10);
        assert!(holds_commits(&want), "{name}");
        let got = pages(&built_in, &path, name, None, 10);
        assert_eq!(want, got, "{name}");
    }
    let location = built_in.open(&path).unwrap();
    let error = built_in.history_page(&location, "no-such-branch", 0, 10).unwrap_err();
    assert!(sgd_core::unsupported(&error).is_none(), "{error:#}");
    assert!(built_in.cli_attempts().is_empty());
    // HEAD of a linked worktree is its own.
    let linked = sandbox.path(&["linked"]);
    run(&path, &["worktree", "add", "--quiet", "-b", "other", linked.to_str().unwrap(), "HEAD~10"]);
    assert_eq!(gits_pages(&linked, "HEAD", None, 10), pages(&native(), &linked, "HEAD", None, 10));
}
