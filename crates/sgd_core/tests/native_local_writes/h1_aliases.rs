//! Review finding H1 of nogit/wire-switch: on Windows a name has aliases (`.git.`, `GIT~1`, `.git /config`, `x.` for
//! `x`), and a delete or a write by an alias reaches Git's own folder or another file. `remove_untracked` and the
//! writer act only on a name that is one exactly, byte for byte, in its folder's listing.

use super::support::*;
#[cfg(windows)]
use sgd_core::Cancel;
use sgd_core::native_write::remove_untracked;
#[cfg(windows)]
use sgd_core::native_write::switch_branch;
#[cfg(windows)]
use std::path::Path;

fn paths(list: &[&str]) -> Vec<String> {
    list.iter().map(|p| p.to_string()).collect()
}

fn repo_folder(name: &str) -> (Sandbox, std::path::PathBuf) {
    let sb = Sandbox::new(name);
    let dir = sb.path("work");
    std::fs::create_dir_all(dir.join(".git/objects")).unwrap();
    std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(dir.join(".git/config"), "[core]\n").unwrap();
    std::fs::write(dir.join(".git/objects/o"), "o").unwrap();
    std::fs::write(dir.join("keep.txt"), "kept\n").unwrap();
    (sb, dir)
}

/// A file whose name Windows would otherwise rewrite (`x.` becomes `x`), made through the `\\?\` form.
#[cfg(windows)]
fn literal(dir: &Path, name: &str, text: &str) -> bool {
    let path = format!("\\\\?\\{}\\{name}", dir.to_string_lossy().replace('/', "\\"));
    std::fs::write(path, text).is_ok()
}

#[test]
fn every_spelling_of_gits_own_folder_is_refused_and_nothing_is_removed() {
    let (_sb, dir) = repo_folder("h1_dotgit");
    let given = paths(&[
        ".git.",
        "GIT~1",
        "git~1",
        ".git./HEAD",
        "GIT~1/HEAD",
        ".git /config",
        ".git./objects",
        ".git::$INDEX_ALLOCATION/HEAD",
        ".GIT./config",
    ]);
    let out = remove_untracked(&dir, &given);
    assert!(out.removed.is_empty(), "{out:?}");
    assert_eq!(out.notices.len(), given.len(), "{:?}", out.notices);
    for file in [".git/HEAD", ".git/config", ".git/objects/o", "keep.txt"] {
        assert!(dir.join(file).is_file(), "{file} is still there");
    }
}

#[test]
fn a_name_ending_in_a_dot_or_a_space_never_reaches_another_file() {
    let (_sb, dir) = repo_folder("h1_trailing");
    std::fs::write(dir.join("x"), "tracked\n").unwrap();
    #[cfg(windows)]
    assert!(literal(&dir, "x.", "untracked\n"), "this account cannot make a name with a trailing dot");
    // elsewhere these are names like any other: each file goes, and only it
    #[cfg(not(windows))]
    for name in ["x.", "x ", "keep.txt."] {
        std::fs::write(dir.join(name), "untracked\n").unwrap();
    }
    let given = paths(&["x.", "x ", "keep.txt."]);
    let out = remove_untracked(&dir, &given);
    #[cfg(windows)]
    {
        assert!(out.removed.is_empty(), "{out:?}");
        assert_eq!(out.notices.len(), 3, "{:?}", out.notices);
    }
    #[cfg(not(windows))]
    {
        assert_eq!(out.removed, given, "{out:?}");
        assert!(out.notices.is_empty(), "{:?}", out.notices);
        assert!(given.iter().all(|name| !dir.join(name).exists()), "the named files are gone");
    }
    assert_eq!(std::fs::read_to_string(dir.join("x")).unwrap(), "tracked\n", "the tracked file stays");
    assert!(dir.join("keep.txt").is_file());
    #[cfg(windows)]
    {
        let wide = format!("\\\\?\\{}\\x.", dir.to_string_lossy().replace('/', "\\"));
        assert!(std::fs::metadata(wide).is_ok(), "x. is still there, the notice says it was left");
    }
}

#[cfg(windows)]
#[test]
fn the_exact_name_goes_and_its_alias_stays() {
    let (_sb, dir) = repo_folder("h1_exact");
    std::fs::write(dir.join("x"), "plain\n").unwrap();
    assert!(literal(&dir, "x.", "dotted\n"));
    let out = remove_untracked(&dir, &paths(&["x"]));
    assert_eq!(out.removed, paths(&["x"]), "{out:?}");
    // `x.` is another file: it is not what was asked for, and it is still there
    let wide = format!("\\\\?\\{}\\x.", dir.to_string_lossy().replace('/', "\\"));
    assert!(std::fs::metadata(wide).is_ok(), "x. is another file and stays");
}

#[cfg(windows)]
#[test]
fn a_folder_that_holds_a_name_with_a_dot_is_emptied_by_its_exact_names() {
    let (_sb, dir) = repo_folder("h1_inside");
    std::fs::create_dir_all(dir.join("build")).unwrap();
    assert!(literal(&dir, "build\\y.", "inside\n"));
    assert!(literal(&dir, "build\\z ", "inside\n"));
    let out = remove_untracked(&dir, &paths(&["build"]));
    assert_eq!(out.removed, paths(&["build"]), "{out:?}");
    assert!(!dir.join("build").exists());
    assert!(dir.join(".git/HEAD").is_file() && dir.join("keep.txt").is_file());
}

