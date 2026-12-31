//! The files of a commit, read by the built-in engine, against `git diff-tree --name-status -M` as the oracle, and the cost
//! of reading them: only the folders whose tree differs are opened (a commit that touches one file of a large tree must
//! not read the rest of it: History of a million commits took 880 ms for its first commit's files because of that).

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use common::oracle;
use sgd_core::CommitFile;
use std::path::{Path, PathBuf};
use support::*;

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

    let ours = native();
    for commit in [&root, &second] {
        let ours_files = ours.commit_files(&location(&dir), commit, None).unwrap();
        let git_files = oracle::commit_files(&dir, commit, None).unwrap();
        assert_eq!(shown(&ours_files), shown(&git_files), "commit {commit}");
        assert!(!ours_files.is_empty());
    }
    // against a chosen parent, too
    let against_root = ours.commit_files(&location(&dir), &second, Some(&root)).unwrap();
    let git_against_root = oracle::commit_files(&dir, &second, Some(&root)).unwrap();
    assert_eq!(shown(&against_root), shown(&git_against_root));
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
    let expected = oracle::commit_files(&dir, &head, None).unwrap();
    assert_eq!(expected.len(), 3, "{:?}", shown(&expected));

    // the trees of the folders and subfolders that stayed the same, and of the files inside them, are gone
    let mut removed = 0;
    for (folder, sub) in [(0, 0), (1, 3), (2, 1), (4, 4), (6, 2), (3, 0), (7, 0)] {
        let tree = git_ok(&dir, &["rev-parse", &format!("HEAD:big{folder}/sub{sub}")]);
        let blob = git_ok(&dir, &["rev-parse", &format!("HEAD:big{folder}/sub{sub}/file.txt")]);
        for id in [tree.trim(), blob.trim()] {
            let object = dir.join(".git/objects").join(&id[..2]).join(&id[2..]);
            if object.exists() {
                remove_object(&object);
                removed += 1;
            }
        }
    }
    for folder in [0, 1, 2, 4, 6] {
        let tree = git_ok(&dir, &["rev-parse", &format!("HEAD:big{folder}")]);
        let id = tree.trim();
        let object = dir.join(".git/objects").join(&id[..2]).join(&id[2..]);
        remove_object(&object);
        removed += 1;
    }
    assert!(removed >= 10, "objects removed: {removed}");

    let ours = native();
    let files = ours.commit_files(&location(&dir), &head, None).expect("the untouched folders are not read");
    assert_eq!(shown(&files), shown(&expected));
}

fn commit_index(dir: &Path, time: i64, message: &str) -> String {
    git_dated_ok(dir, time, &["commit", "-q", "--allow-empty", "-m", message]);
    git_ok(dir, &["rev-parse", "HEAD"]).trim().to_string()
}

/// The same files, in the same order, as `git diff` lists them (the order is part of the answer: the list shows it).
fn assert_like_git(dir: &Path, commit: &str, parent: Option<&str>, what: &str) {
    let ours = native();
    let ours_files = ours.commit_files(&location(dir), commit, parent).unwrap();
    let git_files = oracle::commit_files(dir, commit, parent).unwrap();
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
    let mut command = common::command();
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
    let git_files = oracle::commit_files(&dir, &head, None).unwrap();
    assert_eq!(git_files.len(), 2, "{:?}", shown(&git_files));
    assert_eq!(shown(&ours), shown(&git_files));
}

/// Deletes a loose object (Git writes them read-only; on Windows that stops the delete).
#[allow(clippy::permissions_set_readonly_false)]
fn remove_object(object: &Path) {
    let mut permissions = std::fs::metadata(object).unwrap().permissions();
    permissions.set_readonly(false);
    std::fs::set_permissions(object, permissions).unwrap();
    std::fs::remove_file(object).unwrap();
}

