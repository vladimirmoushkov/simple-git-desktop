//! Review finding H1 of nogit/wire-switch: on Windows a name has aliases (`.git.`, `GIT~1`, `.git /config`, `x.` for
//! `x`), and a delete or a write by an alias reaches Git's own folder or another file. `remove_untracked` and the
//! writer act only on a name that is one exactly, byte for byte, in its folder's listing.

use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{remove_untracked, switch_branch};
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
        reading: sgd_core::native_write::worktree_guard::Reading::new(&sgd_core::Cancel::new()),
    };
    let mut index = repo.index().unwrap();
    index.read(true).unwrap();
    let token = prove_move(&request, &repo, &index).expect("the proof lets the name through with protectNTFS off");
    let stopped = match worktree_writer::apply(token, &repo, &mut index) {
        Ok(_) => panic!("the writer wrote a name this system reads as another"),
        Err(stopped) => stopped,
    };
    assert!(stopped.cause.contains("is not a plain name inside the working folder"), "{}", stopped.cause);
    assert!(!stopped.changed);
    assert!(!d.join("GIT~2").exists());
}

/// The index a move edits belongs to no repository meanwhile, so libgit2 does not read `core.protectHFS` when an entry is
/// added: the proof refuses such a name before a file changes. Git refuses it too. Without the proof's look the file is
/// written and the switch succeeds.
#[test]
fn a_switch_refuses_a_spelling_of_gits_folder_that_only_protect_hfs_names() {
    use git2::{ObjectType, Repository, Signature, Time};
    let sb = Sandbox::new("h1_hfs");
    let pair = Pair::new(&sb);
    let folder = ".gi\u{200c}t";
    pair.both(|d| {
        git_ok(d, &["config", "core.protectHFS", "true"]);
        let repo = Repository::open(d).unwrap();
        let odb = repo.odb().unwrap();
        let parent = repo.revparse_single("main").unwrap().peel_to_commit().unwrap();
        let raw = |entries: Vec<(&str, &str, git2::Oid)>| {
            let mut raw = Vec::new();
            for (mode, name, id) in entries {
                raw.extend_from_slice(format!("{mode} {name}\0").as_bytes());
                raw.extend_from_slice(id.as_bytes());
            }
            odb.write(ObjectType::Tree, &raw).unwrap()
        };
        let blob = repo.blob(b"x\n").unwrap();
        let inner = raw(vec![("100644", "x", blob)]);
        let tree = repo.find_tree(raw(vec![("40000", folder, inner), ("100644", "a.txt", blob)])).unwrap();
        let who = Signature::new("Fixture Committer", "committer@example.com", &Time::new(T0 + 700, 0)).unwrap();
        repo.commit(Some("refs/heads/t"), &who, &who, "a name", &tree, &[&parent]).unwrap();
    });
    assert!(!git_try(&pair.git, &["switch", "-q", "t"]).ok(), "Git switches");
    let before = snapshot(&pair.native);
    let answer = switch_branch(&native(), &pair.location(), "t", &Cancel::new());
    let said = format!("{:#}", answer.expect_err("the switch was refused"));
    assert!(said.contains("nothing was changed"), "{said}");
    assert_eq!(snapshot(&pair.native), before, "nothing changed");
    assert!(!pair.native.join(folder).exists());
}

/// What an index without a repository refuses to take, the writer refuses before it changes a file, whatever
/// `core.protectNTFS` says: so no entry can fail when the files are there already.
#[test]
fn a_name_the_index_would_not_take_never_gets_as_far_as_the_index() {
    use sgd_core::native_write::path_rules::{alias_problem, only_plain_components};
    let names = [
        ".git",
        ".git/HEAD",
        ".GIT/x",
        "z/.git/x",
        ".git.",
        "GIT~1",
        "git~1",
        "GIT~2",
        ".git./HEAD",
        "GIT~1/HEAD",
        "z/git~1/x",
        ".git /config",
        ".git./objects",
        ".git::$INDEX_ALLOCATION/HEAD",
        ".GIT./config",
        "../x",
        "a/../x",
        "a//x",
        "a.txt",
        "z/a.txt",
        "git",
        ".gitignore",
        "git~x",
    ];
    let mut refused = 0;
    for name in names {
        let entry = git2::IndexEntry {
            ctime: git2::IndexTime::new(0, 0),
            mtime: git2::IndexTime::new(0, 0),
            dev: 0,
            ino: 0,
            mode: 0o100644,
            uid: 0,
            gid: 0,
            file_size: 0,
            id: git2::Oid::ZERO_SHA1,
            flags: 0,
            flags_extended: 0,
            path: name.as_bytes().to_vec(),
        };
        if git2::Index::new().unwrap().add(&entry).is_err() {
            refused += 1;
            assert!(alias_problem(name).is_some() || !only_plain_components(name), "{name} gets to the index");
        }
    }
    assert!(refused > 10, "{refused}");
}

/// A file and a folder of one name, in both directions, with the entries as Git leaves them.
#[test]
fn a_switch_between_a_file_and_a_folder_of_one_name_leaves_gits_index() {
    let sb = Sandbox::new("h1_file_folder");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "x", "a file\n");
        write(d, "y/one", "in a folder\n");
        write(d, "y/two", "in a folder\n");
        git_ok(d, &["add", "x", "y"]);
        git_dated_ok(d, T0 + 800, &["commit", "-q", "-m", "x is a file"]);
        git_ok(d, &["switch", "-q", "-c", "swapped"]);
        std::fs::remove_file(d.join("x")).unwrap();
        std::fs::remove_dir_all(d.join("y")).unwrap();
        write(d, "x/one", "in a folder\n");
        write(d, "y", "a file\n");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 860, &["commit", "-q", "-m", "x is a folder"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    for to in ["swapped", "main"] {
        git_dated_ok(&pair.git, T0 + 900, &["switch", "-q", to]);
        switch_branch(&native(), &pair.location(), to, &Cancel::new()).unwrap();
        assert_eq!(git_ok(&pair.native, &["ls-files", "-s"]), git_ok(&pair.git, &["ls-files", "-s"]), "{to}");
        assert_eq!(git_ok(&pair.native, &["status", "--porcelain"]), "", "{to}");
    }
}
