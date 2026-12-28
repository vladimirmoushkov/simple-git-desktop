//! Commit file lists and syntax sources: the built-in engine must return what Git returns (`diff-tree`, `cat-file`).
//! Port of `CommitReadEquivalenceTests.cs`.

mod common;

use common::{Sandbox, oracle, run, run_input};
use sgd_core::{DiffKind, DiffRequest, Git, RepositoryLocation};
use std::path::{Path, PathBuf};

struct Commit {
    id: String,
    parents: Vec<String>,
}

/// A history with every kind of change a file list can show.
fn build_history(sandbox: &Sandbox) -> (PathBuf, Vec<Commit>) {
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "alpha\n");
    let renamed: String = (0..40).map(|i| format!("line {i} of the renamed file\n")).collect();
    sandbox.write(&repo, "docs/old name.md", &renamed);
    let copied: String = (0..40).map(|i| format!("copy {i}\n")).collect();
    sandbox.write(&repo, "copy-source.txt", &copied);
    sandbox.write(&repo, "unicode/Ünïcødé ファイル.txt", "u\n");
    sandbox.write(&repo, "with space/file name.txt", "s\n");
    sandbox.write(&repo, "type.txt", "becomes a link\n");
    sandbox.write_bytes(&repo, "binary.bin", &[0, 1, 2, 3, 0, 255]);
    sandbox.commit(&repo, "root");

    sandbox.write(&repo, "a.txt", "alpha\nbeta\n");
    sandbox.commit(&repo, "modify");

    run(&repo, &["mv", "docs/old name.md", "docs/renamed file.md"]);
    let text = std::fs::read_to_string(repo.join("docs/renamed file.md")).unwrap();
    sandbox.write(&repo, "docs/renamed file.md", &format!("{text}edited\n"));
    sandbox.commit(&repo, "rename with edit");

    std::fs::copy(repo.join("copy-source.txt"), repo.join("copied.txt")).unwrap();
    std::fs::remove_file(repo.join("a.txt")).unwrap();
    sandbox.write(&repo, "unicode/Ünïcødé ファイル.txt", "u2\n");
    sandbox.write(&repo, "with space/file name.txt", "s2\n");
    sandbox.write_bytes(&repo, "binary.bin", &[0, 9, 9, 9]);
    sandbox.commit(&repo, "copy, delete, unicode, binary");

    // Type change (file -> symbolic link) and a gitlink, written through the index so no file system support is
    // needed.
    let blob = run_input(&repo, "a.txt", &["hash-object", "-w", "--stdin"]).trim().to_string();
    run(&repo, &["update-index", "--cacheinfo", &format!("120000,{blob},type.txt")]);
    let head = run(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    run(&repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},vendor/submodule")]);
    run(&repo, &["update-index", "--chmod=+x", "copied.txt"]);
    run(&repo, &["commit", "--quiet", "-m", "type change, gitlink, mode change"]);
    run(&repo, &["reset", "--quiet", "--hard"]);

    run(&repo, &["checkout", "--quiet", "-b", "side", "main~1"]);
    sandbox.write(&repo, "side.txt", "side\n");
    sandbox.commit(&repo, "side");
    run(&repo, &["checkout", "--quiet", "-b", "third", "main~1"]);
    sandbox.write(&repo, "third.txt", "third\n");
    sandbox.commit(&repo, "third");
    run(&repo, &["checkout", "--quiet", "-b", "topic", "main"]);
    sandbox.write(&repo, "topic.txt", "topic\n");
    sandbox.commit(&repo, "topic");
    run(&repo, &["checkout", "--quiet", "main"]);
    run(&repo, &["merge", "--quiet", "--no-edit", "side", "third"]); // octopus: three parents
    run(&repo, &["merge", "--quiet", "--no-edit", "--no-ff", "topic"]);
    sandbox.write(&repo, "after-merge.txt", "x\n");
    sandbox.commit(&repo, "after merges");

    let commits = run(&repo, &["log", "--all", "--format=%H %P"])
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut fields = line.split_whitespace().map(String::from);
            Commit { id: fields.next().unwrap(), parents: fields.collect() }
        })
        .collect();
    (repo, commits)
}