/// Git with `input` on its standard input (`fast-import`, `mktree`).
fn git_input(dir: &Path, args: &[&str], input: &[u8]) -> String {
    let mut command = common::command();
    command
        .current_dir(dir)
        .args(args)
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
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A repository with two commits that change the file at `depth` folders down, made with `fast-import` (no file system).
fn deep_repository(sb: &Sandbox, depth: usize) -> (PathBuf, String) {
    let dir = repository(sb, "repo");
    let path = format!("{}f.txt", "d/".repeat(depth));
    let mut stream = Vec::new();
    for (mark, seconds, text) in [(1, 1_700_000_000, "one\n"), (2, 1_700_000_060, "two\n")] {
        stream.extend_from_slice(
            format!("commit refs/heads/main\nmark :{mark}\ncommitter A <a@example.com> {seconds} +0000\ndata 1\nx\n")
                .as_bytes(),
        );
        if mark == 2 {
            stream.extend_from_slice(b"from :1\n");
        }
        stream.extend_from_slice(format!("M 100644 inline {path}\ndata {}\n{text}\n", text.len()).as_bytes());
    }
    git_input(&dir, &["fast-import", "--quiet"], &stream);
    let head = git_ok(&dir, &["rev-parse", "main"]).trim().to_string();
    (dir, head)
}

/// H1: the comparison of two trees does not use the stack for every level of folders. History reads on a pool thread with
/// 1 MiB of stack, where a stack that overflows ends the whole program: a tree at Git's own depth limit is read on
/// such a thread, and one past the limit is refused as Git refuses it: Git reads a file under 2,048 folders and stops at
/// 2,049 (`fatal: exceeded maximum allowed tree depth`, checked against it below).
#[test]
fn a_tree_as_deep_as_git_reads_is_compared_on_a_small_stack() {
    let sb = Sandbox::new("cft_deep");
    let (dir, head) = deep_repository(&sb, 2_048);
    let expected = shown(&oracle::commit_files(&dir, &head, None).unwrap());
    assert!(expected.len() == 1 && expected[0].len() > 2 * 2_048, "{} files", expected.len());
    let git = native();
    let place = location(&dir);
    let listed = std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(move || git.commit_files(&place, &head, None).map(|files| shown(&files)))
        .unwrap()
        .join()
        .expect("the read ended without a crash")
        .expect("the files are listed");
    assert_eq!(listed, expected);

    let sb = Sandbox::new("cft_too_deep");
    let (dir, head) = deep_repository(&sb, 2_049);
    // Git itself refuses this one
    let refused = common::command()
        .current_dir(&dir)
        .args(["diff-tree", "-r", "--name-status", "HEAD~1", "HEAD"])
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("exceeded maximum allowed tree depth"));
    let git = native();
    let place = location(&dir);
    let error = std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(move || git.commit_files(&place, &head, None).map(|files| files.len()))
        .unwrap()
        .join()
        .expect("the read ended without a crash")
        .expect_err("past the depth limit Git stops, so does the read");
    assert!(error.to_string().contains("exceeded maximum allowed tree depth"), "{error}");
}

/// A tree made with `git mktree` (any mode, any name): `entries` are `mode type id<TAB>name`.
fn mktree(dir: &Path, entries: &[String]) -> String {
    git_input(dir, &["mktree"], format!("{}\n", entries.join("\n")).as_bytes())
}

