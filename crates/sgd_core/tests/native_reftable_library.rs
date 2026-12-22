//! libgit2's reftable backend, called directly: the engine still refuses reftable repositories, but whatever reads them
//! later must never take a store it cannot read for an empty one (third_party/libgit2-sys/README.md, patch 11).
//! Git makes every repository here, and Git is asked afterwards what is in it.

mod common;

use common::{Sandbox, run};
use git2::{ErrorCode, Oid, Repository};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A reftable repository with three commits on `main`, made by Git in the folder `name`.
fn reftable_repository(sandbox: &Sandbox, name: &str) -> PathBuf {
    common::require_git_at_least(2, 45);
    let repo = sandbox.path(&[name]);
    std::fs::create_dir_all(&repo).unwrap();
    run(&repo, &["init", "--quiet", "--initial-branch=main", "--ref-format=reftable"]);
    run(&repo, &["config", "core.longpaths", "true"]);
    for i in 1..=3 {
        sandbox.write(&repo, "file.txt", &format!("line {i}\n"));
        sandbox.commit(&repo, &format!("commit {i}"));
    }
    repo
}

fn id_of(repo: &Path, name: &str) -> Oid {
    Oid::from_str(run(repo, &["rev-parse", name]).trim()).unwrap()
}

/// What Git lists below `refs/`, and what libgit2 lists: `<name> <id>`.
fn git_references(repo: &Path) -> BTreeSet<String> {
    run(repo, &["for-each-ref", "--format=%(refname) %(objectname)"]).lines().map(String::from).collect()
}

fn library_references(repo: &Repository) -> BTreeSet<String> {
    let references = repo.references().unwrap();
    references.flatten().map(|r| format!("{} {}", r.name().unwrap(), r.target().unwrap())).collect()
}

/// The files of a store, and the ones `tables.list` names (with `tables.list` itself).
fn stored_and_listed(store: &Path) -> (BTreeSet<String>, BTreeSet<String>) {
    let stored = std::fs::read_dir(store)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect::<BTreeSet<_>>();
    let mut listed: BTreeSet<String> =
        std::fs::read_to_string(store.join("tables.list")).unwrap().lines().map(String::from).collect();
    listed.insert("tables.list".to_string());
    (stored, listed)
}

/// Reads, writes, and lets Git confirm that every reference is still there.
fn reads_and_writes_like_git(checkout: &Path, store: &Path) {
    let head = id_of(checkout, "HEAD");
    let branch = run(checkout, &["symbolic-ref", "HEAD"]).trim().to_string();
    let before = git_references(checkout);
    {
        let repo = Repository::open(checkout).unwrap();
        let found = repo.head().unwrap();
        assert_eq!((found.name().unwrap(), found.target()), (branch.as_str(), Some(head)));
        assert_eq!(library_references(&repo), before);
        // enough writes for tables to be merged and the old ones deleted; `refs/worktree/` is in the worktree's own store
        for i in 0..8 {
            repo.reference(&format!("refs/tags/t{i}"), head, false, "").unwrap();
            repo.reference(&format!("refs/worktree/w{i}"), head, false, "").unwrap();
        }
    }
    let mut expected = before;
    for i in 0..8 {
        expected.insert(format!("refs/tags/t{i} {head}"));
        expected.insert(format!("refs/worktree/w{i} {head}"));
    }
    assert_eq!(git_references(checkout), expected);
    assert_eq!(run(checkout, &["symbolic-ref", "HEAD"]).trim(), branch);
    run(checkout, &["refs", "verify"]);
    let (stored, listed) = stored_and_listed(store);
    assert_eq!(stored, listed, "files that no list names were left behind");
}

// ------------------------------------------------------------------------------------- patch 11: paths on Windows

#[test]
fn a_path_with_an_umlaut_is_read_and_written() {
    let sandbox = Sandbox::new("reftable_umlaut");
    let repo = reftable_repository(&sandbox, "bücher-ö");
    reads_and_writes_like_git(&repo, &repo.join(".git").join("reftable"));
}

/// No single code page has all of these letters.
#[test]
fn a_path_outside_the_code_page_is_read_and_written() {
    let sandbox = Sandbox::new("reftable_code_page");
    let repo = reftable_repository(&sandbox, "Журнал-日本-ő");
    reads_and_writes_like_git(&repo, &repo.join(".git").join("reftable"));
}

