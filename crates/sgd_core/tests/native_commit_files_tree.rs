//! The files of a commit, read by the built-in engine, against `git diff --name-status -M` as the oracle, and the cost
//! of reading them: only the folders whose tree differs are opened (a commit that touches one file of a large tree must
//! not read the rest of it: History of a million commits took 880 ms for its first commit's files because of that).

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{CommitFile, Git, ReadOptions, ReadRoute};
use std::path::{Path, PathBuf};
use support::*;

fn oracle() -> Git {
    let git = Git::with_environment(PathBuf::from("git"), base_variables());
    git.set_read_options(ReadOptions {
        history: ReadRoute::Command,
        commit_files: ReadRoute::Command,
        ..ReadOptions::default()
    });
    git
}

fn shown(files: &[CommitFile]) -> Vec<String> {
    files.iter().map(|f| format!("{} {} {:?}", f.code, f.path, f.old_path)).collect()
}

fn repository(sb: &Sandbox, name: &str) -> PathBuf {
    let dir = sb.path(name);
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
    git_ok(&dir, &["config", "core.autocrlf", "false"]);
    dir
}

fn cacheinfo(dir: &Path, mode: &str, content: &str, path: &str) {
    if mode == "160000" {
        git_ok(dir, &["update-index", "--add", "--cacheinfo", &format!("{mode},{content},{path}")]);
        return;
    }
    write(dir, "object.tmp", content);
    let id = git_ok(dir, &["hash-object", "-w", "object.tmp"]);
    std::fs::remove_file(dir.join("object.tmp")).unwrap();
    git_ok(dir, &["update-index", "--add", "--cacheinfo", &format!("{mode},{},{path}", id.trim())]);
}

/// Every shape of change a tree comparison has: modified, added and deleted files and folders, a file that becomes a
/// folder and the other way, a mode change, a type change, a submodule's pointer, a rename, and a root commit.
#[test]
fn the_files_of_a_commit_are_the_files_git_lists() {
    let sb = Sandbox::new("cft_shapes");
    let dir = repository(&sb, "repo");
    for folder in 0..6 {
        for file in 0..4 {
            write(&dir, &format!("d{folder}/f{file}.txt"), &format!("folder {folder} file {file}\n"));
        }
    }
    write(&dir, "d1/deep/er/x.txt", "deep\n");
    write(&dir, "flat.txt", "flat\n");
    write(&dir, "turns/into/a/folder", "file now\n");
    write(&dir, "was_folder/inner.txt", "folder now\n");
    write(&dir, "script.sh", "#!/bin/sh\n");
    write(&dir, "renamed_from.txt", "a long enough text to be a rename source\nline two\nline three\nline four\n");
    git_ok(&dir, &["add", "-A"]);
    cacheinfo(&dir, "120000", "flat.txt", "link");
    cacheinfo(&dir, "160000", "1111111111111111111111111111111111111111", "sub");
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    let root = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();

    write(&dir, "d2/f1.txt", "changed\n");
    write(&dir, "d3/new.txt", "new\n");
    write(&dir, "d3/newer/er/file.txt", "new folder\n");
    std::fs::remove_file(dir.join("d4/f0.txt")).unwrap();
    std::fs::remove_dir_all(dir.join("d5")).unwrap();
    std::fs::remove_dir_all(dir.join("d1/deep")).unwrap();
    std::fs::remove_dir_all(dir.join("turns")).unwrap();
    write(&dir, "turns", "a file where the folder was\n");
    std::fs::remove_dir_all(dir.join("was_folder")).unwrap();
    write(&dir, "was_folder", "now a file\n");
    git_ok(&dir, &["add", "-A"]);
    git_ok(&dir, &["update-index", "--chmod=+x", "script.sh"]);
    cacheinfo(&dir, "100644", "flat.txt", "link");
    cacheinfo(&dir, "160000", "2222222222222222222222222222222222222222", "sub2");
    git_ok(&dir, &["mv", "renamed_from.txt", "renamed_to.txt"]);
    git_dated_ok(&dir, T0 + 60, &["commit", "-q", "-m", "second"]);
    let second = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();

    let (ours, theirs) = (native(), oracle());
    for commit in [&root, &second] {
        let mut ours_files = ours.commit_files(&location(&dir), commit, None).unwrap();
        let mut git_files = theirs.commit_files(&location(&dir), commit, None).unwrap();
        ours_files.sort_by(|a, b| a.path.cmp(&b.path));
        git_files.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(shown(&ours_files), shown(&git_files), "commit {commit}");
        assert!(!ours_files.is_empty());
    }
    // against a chosen parent, too
    let against_root = ours.commit_files(&location(&dir), &second, Some(&root)).unwrap();
    let git_against_root = theirs.commit_files(&location(&dir), &second, Some(&root)).unwrap();
    assert_eq!(shown(&against_root), shown(&git_against_root));
    assert!(ours.cli_attempts().is_empty(), "started a Git program: {:?}", ours.cli_attempts());
}

/// The cost: a folder the commit did not touch is not opened. Its tree object is deleted after the oracle has listed
/// the files; a comparison that walks into it fails, one that skips the equal folder does not.
#[test]
fn a_folder_that_the_commit_did_not_touch_is_not_read() {
    let sb = Sandbox::new("cft_untouched");
    let dir = repository(&sb, "repo");
    for folder in 0..8 {
        for file in 0..5 {
            write(&dir, &format!("big{folder}/sub{file}/file.txt"), &format!("{folder} {file}\n"));
        }
    }
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    write(&dir, "big3/sub2/file.txt", "changed\n");
    write(&dir, "big5/added.txt", "added\n");
    std::fs::remove_file(dir.join("big7/sub4/file.txt")).unwrap();
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0 + 60, &["commit", "-q", "-m", "second"]);
    let head = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    let expected = oracle().commit_files(&location(&dir), &head, None).unwrap();
    assert_eq!(expected.len(), 3, "{:?}", shown(&expected));

    // the trees of the folders and subfolders that stayed the same, and of the files inside them, are gone
    let mut removed = 0;
    for (folder, sub) in [(0, 0), (1, 3), (2, 1), (4, 4), (6, 2), (3, 0), (7, 0)] {
        let tree = git_ok(&dir, &["rev-parse", &format!("HEAD:big{folder}/sub{sub}")]);
        let blob = git_ok(&dir, &["rev-parse", &format!("HEAD:big{folder}/sub{sub}/file.txt")]);
        for id in [tree.trim(), blob.trim()] {
            let object = dir.join(".git/objects").join(&id[..2]).join(&id[2..]);
            if object.exists() {
                let mut permissions = std::fs::metadata(&object).unwrap().permissions();
                permissions.set_readonly(false);
                std::fs::set_permissions(&object, permissions).unwrap();
                std::fs::remove_file(&object).unwrap();
                removed += 1;
            }
        }
    }
    for folder in [0, 1, 2, 4, 6] {
        let tree = git_ok(&dir, &["rev-parse", &format!("HEAD:big{folder}")]);
        let id = tree.trim();
        let object = dir.join(".git/objects").join(&id[..2]).join(&id[2..]);
        let mut permissions = std::fs::metadata(&object).unwrap().permissions();
        permissions.set_readonly(false);
        std::fs::set_permissions(&object, permissions).unwrap();
        std::fs::remove_file(&object).unwrap();
        removed += 1;
    }
    assert!(removed >= 10, "objects removed: {removed}");

    let ours = native();
    let files = ours.commit_files(&location(&dir), &head, None).expect("the untouched folders are not read");
    assert_eq!(shown(&files), shown(&expected));
    assert!(ours.cli_attempts().is_empty());
}