/// A commit of `tree` after `parent`.
fn commit_tree(dir: &Path, tree: &str, parent: Option<&str>, time: i64) -> String {
    let mut args = vec!["commit-tree".to_string(), tree.to_string(), "-m".to_string(), "c".to_string()];
    if let Some(parent) = parent {
        args.extend(["-p".to_string(), parent.to_string()]);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    git_dated_ok(dir, time, &args).trim().to_string()
}

/// H2 and H3: a file stored with the legacy mode 100664 is a plain file to Git: it pairs as a rename with
/// a 100644 file, and a change of the mode bits that canonicalize alike is no change at all.
#[test]
fn a_legacy_file_mode_is_read_as_git_reads_it() {
    let sb = Sandbox::new("cft_legacy_mode");
    let dir = repository(&sb, "repo");
    let blob = |text: &str| {
        write(&dir, "object.tmp", text);
        let id = git_ok(&dir, &["hash-object", "-w", "object.tmp"]).trim().to_string();
        std::fs::remove_file(dir.join("object.tmp")).unwrap();
        id
    };
    let (one, two, three) = (
        blob("a text long enough to be a rename source\nline two\nline three\nline four\nline five\n"),
        blob("another text long enough to be a source\nsecond\nthird\nfourth\nfifth\nsixth\n"),
        blob("same\n"),
    );
    let entry = |mode: &str, id: &str, name: &str| format!("{mode} blob {id}\t{name}");
    let folder = |entries: &[String]| format!("040000 tree {}\tPLACE", mktree(&dir, entries));
    // 100664 -> 100644, an exact rename and a rename with a changed line
    let old_src = folder(&[entry("100664", &one, "one.txt"), entry("100664", &two, "two.txt")]).replace("PLACE", "src");
    let new_dst = folder(&[
        entry("100644", &one, "one.txt"),
        entry(
            "100644",
            &blob(&format!(
                "{}\nadded\n",
                "another text long enough to be a source\nsecond\nthird\nfourth\nfifth\nsixth"
            )),
            "two.txt",
        ),
    ])
    .replace("PLACE", "dst");
    let keep = entry("100664", &three, "legacy");
    let first_tree = mktree(&dir, &[old_src.clone(), keep.clone()]);
    let second_tree = mktree(&dir, &[new_dst, entry("100644", &three, "legacy")]);
    let first = commit_tree(&dir, &first_tree, None, T0);
    let second = commit_tree(&dir, &second_tree, Some(&first), T0 + 60);
    let ours = native().commit_files(&location(&dir), &second, None).unwrap();
    let git_files = oracle::commit_files(&dir, &second, None).unwrap();
    assert_eq!(shown(&ours), shown(&git_files));
    assert!(ours.iter().filter(|f| f.code == 'R').count() == 2, "{:?}", shown(&ours));
    // only the mode bits differ (100664 to 100644, the same blob): nothing is listed, as Git lists nothing
    let third_tree = mktree(&dir, &[old_src, entry("100644", &three, "legacy")]);
    let third = commit_tree(&dir, &third_tree, Some(&first), T0 + 120);
    let ours = native().commit_files(&location(&dir), &third, None).unwrap();
    let git_files = oracle::commit_files(&dir, &third, None).unwrap();
    assert_eq!(shown(&ours), shown(&git_files));
    assert!(ours.is_empty(), "{:?}", shown(&ours));
}

/// Trees whose entries are not in Git's order, as other programs have written them: Git lists such a commit all the same. One
/// that has a name twice is refused, and the refusal names it.
///
/// Known: where a changed folder stands far from its place in one of the two trees, Git lists its files twice, as deleted and as
/// added. Here a file that both commits have is a modified one.
#[test]
fn trees_out_of_order_are_listed_as_git_lists_them() {
    let sb = Sandbox::new("cft_out_of_order");
    let dir = repository(&sb, "repo");
    let object = |kind: &str, content: &[u8]| {
        git_input(&dir, &["hash-object", "-w", "-t", kind, "--literally", "--stdin"], content)
    };
    let tree = |entries: &[(&str, &str, &str)]| {
        let mut content = Vec::new();
        for (mode, name, id) in entries {
            content.extend_from_slice(format!("{mode} {name}\0").as_bytes());
            content.extend((0..id.len()).step_by(2).map(|at| u8::from_str_radix(&id[at..at + 2], 16).unwrap()));
        }
        object("tree", &content)
    };
    let (one, two) = (object("blob", b"one\n"), object("blob", b"two\n"));
    let (one, two) = (one.as_str(), two.as_str());
    let (before, after) = (tree(&[("100644", "f", one)]), tree(&[("100644", "f", two)]));
    let (before, after) = (before.as_str(), after.as_str());
    const FILE: &str = "100644";
    const FOLDER: &str = "40000";
    let commits = |old: &[(&str, &str, &str)], new: &[(&str, &str, &str)]| {
        let first = commit_tree(&dir, &tree(old), None, T0);
        let second = commit_tree(&dir, &tree(new), Some(&first), T0 + 60);
        (first, second)
    };
    let in_order = [(FILE, "a", one), (FILE, "a-b", one), (FILE, "d", one)];
    let turned = [(FILE, "d", two), (FILE, "a-b", one), (FILE, "a", one)];
    let like_files = [(FOLDER, "a", before), (FILE, "a-b", one), (FILE, "b", one)];
    let like_files_too = [(FOLDER, "a", after), (FILE, "a-b", one), (FILE, "b", two)];
    for (old, new, count, shape) in [
        (&in_order[..], &turned[..], 1, "only the new tree is out of order"),
        (&turned[..], &in_order[..], 1, "only the old tree is out of order"),
        (&turned[..], &[(FILE, "d", one), turned[1], turned[2]][..], 1, "both are, in the same way"),
        (&like_files[..], &like_files_too[..], 2, "a folder in the place of a file with its name"),
        (
            &[(FILE, "a.txt", one), (FOLDER, "a", before)][..],
            &[(FILE, "a.txt", one), (FOLDER, "a", after)][..],
            1,
            "in order",
        ),
    ] {
        let (first, second) = commits(old, new);
        assert_like_git(&dir, &second, None, shape);
        assert_like_git(&dir, &first, Some(&second), shape);
        assert_eq!(native().commit_files(&location(&dir), &second, None).unwrap().len(), count, "{shape}");
    }
    let far = [(FILE, "d", one), (FOLDER, "c", after), (FILE, "a-b", one), (FILE, "a", one)];
    let (_, second) = commits(&[(FILE, "a", one), (FILE, "a-b", one), (FOLDER, "c", before), (FILE, "d", one)], &far);
    assert_eq!(shown(&oracle::commit_files(&dir, &second, None).unwrap()), ["D c/f None", "A c/f None"]);
    assert_eq!(shown(&native().commit_files(&location(&dir), &second, None).unwrap()), ["M c/f None"]);
    for twice in [
        &[(FILE, "a", one), (FILE, "a", two)][..],
        &[(FILE, "a", one), (FILE, "a-b", one), (FOLDER, "a", before)][..],
        &[(FILE, "a", two), (FILE, "b", one), (FILE, "a", one)][..],
    ] {
        let (_, second) = commits(&[(FILE, "a", one)], twice);
        let error = native().commit_files(&location(&dir), &second, None).unwrap_err().to_string();
        assert!(error.contains(&tree(twice)) && error.contains("duplicate entries"), "{error}");
    }
}

/// H4: an object that cannot be read is named, and is not blamed on renames or a setting.
#[test]
fn a_missing_object_is_named_and_is_not_blamed_on_renames() {
    let sb = Sandbox::new("cft_missing_tree");
    let dir = repository(&sb, "repo");
    write(&dir, "d/inner/a.txt", "one\n");
    write(&dir, "b.txt", "bee\n");
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    write(&dir, "d/inner/a.txt", "two\n");
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0 + 60, &["commit", "-q", "-m", "second"]);
    let head = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    let tree = git_ok(&dir, &["rev-parse", "HEAD:d/inner"]).trim().to_string();
    let object = dir.join(".git/objects").join(&tree[..2]).join(&tree[2..]);
    remove_object(&object);
    let error = native().commit_files(&location(&dir), &head, None).expect_err("a tree is missing");
    let text = error.to_string();
    assert!(text.contains(&tree), "the missing object is named: {text}");
    assert!(!text.contains("renames"), "{text}");
}