fn native() -> Git {
    common::git_executable(); // the shared test environment is in place first
    common::native(Vec::new())
}

fn describe(git: &Git, location: &RepositoryLocation, commit: &str, parent: Option<&str>) -> String {
    format!("{:?}", git.commit_files(location, commit, parent).expect("commit files"))
}

fn gits(repo: &Path, commit: &str, parent: Option<&str>) -> String {
    let files = oracle::commit_files(repo, commit, parent).expect("git diff-tree");
    assert!(!files.is_empty(), "nothing to compare: {commit} {parent:?}");
    format!("{files:?}")
}

#[test]
fn file_lists_match_git_for_every_commit_and_parent() {
    let sandbox = Sandbox::new("file_lists_match_git_for_every_commit_and_parent");
    let (repo, commits) = build_history(&sandbox);
    let native = native();
    let location = native.open(&repo).unwrap();
    for commit in &commits {
        let parents: Vec<Option<&str>> = if commit.parents.is_empty() {
            vec![None]
        } else {
            commit.parents.iter().map(|p| Some(p.as_str())).collect()
        };
        for parent in parents {
            let expected = gits(&repo, &commit.id, parent);
            assert_eq!(expected, describe(&native, &location, &commit.id, parent), "{} {parent:?}", commit.id);
        }
    }
    assert!(commits.iter().any(|commit| commit.parents.len() == 3));
}

#[test]
fn diff_relative_changes_no_file_list_and_needs_no_command_line() {
    let sandbox = Sandbox::new("porcelain_only_settings_send_parent_comparisons");
    let (repo, commits) = build_history(&sandbox);
    run(&repo, &["config", "diff.relative", "true"]);
    let native = native();
    let location = native.open(&repo).unwrap();
    let with_parent = commits.iter().find(|commit| commit.parents.len() == 1).unwrap();
    let parent = Some(with_parent.parents[0].as_str());
    let expected = gits(&repo, &with_parent.id, parent);
    assert_eq!(expected, describe(&native, &location, &with_parent.id, parent));
    assert!(native.cli_attempts().is_empty(), "{:?}", native.cli_attempts());
}

/// The side of `request` as Git has it: the revision and path the comparison shows there, or for the new side of the
/// working folder the file itself.
fn gits_side(repo: &Path, request: &DiffRequest, new_side: bool) -> Option<String> {
    const LIMIT: u64 = 2 * 1024 * 1024;
    let path = if new_side { &request.path } else { request.old_path.as_ref().unwrap_or(&request.path) };
    let revision = match request.kind {
        DiffKind::Worktree | DiffKind::Conflict if new_side => {
            let file = repo.join(path);
            let found = std::fs::symlink_metadata(&file).ok()?;
            if !found.is_file() || found.len() > LIMIT {
                return None;
            }
            return oracle::text(&std::fs::read(file).ok()?);
        }
        DiffKind::Worktree => "",
        DiffKind::Index if new_side => "",
        DiffKind::Index | DiffKind::Conflict => "HEAD",
        DiffKind::Commit if new_side => request.commit.as_deref()?,
        DiffKind::Commit => request.parent.as_deref()?,
        DiffKind::Untracked => return None,
    };
    oracle::text(&oracle::blob(repo, &format!("{revision}:{path}"), LIMIT)?)
}

fn request(
    repo: &Path,
    path: &str,
    old_path: Option<&str>,
    kind: DiffKind,
    commit: Option<&str>,
    parent: Option<&str>,
) -> DiffRequest {
    DiffRequest {
        directory: repo.to_path_buf(),
        path: path.into(),
        old_path: old_path.map(String::from),
        kind,
        commit: commit.map(String::from),
        parent: parent.map(String::from),
        ignore_whitespace: false,
        full_context: false,
    }
}

