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
        let ours_files = ours.commit_files(&location(&dir), commit, None).unwrap();
        let git_files = theirs.commit_files(&location(&dir), commit, None).unwrap();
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

fn commit_index(dir: &Path, time: i64, message: &str) -> String {
    git_dated_ok(dir, time, &["commit", "-q", "--allow-empty", "-m", message]);
    git_ok(dir, &["rev-parse", "HEAD"]).trim().to_string()
}

/// The same files, in the same order, as `git diff` lists them (the order is part of the answer: the list shows it).
fn assert_like_git(dir: &Path, commit: &str, parent: Option<&str>, what: &str) {
    let ours = native();
    let ours_files = ours.commit_files(&location(dir), commit, parent).unwrap();
    let git_files = oracle().commit_files(&location(dir), commit, parent).unwrap();
    assert_eq!(shown(&ours_files), shown(&git_files), "{what}");
    assert!(!ours_files.is_empty(), "{what}: nothing changed");
}

/// Mode changes, links, type changes, submodule pointers, whole folders, the names that sort as a file and as a folder
/// (`a`, `a.b`, `a-b`, `a/`), names that differ only in capitals, a merge, and a root commit, all through the index
/// (so no file system decides which names can exist).
#[test]
fn every_shape_of_change_is_listed_as_git_lists_it() {
    let sb = Sandbox::new("cft_every_shape");
    let dir = repository(&sb, "repo");
    let blob = |text: &str| {
        write(&dir, "object.tmp", text);
        let id = git_ok(&dir, &["hash-object", "-w", "object.tmp"]).trim().to_string();
        std::fs::remove_file(dir.join("object.tmp")).unwrap();
        id
    };
    let put = |mode: &str, id: &str, path: &str| {
        git_ok(&dir, &["update-index", "--add", "--cacheinfo", &format!("{mode},{id},{path}")]);
    };
    let remove = |path: &str| {
        git_ok(&dir, &["update-index", "--force-remove", path]);
    };
    let (one, two, three) = (blob("one\n"), blob("two\n"), blob("three\n"));
    let (g1, g2) = ("1".repeat(40), "2".repeat(40));
    for (mode, id, path) in [
        ("100644", &one, "plain"),
        ("100644", &one, "becomes_exec"),
        ("100755", &one, "loses_exec"),
        ("100644", &one, "file_to_link"),
        ("120000", &one, "link_to_file"),
        ("120000", &one, "link_to_link"),
        ("100644", &one, "file_to_folder"),
        ("100644", &one, "folder_to_file/inner"),
        ("160000", &g1, "gitlink_moves"),
        ("160000", &g1, "gitlink_removed"),
        ("100644", &one, "gitlink_to_file"),
        ("100644", &one, "removed_folder/a"),
        ("100644", &one, "removed_folder/deep/b"),
        ("100644", &one, "a"),
        ("100644", &one, "a-b"),
        ("100644", &one, "Case"),
        ("100644", &one, "kept/same"),
    ] {
        put(mode, id, path);
    }
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    let root = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();

    git_ok(&dir, &["switch", "-q", "-c", "side"]);
    put("100644", &three, "side_only");
    git_dated_ok(&dir, T0 + 30, &["commit", "-q", "-m", "side"]);
    git_ok(&dir, &["switch", "-q", "main"]);

    put("100644", &two, "plain");
    put("100755", &one, "becomes_exec");
    put("100644", &one, "loses_exec");
    put("120000", &one, "file_to_link");
    put("100644", &one, "link_to_file");
    put("120000", &two, "link_to_link");
    remove("file_to_folder");
    put("100644", &one, "file_to_folder/inside");
    remove("folder_to_file/inner");
    put("100644", &one, "folder_to_file");
    put("160000", &g2, "gitlink_moves");
    remove("gitlink_removed");
    put("160000", &g1, "gitlink_added");
    remove("gitlink_to_file");
    put("160000", &g1, "gitlink_to_file");
    remove("removed_folder/a");
    remove("removed_folder/deep/b");
    put("100644", &two, "new_folder/x");
    put("100644", &two, "new_folder/deep/y");
    put("100644", &two, "a.b");
    put("100644", &two, "a-c");
    put("100644", &two, "a0");
    put("100644", &two, "case");
    put("100644", &two, "CASE");
    put("100644", &two, "kept/same_but_other");
    let second = commit_index(&dir, T0 + 60, "second");

    assert_like_git(&dir, &root, None, "the root commit");
    assert_like_git(&dir, &second, None, "every shape of change");
    assert_like_git(&dir, &second, Some(&root), "against a chosen parent");
    assert_like_git(&dir, &root, Some(&second), "the other way round");

    // a folder that takes the place of a file with a sorting neighbour, in both directions
    remove("a");
    put("100644", &one, "a/inner");
    remove("a.b");
    put("100644", &one, "a.b/inner");
    let third = commit_index(&dir, T0 + 90, "third");
    assert_like_git(&dir, &third, None, "a file that became a folder next to a.b and a-b");
    assert_like_git(&dir, &second, Some(&third), "a folder that became a file");

    // a merge: the first parent is compared, as Git compares it
    let merged = git_dated_try(&dir, T0 + 120, &["merge", "--no-edit", "-m", "merge", "side"]);
    assert!(merged.ok(), "{}", merged.text());
    let merge = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    assert_like_git(&dir, &merge, None, "a merge commit against its first parent");
    let side = git_ok(&dir, &["rev-parse", "side"]).trim().to_string();
    assert_like_git(&dir, &merge, Some(&side), "a merge commit against its second parent");
}

/// A name that is not text cannot be listed by this read: the answer comes from Git, the same as without the built-in
/// read.
#[test]
fn a_name_that_is_not_text_is_listed_as_git_lists_it() {
    let sb = Sandbox::new("cft_not_text");
    let dir = repository(&sb, "repo");
    let stream = |second: bool| -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(
            b"commit refs/heads/main\nmark :1\ncommitter A <a@example.com> 1700000000 +0000\ndata 3\none\n",
        );
        out.extend_from_slice(
            b"M 100644 inline \"caf\\351.txt\"\ndata 4\none\n\nM 100644 inline plain.txt\ndata 4\none\n\n",
        );
        if second {
            out.extend_from_slice(b"commit refs/heads/main\nmark :2\ncommitter A <a@example.com> 1700000060 +0000\ndata 3\ntwo\nfrom :1\n");
            out.extend_from_slice(
                b"M 100644 inline \"caf\\351.txt\"\ndata 4\ntwo\n\nM 100644 inline \"na\\357ve.txt\"\ndata 4\ntwo\n\n",
            );
        }
        out
    };
    let mut command = std::process::Command::new(common::git_executable());
    command
        .current_dir(&dir)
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
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), &stream(true)).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let head = git_ok(&dir, &["rev-parse", "main"]).trim().to_string();
    let native = native();
    let ours = native.commit_files(&location(&dir), &head, None).unwrap();
    let git_files = oracle().commit_files(&location(&dir), &head, None).unwrap();
    assert_eq!(git_files.len(), 2, "{:?}", shown(&git_files));
    assert_eq!(shown(&ours), shown(&git_files));
}