/// Two commits with files in 1,200 folders on three levels, made with `fast-import`. The second changes, adds, deletes and
/// moves files in nearly all of them, puts folders in the place of files, and takes some folders away.
fn wide_repository(sb: &Sandbox, name: &str) -> (PathBuf, String) {
    let dir = repository(sb, name);
    let mut stream = String::from("commit refs/heads/main\ncommitter A <a@example.com> 1700000000 +0000\ndata 1\n1\n");
    let put = |stream: &mut String, path: &str, text: &str| {
        *stream += &format!("M 100644 inline {path}\ndata {}\n{text}\n", text.len());
    };
    let folders =
        || (0..1_200).map(|number| (number, format!("part{}/group{}/folder{number}", number % 6, number % 30)));
    for (number, folder) in folders() {
        put(&mut stream, &format!("{folder}/one.txt"), &format!("one of {number}\n"));
        put(&mut stream, &format!("{folder}/two.txt"), &format!("two of {number}, long enough to be moved\n"));
    }
    stream += "commit refs/heads/main\ncommitter A <a@example.com> 1700000060 +0000\ndata 1\n2\n";
    for (number, folder) in folders() {
        match number % 8 {
            0..=2 | 7 if number % 40 != 7 => {
                put(&mut stream, &format!("{folder}/one.txt"), &format!("changed in {number}\n"))
            }
            3 => put(&mut stream, &format!("{folder}/new/below.txt"), &format!("new in {number}\n")),
            4 => stream += &format!("D {folder}/one.txt\n"),
            5 if number % 40 == 5 => stream += &format!("R {folder}/two.txt {folder}/moved.txt\n"),
            5 => {}
            6 => put(&mut stream, &format!("{folder}/one.txt/inner.txt"), &format!("a folder now, {number}\n")),
            _ => stream += &format!("D {folder}\n"),
        }
    }
    git_input(&dir, &["fast-import", "--quiet"], stream.as_bytes());
    let head = git_ok(&dir, &["rev-parse", "main"]).trim().to_string();
    (dir, head)
}