#[test]
fn syntax_sources_match_cat_file_for_every_kind_and_side() {
    let sandbox = Sandbox::new("syntax_sources_match_cat_file");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "plain.cs", "class A {}\n");
    sandbox.write_bytes(&repo, "bom.txt", &[0xEF, 0xBB, 0xBF, b'h', b'i', b'\n']);
    sandbox.write_bytes(&repo, "utf16.txt", &[0xFF, 0xFE, b'h', 0, b'i', 0]);
    sandbox.write_bytes(&repo, "zero.bin", &[1, 0, 2]);
    sandbox.write(&repo, "Ünïcødé dir/fïle ✓.txt", "ü\n");
    sandbox.write(&repo, "big.txt", &"x".repeat(2 * 1024 * 1024 + 10));
    sandbox.write(&repo, "conflict.txt", "base\n");
    let first = sandbox.commit(&repo, "first");
    sandbox.write(&repo, "plain.cs", "class A { int x; }\n");
    sandbox.write(&repo, "added.txt", "added\n");
    let second = sandbox.commit(&repo, "second");
    sandbox.write(&repo, "plain.cs", "class A { int y; }\n");
    run(&repo, &["add", "plain.cs"]);
    sandbox.write(&repo, "plain.cs", "class A { int z; }\n");

    let native = native();
    let location = native.open(&repo).unwrap();
    // Requests name the checkout as the app does, by the opened location's path (the sandbox's may be a short
    // 8.3 form on Windows, which the in-process route does not take for the same folder).
    let repo = location.worktree_path.clone().unwrap();
    let paths = [
        "plain.cs",
        "bom.txt",
        "utf16.txt",
        "zero.bin",
        "Ünïcødé dir/fïle ✓.txt",
        "big.txt",
        "missing.txt",
        "added.txt",
        "conflict.txt",
    ];
    let requests: Vec<DiffRequest> = paths
        .iter()
        .flat_map(|path| {
            [
                request(&repo, path, None, DiffKind::Worktree, None, None),
                request(&repo, path, None, DiffKind::Index, None, None),
                request(&repo, path, None, DiffKind::Commit, Some(&second), Some(&first)),
                request(&repo, path, None, DiffKind::Commit, Some(&first), None),
                request(&repo, path, Some("plain.cs"), DiffKind::Worktree, None, None),
            ]
        })
        .collect();

    let compare_all = || {
        let mut texts = 0;
        for request in &requests {
            for new_side in [false, true] {
                let expected = gits_side(&repo, request, new_side);
                let actual = native.side_text(&location, request, new_side).unwrap();
                texts += usize::from(expected.is_some());
                assert_eq!(expected, actual, "{request:?}, new side {new_side}");
            }
        }
        assert!(texts > requests.len() / 2, "Git has a text for {texts} sides only");
    };

    compare_all();
    // Every side is read in-process.
    assert!(native.cli_attempts().is_empty(), "{:?}", native.cli_attempts());
    assert_eq!(native.processes_started(), 0);

    // Decoded as the C# app's StreamReader decodes: a UTF-8 mark is dropped, a UTF-16 mark selects UTF-16.
    let index_side = |path: &str| request(&repo, path, None, DiffKind::Index, None, None);
    assert_eq!(
        native.side_text(&location, &index_side("bom.txt"), false).unwrap().as_deref(),
        Some(
            "hi
"
        )
    );
    assert_eq!(native.side_text(&location, &index_side("utf16.txt"), true).unwrap().as_deref(), Some("hi"));
    assert_eq!(native.side_text(&location, &index_side("zero.bin"), true).unwrap(), None);

    // HEAD and the index move between requests; a cached handle must not answer from old state.
    run(&repo, &["commit", "--quiet", "-m", "third"]);
    sandbox.write(&repo, "plain.cs", "class A { int w; }\n");
    run(&repo, &["add", "plain.cs"]);
    compare_all();

    // A conflicted path has no stage-0 entry: Git's ":path" fails, so both answer None.
    sandbox.commit(&repo, "clean before branching");
    run(&repo, &["checkout", "--quiet", "-b", "other", &second]);
    sandbox.write(&repo, "conflict.txt", "other\n");
    sandbox.commit(&repo, "other");
    run(&repo, &["checkout", "--quiet", "main"]);
    sandbox.write(&repo, "conflict.txt", "main\n");
    sandbox.commit(&repo, "main side");
    let merge =
        common::command().current_dir(&repo).args(["merge", "--quiet", "other"]).env("LC_ALL", "C").output().unwrap();
    assert!(!merge.status.success(), "the merge conflicts");
    compare_all();
}