#[cfg(windows)]
#[test]
fn a_part_spelled_with_other_capitals_or_a_short_name_is_not_the_name_on_the_disk() {
    let (_sb, dir) = repo_folder("h1_spelling");
    std::fs::create_dir_all(dir.join("Build/Output")).unwrap();
    std::fs::write(dir.join("Build/Output/long file name.txt"), "o").unwrap();
    // the capitals differ: another spelling of the same name, so it may not be the file that was asked for
    let out = remove_untracked(&dir, &paths(&["build", "Build/output", "Build/Output/LONG FILE NAME.txt"]));
    assert!(out.removed.is_empty(), "{out:?}");
    assert_eq!(out.notices.len(), 3, "{:?}", out.notices);
    assert!(dir.join("Build/Output/long file name.txt").is_file());
    // the exact spelling goes
    let out = remove_untracked(&dir, &paths(&["Build"]));
    assert_eq!(out.removed, paths(&["Build"]), "{out:?}");
}

/// The writer's own lock: with `core.protectNTFS` off the guard lets `GIT~1` through (Git would write it), and the
/// writer still must not act on a name that is Git's folder on this system.
#[cfg(windows)]
#[test]
fn the_writer_never_writes_by_a_short_name_of_gits_folder_even_with_protect_ntfs_off() {
    use git2::{ObjectType, Repository, Signature, Time};
    let sb = Sandbox::new("h1_writer");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "core.protectNTFS", "false"]);
        let repo = Repository::open(d).unwrap();
        let parent = repo.revparse_single("main").unwrap().peel_to_commit().unwrap();
        let mut entries: Vec<(String, String, git2::Oid)> = Vec::new();
        parent.tree().unwrap().iter().for_each(|entry| {
            entries.push((format!("{:o}", entry.filemode()), entry.name().unwrap().to_string(), entry.id()));
        });
        entries.push(("100644".to_string(), "GIT~1".to_string(), repo.blob(b"x\n").unwrap()));
        entries.sort_by(|a, b| a.1.cmp(&b.1));
        let mut raw = Vec::new();
        for (mode, name, id) in &entries {
            raw.extend_from_slice(format!("{mode} {name}\0").as_bytes());
            raw.extend_from_slice(id.as_bytes());
        }
        let tree = repo.find_tree(repo.odb().unwrap().write(ObjectType::Tree, &raw).unwrap()).unwrap();
        let who = Signature::new("Fixture Committer", "committer@example.com", &Time::new(T0 + 700, 0)).unwrap();
        repo.commit(Some("refs/heads/t"), &who, &who, "short name", &tree, &[&parent]).unwrap();
    });
    let before = snapshot(&pair.native);
    let result = switch_branch(&native(), &pair.location(), "t", &Cancel::new());
    assert!(result.is_err(), "the switch to a tree with GIT~1 was refused");
    assert_eq!(snapshot(&pair.native), before, "nothing changed");
    assert!(pair.native.join(".git/HEAD").is_file(), "Git's folder is whole");
    assert!(!pair.native.join("GIT~1").is_file());
}

/// N1: the writer's lock is reached by calling the writer itself. With `core.protectNTFS` off the proof lets `GIT~2`
/// through (Git would write it), and the writer must still not act on a name this system may read as Git's own folder.
/// Without the writer's check this test fails: the file is written.
#[cfg(windows)]
#[test]
fn the_writer_refuses_a_name_the_proof_let_through_with_protect_ntfs_off() {
    use sgd_core::native_write::checkout_guards::Change;
    use sgd_core::native_write::worktree_guard::{MoveRequest, Wording, prove_move};
    use sgd_core::native_write::worktree_writer;
    let sb = Sandbox::new("h1_writer_direct");
    let pair = Pair::new(&sb);
    let d = pair.native.clone();
    git_ok(&d, &["config", "core.protectNTFS", "false"]);
    let repo = git2::Repository::open(&d).unwrap();
    let blob = repo.blob(b"x\n").unwrap();
    let changes = vec![Change { path: "GIT~2".to_string(), old: None, new: Some((blob, 0o100644)) }];
    let git = native();
    let location = pair.location();
    let request = MoveRequest {
        git: &git,
        location: &location,
        operation: "switch branches",
        wording: Wording::SWITCH,
        changes: &changes,
    };
    let mut index = repo.index().unwrap();
    index.read(true).unwrap();
    let token = prove_move(&request, &repo, &index).expect("the proof lets the name through with protectNTFS off");
    let stopped = match worktree_writer::apply(token, &mut index) {
        Ok(_) => panic!("the writer wrote a name this system reads as another"),
        Err(stopped) => stopped,
    };
    assert!(stopped.cause.contains("is not a plain name inside the working folder"), "{}", stopped.cause);
    assert!(!stopped.changed);
    assert!(!d.join("GIT~2").exists());
}