/// Where many folders changed, several threads read them: the list is Git's, for a commit and for two branches, and a folder
/// that is not there is named.
#[test]
fn a_commit_of_many_folders_is_listed_as_git_lists_it() {
    let sb = Sandbox::new("cft_wide");
    let (dir, head) = wide_repository(&sb, "repo");
    let expected = oracle::commit_files(&dir, &head, None).unwrap();
    assert!(expected.len() > 900 && expected.iter().any(|file| file.code == 'R'), "{}", expected.len());
    let ours = native();
    for turn in 0..5 {
        let files = ours.commit_files(&location(&dir), &head, None).unwrap();
        assert!(shown(&files) == shown(&expected), "turn {turn}");
    }
    let parent = git_ok(&dir, &["rev-parse", "main~1"]).trim().to_string();
    let files = ours.list_changed_files(&location(&dir), &head, &parent, &sgd_core::Cancel::new()).unwrap();
    assert_eq!(shown(&files), shown(&oracle::commit_files(&dir, &parent, Some(&head)).unwrap()));

    // (every object on its own, so that one can go)
    let loose = repository(&sb, "loose");
    let pack = std::fs::read_dir(dir.join(".git/objects/pack")).unwrap().map(|file| file.unwrap().path());
    let pack = pack.into_iter().find(|file| file.extension().is_some_and(|end| end == "pack")).unwrap();
    git_input(&loose, &["unpack-objects", "-q"], &std::fs::read(pack).unwrap());
    let tree = git_ok(&loose, &["rev-parse", &format!("{head}:part3/group9/folder609")]).trim().to_string();
    remove_object(&loose.join(".git/objects").join(&tree[..2]).join(&tree[2..]));
    let error = ours.commit_files(&location(&loose), &head, None).expect_err("a tree is missing");
    assert!(error.to_string().contains(&tree), "{error}");
}

/// H8: a blob that rename detection needs and that is missing is named, as a tree is, and is not blamed on renames.
#[test]
fn a_missing_blob_of_a_rename_candidate_is_named() {
    let sb = Sandbox::new("cft_missing_blob");
    let dir = repository(&sb, "repo");
    write(&dir, "old.txt", "a text long enough to be a rename source\nline two\nline three\nline four\nline five\n");
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    // the same text with one line changed under another name: a rename candidate that has to be read
    git_ok(&dir, &["mv", "old.txt", "new.txt"]);
    write(&dir, "new.txt", "a text long enough to be a rename source\nline two\nline three\nline four\nline 5\n");
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0 + 60, &["commit", "-q", "-m", "second"]);
    let head = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    let blob = git_ok(&dir, &["rev-parse", "HEAD:new.txt"]).trim().to_string();
    remove_object(&dir.join(".git/objects").join(&blob[..2]).join(&blob[2..]));
    let error = native().commit_files(&location(&dir), &head, None).expect_err("a blob is missing");
    let text = error.to_string();
    assert!(text.contains(&blob), "the missing object is named: {text}");
    assert!(!text.contains("renames"), "{text}");
}

