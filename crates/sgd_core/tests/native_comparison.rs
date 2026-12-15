//! The built-in engine (`Git::native`) reads every comparison without a Git program, and what it reads is what `git
//! diff` prints (spec section 6, "Task 2. Comparison and line identity"). One fixture with a change of every kind a
//! Changes list or a History selection can ask about: each request is read by the built-in engine and by a command Git
//! forced to its command route, and the parsed lines must be equal. The built-in engine's instance must record no
//! Git attempt, and the export of the same requests must equal what `git diff` writes, byte for byte.
//!
//! A request the built-in engine does not make is `Unsupported` with a reason and never an empty diff: those cases are
//! listed by name and counted, so a case that stops being answered shows as a failure here and not as a lost row.

mod common;

use common::{Sandbox, run};
use sgd_core::{
    Cancel, DiffKind, DiffRequest, Git, PatchLine, ReadOptions, ReadRoute, RepositoryLocation, unsupported,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct World {
    _sandbox: Sandbox,
    path: PathBuf,
    native: Git,
    command: Git,
    location: RepositoryLocation,
}

fn world(name: &str, build: impl FnOnce(&Sandbox, &Path)) -> World {
    let sandbox = Sandbox::new(name);
    let path = sandbox.init("repo");
    build(&sandbox, &path);
    common::git_executable(); // the shared test environment first
    let native = Git::native(Vec::new());
    let command = common::git();
    command.set_read_options(ReadOptions { patch: ReadRoute::Command, ..ReadOptions::default() });
    let location = native.open(&path).expect("open the checkout");
    World { _sandbox: sandbox, path, native, command, location }
}

fn request(world: &World, path: &str, kind: DiffKind) -> DiffRequest {
    DiffRequest {
        directory: world.location.worktree_path.clone().expect("a checkout"),
        path: path.into(),
        old_path: None,
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

fn commit_request(world: &World, path: &str, commit: &str, parent: Option<&str>) -> DiffRequest {
    let mut request = request(world, path, DiffKind::Commit);
    request.commit = Some(commit.into());
    request.parent = parent.map(String::from);
    request
}

/// Both engines read `request`; the lines must be equal and the built-in engine must have started nothing.
fn same(world: &World, label: &str, request: &DiffRequest) -> Vec<PatchLine> {
    let expected = world.command.patch(&world.location, request).unwrap_or_else(|e| panic!("{label}: git diff: {e:#}"));
    let lines = world.native.patch(&world.location, request).unwrap_or_else(|e| panic!("{label}: native: {e:#}"));
    assert_eq!(lines, expected, "{label}: the lines differ from `git diff` ({request:?})");
    assert!(world.native.cli_attempts().is_empty(), "{label}: a Git program was asked for");
    assert_eq!(world.native.last_route("patch"), Some("native"), "{label}");
    // The export: the bytes Git writes.
    let mut exported = Vec::new();
    world.native.export_patch(&world.location, request, &mut exported, Some(&Cancel::new())).expect(label);
    let mut by_git = Vec::new();
    world.command.export_diff(request, &mut by_git, None).unwrap_or_else(|e| panic!("{label}: export by git: {e:#}"));
    assert_eq!(String::from_utf8_lossy(&exported), String::from_utf8_lossy(&by_git), "{label}: the export differs");
    assert!(world.native.cli_attempts().is_empty(), "{label}: the export asked for a Git program");
    lines
}

fn text(n: usize) -> String {
    (1..=n).map(|i| format!("line {i}\n")).collect()
}

fn git_allow_failure(directory: &Path, args: &[&str]) {
    let status = Command::new(common::git_executable())
        .current_dir(directory)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("start git");
    let _ = status;
}

#[test]
fn changes_comparisons_are_read_without_git() {
    let world = world("native_changes", |sandbox, path| {
        sandbox.write(path, "edited.txt", &text(30));
        sandbox.write(path, "staged.txt", &text(30));
        sandbox.write(path, "both.txt", &text(30));
        sandbox.write(path, "gone.txt", &text(5));
        sandbox.write(path, "removed.txt", &text(5));
        sandbox.write(path, "sub dir/with space.txt", &text(6));
        sandbox.write(path, "binary.dat", "x");
        std::fs::write(path.join("binary.dat"), [1u8, 0, 2, 3]).unwrap();
        sandbox.commit(path, "base");
        sandbox.write(path, "edited.txt", &text(30).replace("line 15\n", "line fifteen\n"));
        sandbox.write(path, "staged.txt", &text(30).replace("line 3\n", "line three\n"));
        sandbox.write(path, "both.txt", &text(30).replace("line 4\n", "line four\n"));
        run(path, &["add", "staged.txt", "both.txt"]);
        sandbox.write(path, "both.txt", &text(30).replace("line 4\n", "line four\n").replace("line 25\n", "line 25!\n"));
        sandbox.write(path, "added.txt", "brand new\n");
        run(path, &["add", "added.txt"]);
        run(path, &["rm", "--quiet", "removed.txt"]);
        std::fs::remove_file(path.join("gone.txt")).unwrap();
        sandbox.write(path, "sub dir/with space.txt", &text(6).replace("line 2\n", "line 2 changed\n"));
        std::fs::write(path.join("binary.dat"), [1u8, 0, 2, 4]).unwrap();
        sandbox.write(path, "untracked.txt", "one\ntwo\n");
        sandbox.write(path, "empty.txt", "");
        sandbox.write(path, "nested/untracked too.txt", "x\n");
    });
    let cases: [(&str, DiffKind, &str); 14] = [
        ("unstaged edit", DiffKind::Worktree, "edited.txt"),
        ("staged edit", DiffKind::Index, "staged.txt"),
        ("staged part of a file edited again", DiffKind::Index, "both.txt"),
        ("unstaged part of a file staged before", DiffKind::Worktree, "both.txt"),
        ("staged add", DiffKind::Index, "added.txt"),
        ("staged delete", DiffKind::Index, "removed.txt"),
        ("unstaged delete", DiffKind::Worktree, "gone.txt"),
        ("a name with a space in a folder with one", DiffKind::Worktree, "sub dir/with space.txt"),
        ("binary", DiffKind::Worktree, "binary.dat"),
        ("untracked", DiffKind::Untracked, "untracked.txt"),
        ("untracked empty", DiffKind::Untracked, "empty.txt"),
        ("untracked in a new folder", DiffKind::Untracked, "nested/untracked too.txt"),
        ("an unchanged staged path (nothing)", DiffKind::Index, "edited.txt"),
        ("an unchanged unstaged path (nothing)", DiffKind::Worktree, "staged.txt"),
    ];
    for (label, kind, path) in cases {
        let mut request = request(&world, path, kind);
        same(&world, label, &request);
        request.full_context = true;
        same(&world, &format!("{label}, full context"), &request);
        request.full_context = false;
        request.ignore_whitespace = true;
        if kind != DiffKind::Untracked {
            same(&world, &format!("{label}, ignoring white space"), &request);
        }
    }
    // The first lines of a patch are not an empty answer: a real change has rows.
    let rows = same(&world, "rows", &request(&world, "edited.txt", DiffKind::Worktree));
    assert!(rows.len() > 5);
}

#[test]
fn history_stash_and_conflict_comparisons_are_read_without_git() {
    let world = world("native_history", |sandbox, path| {
        sandbox.write(path, "m.txt", &text(40));
        sandbox.write(path, "other.txt", &text(5));
        sandbox.commit(path, "root");
        run(path, &["checkout", "--quiet", "-b", "side"]);
        sandbox.write(path, "m.txt", &text(40).replace("line 3\n", "side three\n"));
        sandbox.write(path, "side-only.txt", "side\n");
        sandbox.commit(path, "side change");
        run(path, &["checkout", "--quiet", "main"]);
        sandbox.write(path, "m.txt", &text(40).replace("line 30\n", "main thirty\n"));
        sandbox.write(path, "main-only.txt", "main\n");
        sandbox.commit(path, "main change");
        run(path, &["merge", "--quiet", "--no-edit", "side"]);
        // A stash with a tracked change and an untracked file.
        sandbox.write(path, "other.txt", &text(5).replace("line 2\n", "stashed\n"));
        sandbox.write(path, "stashed-untracked.txt", "u\n");
        run(path, &["stash", "push", "--quiet", "--include-untracked", "-m", "work"]);
        // A conflict on another branch.
        run(path, &["checkout", "--quiet", "-b", "conflicting", "HEAD~2"]);
        sandbox.write(path, "m.txt", &text(40).replace("line 3\n", "conflicting three\n"));
        sandbox.commit(path, "conflicting");
        git_allow_failure(path, &["merge", "--no-edit", "side"]);
    });
    let id = |spec: &str| run(&world.path, &["rev-parse", spec]).trim().to_string();
    let (merge, first_parent, second_parent) = (id("main"), id("main^1"), id("main^2"));
    let root = id("main~2");
    let stash = id("refs/stash");
    let (stash_base, stash_untracked) = (id("refs/stash^1"), id("refs/stash^3"));

    same(&world, "a commit against its only parent", &commit_request(&world, "m.txt", &first_parent, Some(&root)));
    same(&world, "a commit with no parent given (one parent)", &commit_request(&world, "m.txt", &first_parent, None));
    same(&world, "a root commit", &commit_request(&world, "m.txt", &root, None));
    same(&world, "a merge against its first parent", &commit_request(&world, "m.txt", &merge, Some(&first_parent)));
    same(&world, "a merge against its second parent", &commit_request(&world, "m.txt", &merge, Some(&second_parent)));
    same(
        &world,
        "a file the merge brought from the second parent",
        &commit_request(&world, "side-only.txt", &merge, Some(&first_parent)),
    );
    same(&world, "a stash's tracked file", &commit_request(&world, "other.txt", &stash, Some(&stash_base)));
    same(&world, "a stash's untracked file", &commit_request(&world, "stashed-untracked.txt", &stash_untracked, None));
    let mut full = commit_request(&world, "m.txt", &merge, Some(&second_parent));
    full.full_context = true;
    same(&world, "a merge, full context", &full);

    let conflicted = request(&world, "m.txt", DiffKind::Conflict);
    let lines = same(&world, "a conflicted file against HEAD (markers are added lines)", &conflicted);
    assert!(lines.iter().any(|line| line.text.contains("<<<<<<<")), "the markers are rows");
}

#[test]
fn what_is_not_made_is_unsupported_and_never_empty() {
    let world = world("native_unsupported", |sandbox, path| {
        sandbox.write(path, "big.txt", &text(60_000));
        sandbox.write(path, "huge.txt", &text(450_000));
        sandbox.write(path, "ok.txt", "a\n");
        sandbox.commit(path, "base");
        sandbox.write(path, "big.txt", &text(60_000).replace("line 5\n", "line five\n"));
        sandbox.write(path, "huge.txt", &text(450_000).replace("line 5\n", "line five\n"));
        sandbox.write(path, "ok.txt", "b\n");
    });
    let ok = request(&world, "ok.txt", DiffKind::Worktree);
    same(&world, "control", &ok);
    for name in ["big.txt", "huge.txt"] {
        let request = request(&world, name, DiffKind::Worktree);
        let error = world.native.patch(&world.location, &request).expect_err("over the size limit");
        let found = unsupported(&error).expect("Unsupported, not an I/O or Git error");
        assert!(found.requirement.contains("larger than"), "{found:?}");
        assert!(world.native.cli_attempts().is_empty());
    }
    // An export has a larger limit: the 660 KB file is exported, byte for byte what Git writes.
    let big = request(&world, "big.txt", DiffKind::Worktree);
    let mut exported = Vec::new();
    world.native.export_patch(&world.location, &big, &mut exported, None).expect("export under the export limit");
    let mut by_git = Vec::new();
    world.command.export_diff(&big, &mut by_git, None).expect("export by git");
    assert!(exported == by_git, "the export of a file over the display limit differs from `git diff`");
    // Over the export limit: Unsupported, and nothing is written.
    let huge = request(&world, "huge.txt", DiffKind::Worktree);
    let mut written = Vec::new();
    let error = world.native.export_patch(&world.location, &huge, &mut written, None).expect_err("over the export limit");
    assert!(unsupported(&error).is_some(), "{error:#}");
    assert!(written.is_empty(), "an export that is declined writes nothing");
    assert!(world.native.cli_attempts().is_empty());
}

#[test]
fn an_export_stops_when_cancelled_and_when_the_destination_fails() {
    let world = world("native_export", |sandbox, path| {
        sandbox.write(path, "f.txt", &text(2000));
        sandbox.commit(path, "base");
        sandbox.write(path, "f.txt", &text(2000).replace("line ", "LINE "));
    });
    let request = request(&world, "f.txt", DiffKind::Worktree);
    // Cancelled before it starts: nothing is written.
    let cancel = Cancel::new();
    cancel.cancel();
    let mut written = Vec::new();
    let error = world.native.export_patch(&world.location, &request, &mut written, Some(&cancel)).expect_err("cancelled");
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    assert!(written.is_empty());
    // A destination that fails after some bytes: the error is the destination's.
    struct Failing(usize);
    impl std::io::Write for Failing {
        fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err(std::io::Error::other("the disk is full"));
            }
            let taken = buffer.len().min(self.0);
            self.0 -= taken;
            Ok(taken)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let error = world
        .native
        .export_patch(&world.location, &request, &mut Failing(1000), None)
        .expect_err("the destination fails");
    assert!(format!("{error:#}").contains("the disk is full"), "{error:#}");
    assert!(world.native.cli_attempts().is_empty());
}
