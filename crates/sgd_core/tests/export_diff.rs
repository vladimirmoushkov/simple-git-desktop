//! `Git::export_diff` streams Git's own patch to a writer. Port of the part of `Core.Tests` that exports a patch
//! (`ExportDiffAsync`, used by the comparison's "Export patch…").

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, DiffKind, DiffRequest};

fn request(directory: &std::path::Path, path: &str, kind: DiffKind, commit: Option<&str>) -> DiffRequest {
    DiffRequest {
        directory: directory.to_path_buf(),
        path: path.into(),
        old_path: None,
        kind,
        commit: commit.map(String::from),
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

#[test]
fn export_diff_writes_git_s_patch_of_a_commit() {
    let sandbox = Sandbox::new("export_diff_commit");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    sandbox.write(&repo, "a.txt", "one\ntwo\n");
    let id = sandbox.commit(&repo, "second");
    let git = common::git();
    let request = request(&repo, "a.txt", DiffKind::Commit, Some(&id));
    let mut patch = Vec::new();
    git.export_diff(&request, &mut patch, Some(&Cancel::new())).expect("export");
    let text = String::from_utf8(patch).expect("utf-8");
    assert!(text.contains("diff --git a/a.txt b/a.txt"), "{text}");
    assert!(text.contains("+two"), "{text}");
    // The same bytes Git prints for the same arguments.
    let expected = run(
        &repo,
        &[
            "diff-tree",
            "--root",
            "--no-commit-id",
            "-r",
            "-p",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-relative",
            "--diff-algorithm=myers",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--output-indicator-new=+",
            "--output-indicator-old=-",
            "--output-indicator-context= ",
            "--submodule=short",
            "-M",
            "-l500",
            "--unified=3",
            &id,
            "--",
            "a.txt",
        ],
    );
    assert_eq!(text.replace("\r\n", "\n"), expected.replace("\r\n", "\n"));
}

#[test]
fn export_diff_of_an_untracked_file_accepts_git_s_exit_code_one() {
    let sandbox = Sandbox::new("export_diff_untracked");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "seed.txt", "x\n");
    sandbox.commit(&repo, "seed");
    sandbox.write(&repo, "new.txt", "fresh\n");
    let git = common::git();
    let request = request(&repo, "new.txt", DiffKind::Untracked, None);
    let mut patch = Vec::new();
    git.export_diff(&request, &mut patch, None).expect("export");
    let text = String::from_utf8(patch).expect("utf-8");
    assert!(text.contains("+fresh"), "{text}");
}

#[test]
fn export_diff_stops_when_the_destination_fails() {
    struct Broken;
    impl std::io::Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("disk full"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let sandbox = Sandbox::new("export_diff_broken");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    let id = sandbox.commit(&repo, "first");
    let git = common::git();
    let request = request(&repo, "a.txt", DiffKind::Commit, Some(&id));
    let error = git.export_diff(&request, &mut Broken, None).expect_err("the destination fails");
    assert!(error.to_string().contains("disk full"), "{error}");
}

#[test]
fn export_diff_honours_a_cancelled_token() {
    let sandbox = Sandbox::new("export_diff_cancelled");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    let id = sandbox.commit(&repo, "first");
    let git = common::git();
    let cancel = Cancel::new();
    cancel.cancel();
    let request = request(&repo, "a.txt", DiffKind::Commit, Some(&id));
    let mut patch = Vec::new();
    let error = git.export_diff(&request, &mut patch, Some(&cancel)).expect_err("cancelled");
    assert!(sgd_core::is_cancelled(&error));
    assert!(patch.is_empty());
}