/// A body of `lines` lines that is alike across files (the rename score depends on it): `seed` changes a few of them.
fn body(lines: usize, seed: usize) -> String {
    (0..lines)
        .map(|n| if n % 7 == seed % 7 { format!("changed {seed} {n}\n") } else { format!("common line {n}\n") })
        .collect()
}

/// Renames the way `git diff -M -l500` pairs them: equal similarity (the tie goes to the same file name, then to the order),
/// a pool of deleted and created files above the 500 candidates (Git pairs nothing beyond the exact copies), a copy of
/// one content to two names, and the file-name match that wins over a better score.
#[test]
fn renames_and_ties_are_paired_as_git_pairs_them() {
    let sb = Sandbox::new("cft_rename_ties");
    let dir = repository(&sb, "repo");
    // ties: two deleted files equally like each of two created ones
    write(&dir, "old/a.txt", &body(40, 1));
    write(&dir, "old/b.txt", &body(40, 1));
    write(&dir, "dir1/same.txt", &body(30, 2));
    write(&dir, "dir2/same.txt", &body(30, 2));
    write(&dir, "dir3/other.txt", &body(30, 3));
    // exact copies: one content, two deleted and one created
    write(&dir, "copy/one.txt", "identical content\n");
    write(&dir, "copy/two.txt", "identical content\n");
    // a pool above the candidate limit: 520 deleted, 520 created, none exact
    for n in 0..520 {
        write(&dir, &format!("pool/old{n}.txt"), &body(20, n + 10));
    }
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "base"]);
    let base = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    for gone in
        ["old/a.txt", "old/b.txt", "dir1/same.txt", "dir2/same.txt", "dir3/other.txt", "copy/one.txt", "copy/two.txt"]
    {
        std::fs::remove_file(dir.join(gone)).unwrap();
    }
    write(&dir, "new/x.txt", &body(40, 1).replace("common line 3\n", "common line three\n"));
    write(&dir, "new/y.txt", &body(40, 1).replace("common line 5\n", "common line five\n"));
    write(&dir, "other1/same.txt", &body(30, 2).replace("common line 4\n", "common line four\n"));
    write(&dir, "dir3/moved.txt", &body(30, 3).replace("common line 9\n", "common line nine\n"));
    write(&dir, "copy/three.txt", "identical content\n");
    std::fs::remove_dir_all(dir.join("pool")).unwrap();
    for n in 0..520 {
        write(&dir, &format!("pool2/new{n}.txt"), &body(20, n + 10).replace("common line 1\n", "common line one\n"));
    }
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0 + 60, &["commit", "-q", "-m", "moves"]);
    let tip = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    assert_like_git(&dir, &tip, Some(&base), "ties, exact copies and a pool above the candidate limit");
}

/// `diff.relative` has no effect where the app's Git runs (at the repository's root), so the built-in answer is the same with
/// it on; `diff.orderFile` changes the order, which is not reproduced: it is declined by name, never answered differently.
#[test]
fn diff_relative_changes_nothing_and_an_order_file_is_named() {
    let sb = Sandbox::new("cft_relative");
    let dir = repository(&sb, "repo");
    write(&dir, "a/one.txt", "one\n");
    write(&dir, "b/two.txt", "two\n");
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "base"]);
    write(&dir, "a/one.txt", "one changed\n");
    write(&dir, "b/two.txt", "two changed\n");
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0 + 60, &["commit", "-q", "-m", "second"]);
    let tip = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    git_ok(&dir, &["config", "diff.relative", "true"]);
    assert_like_git(&dir, &tip, None, "diff.relative");
    git_ok(&dir, &["config", "--unset", "diff.relative"]);
    write(&dir, "order.txt", "b/*\na/*\n");
    git_ok(&dir, &["config", "diff.orderFile", "order.txt"]);
    let error = native().commit_files(&location(&dir), &tip, None).expect_err("declined by name");
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
}
