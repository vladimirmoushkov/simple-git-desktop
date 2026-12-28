//! The first checkout of a native clone and `.gitattributes` (recheck 2, finding 4): a file of Git LFS or with a
//! `working-tree-encoding` is written as it is stored and named in the notice that goes with the
//! success; every other file holds the bytes Git writes, also where libgit2 reads the attributes wrongly (a quoted
//! pattern). The installed Git makes the same clone as the oracle.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable();
    let empty = std::env::temp_dir().join(format!("simplegit-cloneattr-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    common::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// A bare remote whose files were committed first and whose `.gitattributes` came in a later commit, so Git stored the
/// bytes below as they are (nothing is converted on the way in).
fn remote_with_attributes(sandbox: &Sandbox) -> PathBuf {
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let seed = sandbox.init("seed");
    run(&seed, &["config", "core.autocrlf", "false"]);
    sandbox.write(&seed, "a.crlf", "one\ntwo\n");
    sandbox.write(&seed, "quoted name.txt", "q1\nq2\n");
    sandbox.write(&seed, "id.txt", "$Id$\nx\n");
    sandbox.write(
        &seed,
        "big.lfs",
        "version https://git-lfs.github.com/spec/v1\noid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\nsize 5\n",
    );
    sandbox.write(&seed, "note.enc", "hello\n");
    sandbox.write(&seed, "mine.dat", "m\n");
    sandbox.write(&seed, "plain.txt", "p\n");
    sandbox.commit(&seed, "files");
    sandbox.write(
        &seed,
        ".gitattributes",
        "*.crlf text eol=crlf\n\"quoted name.txt\" text eol=crlf\nid.txt ident\n*.lfs filter=lfs diff=lfs merge=lfs -text\n\
         *.enc working-tree-encoding=UTF-16\n*.dat filter=mine text eol=crlf\n",
    );
    // Only the attributes file is added: `git add -A` would read every file whose stat data no longer matches the index
    // again (a file written in the same clock tick as the index, or touched by a scanner) and, with the encoding now set,
    // stop with "BOM is required in 'note.enc'". This rewrite, with the same bytes, makes that certain instead of rare.
    sandbox.write(&seed, "note.enc", "hello\n");
    run(&seed, &["add", ".gitattributes"]);
    run(&seed, &["commit", "--quiet", "-m", "attributes"]);
    run(&seed, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run(&seed, &["push", "--quiet", "origin", "main"]);
    remote
}

fn files(directory: &Path) -> Vec<String> {
    run(directory, &["ls-files"]).lines().map(str::to_string).collect()
}

#[test]
fn a_clone_writes_git_bytes_and_names_what_it_left_as_stored() {
    let sandbox = Sandbox::new("clone_attributes");
    let remote = remote_with_attributes(&sandbox);
    let oracle = sandbox.path(&["oracle"]);
    // Git LFS, where it is installed, would try to download the pointer's content: Git's own clone skips it, as the
    // engine's does.
    let skip = [("GIT_LFS_SKIP_SMUDGE", "1")];
    run_with(
        &skip,
        &sandbox.root,
        &[
            "-c",
            "core.autocrlf=false",
            "clone",
            "--quiet",
            "--no-hardlinks",
            remote.to_str().unwrap(),
            oracle.to_str().unwrap(),
        ],
    );

    let git = native();
    let ours = sandbox.path(&["engine"]);
    let (location, notes) = git
        .clone_repository_noticing(&path_text(&remote), &ours, None, &Cancel::new(), None)
        .expect("the clone succeeds");
    assert!(location.worktree_path.is_some());

    // every file that is not named holds Git's bytes
    let named = ["note.enc", "big.lfs"];
    assert_eq!(files(&ours), files(&oracle));
    for file in files(&ours) {
        if named.contains(&file.as_str()) {
            continue;
        }
        let (ours_bytes, theirs_bytes) =
            (std::fs::read(ours.join(&file)).unwrap(), std::fs::read(oracle.join(&file)).unwrap());
        assert_eq!(ours_bytes, theirs_bytes, "{file}");
    }
    assert_eq!(std::fs::read(ours.join("a.crlf")).unwrap(), b"one\r\ntwo\r\n");
    assert_eq!(std::fs::read(ours.join("quoted name.txt")).unwrap(), b"q1\r\nq2\r\n");
    assert!(std::fs::read_to_string(ours.join("id.txt")).unwrap().starts_with("$Id: "), "ident is expanded");
    // the settings have no command for the filter of this one, so it is a file like any other
    // (with a command: `native_clone_writer`, `the_attributes_of_the_tree_decide_the_bytes`)
    assert_eq!(std::fs::read(ours.join("mine.dat")).unwrap(), b"m\r\n");
    // what is named is stored as it is: the pointer for Git LFS, the bytes of the other
    assert!(std::fs::read_to_string(ours.join("big.lfs")).unwrap().starts_with("version https://git-lfs.github.com/"));
    assert_eq!(std::fs::read(ours.join("note.enc")).unwrap(), b"hello\n");
    // Git, with the same stored bytes, shows the clone as clean
    assert_eq!(run_with(&skip, &ours, &["status", "--porcelain"]), "");

    let all = notes.join("\n");
    assert!(all.contains("big.lfs") && all.contains("Git LFS") && all.contains("not downloaded"), "{all}");
    assert!(all.contains("note.enc") && all.contains("working-tree-encoding"), "{all}");
    for plain in ["a.crlf", "quoted name.txt", "id.txt", "plain.txt", "mine.dat"] {
        assert!(!all.contains(plain), "{plain} is not named: {all}");
    }
}

#[test]
fn a_clone_without_such_attributes_has_no_notice() {
    let sandbox = Sandbox::new("clone_attributes_none");
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let seed = sandbox.init("seed");
    sandbox.write(&seed, "a.txt", "a\n");
    sandbox.commit(&seed, "one");
    run(&seed, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run(&seed, &["push", "--quiet", "origin", "main"]);
    let git = native();
    let ours = sandbox.path(&["engine"]);
    let (_, notes) = git.clone_repository_noticing(&path_text(&remote), &ours, None, &Cancel::new(), None).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
}

/// R1: a file `A` and a file `a/victim.txt` in one repository. On a disk that ignores capitals only one of them can
/// be in the working folder; the notice says so (Git's clone warns), and nothing outside the clone is touched. On a disk
/// that keeps capitals both are there and nothing is said.
#[test]
fn paths_that_collide_in_capitals_are_named() {
    let sandbox = Sandbox::new("clone_collision");
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let seed = sandbox.init("seed");
    run(&seed, &["config", "core.autocrlf", "false"]);
    sandbox.write(&seed, "other.txt", "o\n");
    let id = {
        let output = common::command().current_dir(&seed).args(["hash-object", "-w", "other.txt"]).output().unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    for path in ["A", "a/victim.txt"] {
        run(&seed, &["update-index", "--add", "--cacheinfo", &format!("100644,{id},{path}")]);
    }
    run(&seed, &["commit", "--quiet", "-m", "collide", "--no-verify"]);
    run(&seed, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run(&seed, &["push", "--quiet", "origin", "main"]);
    let outside = sandbox.write(&sandbox.root, "outside.txt", "mine\n");
    let ours = sandbox.path(&["engine"]);
    let (_, notes) =
        native().clone_repository_noticing(&path_text(&remote), &ours, None, &Cancel::new(), None).unwrap();
    assert_eq!(std::fs::read(&outside).unwrap(), b"mine\n");
    let names: Vec<String> =
        std::fs::read_dir(&ours).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    let both = names.iter().any(|n| n == "A") && names.iter().any(|n| n == "a");
    let all = notes.join("\n");
    if both {
        assert!(!all.contains("capitals"), "{all}");
    } else {
        assert!(all.contains("differ only in capitals") && all.contains("(A, a/victim.txt)"), "{all}");
        assert!(all.contains("a/victim.txt"), "{all}");
    }
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
