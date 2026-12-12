//! Commit file lists and syntax sources: every route must return what Git's command line returns. Port of
//! `CommitReadEquivalenceTests.cs`.
//!
//! C# compares the syntax sources of its `cat-file --batch` helper with one process per read. The Rust app reads
//! blob sides in-process (libgit2) unless the patch route is forced to `Command`, which runs `cat-file`; those two
//! are compared here.

mod common;

use common::{Sandbox, run, run_input};
use sgd_core::{DiffKind, DiffRequest, Git, ReadOptions, ReadRoute, RepositoryLocation};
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

fn with_route(commit_files: ReadRoute) -> Git {
    let git = common::git();
    git.set_read_options(ReadOptions { commit_files, ..ReadOptions::default() });
    git
}

fn describe(git: &Git, location: &RepositoryLocation, commit: &str, parent: Option<&str>) -> String {
    format!("{:?}", git.commit_files(location, commit, parent).expect("commit files"))
}

#[test]
fn file_lists_match_git_for_every_commit_and_parent() {
    let sandbox = Sandbox::new("file_lists_match_git_for_every_commit_and_parent");
    let (repo, commits) = build_history(&sandbox);
    let command = with_route(ReadRoute::Command);
    let native = with_route(ReadRoute::Native);
    let helper = with_route(ReadRoute::Helper);
    let auto = common::git();
    let location = command.open(&repo).unwrap();
    let mut helper_answers = 0;
    for commit in &commits {
        let parents: Vec<Option<&str>> = if commit.parents.is_empty() {
            vec![None]
        } else {
            commit.parents.iter().map(|p| Some(p.as_str())).collect()
        };
        for parent in parents {
            let expected = describe(&command, &location, &commit.id, parent);
            assert_eq!(command.last_route("commit_files"), Some("command"));
            assert_eq!(expected, describe(&native, &location, &commit.id, parent), "native, {} {parent:?}", commit.id);
            assert_eq!(expected, describe(&helper, &location, &commit.id, parent), "helper, {} {parent:?}", commit.id);
            if helper.last_route("commit_files") == Some("helper") {
                helper_answers += 1;
            }
            assert_eq!(expected, describe(&auto, &location, &commit.id, parent), "auto, {} {parent:?}", commit.id);
        }
    }
    assert!(helper_answers >= commits.len(), "the helper answered (not only the fallback): {helper_answers}");
    assert!(commits.iter().any(|commit| commit.parents.len() == 3));
}

#[test]
fn porcelain_only_settings_send_parent_comparisons_to_the_command_line() {
    let sandbox = Sandbox::new("porcelain_only_settings_send_parent_comparisons");
    let (repo, commits) = build_history(&sandbox);
    run(&repo, &["config", "diff.relative", "true"]);
    let helper = with_route(ReadRoute::Helper);
    let location = helper.open(&repo).unwrap();
    let with_parent = commits.iter().find(|commit| commit.parents.len() == 1).unwrap();
    helper.commit_files(&location, &with_parent.id, Some(&with_parent.parents[0])).unwrap();
    assert_eq!(helper.last_route("commit_files"), Some("command"));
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

    let command = common::git();
    command.set_read_options(ReadOptions { patch: ReadRoute::Command, ..ReadOptions::default() });
    let native = common::git();
    let location = command.open(&repo).unwrap();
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
        for request in &requests {
            for new_side in [false, true] {
                let expected = command.side_text(&location, request, new_side).map_err(|e| e.to_string());
                let actual = native.side_text(&location, request, new_side).map_err(|e| e.to_string());
                assert_eq!(expected, actual, "{request:?}, new side {new_side}");
            }
        }
    };

    let started = native.processes_started();
    for request in &requests {
        for new_side in [false, true] {
            native.side_text(&location, request, new_side).unwrap();
        }
    }
    // Only a commit's old side without a parent has nothing to read; everything else is answered in-process.
    assert_eq!(native.processes_started(), started, "the in-process route answered every side");
    compare_all();
    eprintln!(
        "in-process route: {} Git processes for {} sides",
        native.processes_started() - started,
        requests.len() * 2
    );

    // Decoded as the C# app's StreamReader decodes: a UTF-8 mark is dropped, a UTF-16 mark selects UTF-16.
    let index_side = |path: &str| request(&repo, path, None, DiffKind::Index, None, None);
    assert_eq!(
        command.side_text(&location, &index_side("bom.txt"), false).unwrap().as_deref(),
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
    let merge = std::process::Command::new(common::git_executable())
        .current_dir(&repo)
        .args(["merge", "--quiet", "other"])
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(!merge.status.success(), "the merge conflicts");
    compare_all();
}