/// The longest folder that libgit2 opens on Windows: 192 characters with the slash (patch 8). Its store's longest file
/// name still fits within 260, so patch 11 changes nothing here; a longer folder must be an error, not an empty store.
#[test]
fn the_longest_folder_that_opens_is_read_and_written_and_a_longer_one_is_an_error() {
    let sandbox = Sandbox::new("reftable_long");
    let main = reftable_repository(&sandbox, "repo");
    let linked = sandbox.path(&["linked"]);
    run(&main, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    let worktrees = main.join(".git").join("worktrees");
    let rename_to = |from: &Path, length: usize| {
        let admin = worktrees.join("w".repeat(length - worktrees.to_str().unwrap().chars().count() - 1));
        std::fs::rename(from, &admin).unwrap();
        std::fs::write(linked.join(".git"), format!("gitdir: {}\n", admin.to_str().unwrap().replace('\\', "/")))
            .unwrap();
        admin
    };
    let admin = rename_to(&worktrees.join("linked"), 191);
    reads_and_writes_like_git(&linked, &admin.join("reftable"));
    if cfg!(windows) {
        rename_to(&admin, 192);
        let error = Repository::open(&linked).err().expect("the folder is too long");
        assert!(error.message().starts_with("path too long"), "{error}");
    }
}

/// A write that looked nothing up first: the store libgit2 took for empty was replaced by a table with this tag only.
#[test]
fn a_tag_written_below_a_path_with_an_umlaut_keeps_the_other_references() {
    let sandbox = Sandbox::new("reftable_umlaut_tag");
    let repo = reftable_repository(&sandbox, "bücher-ö");
    let head = id_of(&repo, "HEAD");
    let mut expected = git_references(&repo);
    let written = Repository::open(&repo).unwrap().reference("refs/tags/one", head, false, "").map(|_| ());
    if written.is_ok() {
        expected.insert(format!("refs/tags/one {head}"));
    }
    assert_eq!(git_references(&repo), expected);
    assert_eq!(id_of(&repo, "HEAD"), head);
}

// --------------------------------------------------------------- patch 11: a store that cannot be read is not empty

/// The reads and a write on `repo` fail, and none of them says that a reference does not exist.
fn is_an_error_not_an_empty_store(repo: &Repository, id: Oid) {
    let errors = [
        ("head", repo.head().map(|_| ()).unwrap_err()),
        ("find_reference", repo.find_reference("refs/heads/main").map(|_| ()).unwrap_err()),
        ("a write", repo.reference("refs/tags/one", id, false, "").map(|_| ()).unwrap_err()),
        ("reflog", repo.reflog("HEAD").map(|_| ()).unwrap_err()),
    ];
    for (what, error) in errors {
        assert!(!matches!(error.code(), ErrorCode::NotFound | ErrorCode::UnbornBranch), "{what}: {error:?}");
    }
}

#[test]
fn a_list_that_is_not_empty_but_names_no_table_is_an_error() {
    let sandbox = Sandbox::new("reftable_blank_list");
    let repo = reftable_repository(&sandbox, "repo");
    let head = id_of(&repo, "HEAD");
    let list = repo.join(".git").join("reftable").join("tables.list");
    std::fs::write(&list, "\n\n").unwrap();
    is_an_error_not_an_empty_store(&Repository::open(&repo).unwrap(), head);
    assert_eq!(std::fs::read_to_string(&list).unwrap(), "\n\n", "the list was replaced");
}

#[test]
fn a_listed_table_that_is_missing_is_an_error() {
    let sandbox = Sandbox::new("reftable_missing_table");
    let repo = reftable_repository(&sandbox, "repo");
    let head = id_of(&repo, "HEAD");
    let store = repo.join(".git").join("reftable");
    let list = std::fs::read_to_string(store.join("tables.list")).unwrap();
    std::fs::write(store.join("tables.list"), format!("{list}0x000000000099-0x000000000099-00000000.ref\n")).unwrap();
    is_an_error_not_an_empty_store(&Repository::open(&repo).unwrap(), head);
}

/// A store that could not be read again was lost with its tables still open. Windows shows it: a file that is mapped
/// somewhere cannot be cut to nothing.
#[cfg(windows)]
#[test]
fn a_store_that_cannot_be_read_again_is_closed() {
    let sandbox = Sandbox::new("reftable_leak");
    let repo = reftable_repository(&sandbox, "repo");
    let store = repo.join(".git").join("reftable");
    let list = std::fs::read_to_string(store.join("tables.list")).unwrap();
    let handle = Repository::open(&repo).unwrap();
    handle.head().unwrap();
    // the tables it has open are still listed, beside one that does not exist
    std::fs::write(store.join("tables.list"), format!("{list}0x000000000099-0x000000000099-00000000.ref\n")).unwrap();
    assert!(handle.head().is_err());
    drop(handle);
    for table in list.lines() {
        std::fs::File::create(store.join(table)).unwrap_or_else(|e| panic!("{table} is still open: {e}"));
    }
}
