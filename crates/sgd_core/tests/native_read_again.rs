//! A file of the Git folder that could not be read is read again by the next question to the same open repository, and until then
//! every question is refused: not only the first (libgit2 patch 107). With Windows' held files: `native_held_references.rs`.
#![cfg(unix)]

mod common;

use common::{Sandbox, run};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Whether nobody can read the file now (an account that may read every file still can).
fn lock_away(file: &Path) -> bool {
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::read(file).is_err()
}

fn give_back(file: &Path) {
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
}

/// A repository whose branches `a`, `b` and `main` are only in packed-refs, and `side`, which has a file.
fn repository(sandbox: &Sandbox) -> std::path::PathBuf {
    let folder = sandbox.init("r");
    sandbox.write(&folder, "f", "one\n");
    sandbox.commit(&folder, "one");
    run(&folder, &["branch", "a"]);
    run(&folder, &["branch", "b"]);
    run(&folder, &["pack-refs", "--all"]);
    run(&folder, &["branch", "side"]);
    folder
}

fn names(repo: &git2::Repository) -> Result<Vec<String>, String> {
    let said = |error: git2::Error| error.message().to_string();
    let mut names = Vec::new();
    for reference in repo.references_glob("refs/heads/*").map_err(said)? {
        names.push(reference.map_err(said)?.name().unwrap().trim_start_matches("refs/heads/").to_string());
    }
    names.sort();
    Ok(names)
}

#[test]
fn packed_refs_that_could_not_be_read_are_not_taken_for_empty() {
    let sandbox = Sandbox::new("read_again_packed");
    let folder = repository(&sandbox);
    let packed = folder.join(".git/packed-refs");
    let all = ["a", "b", "main", "side"].map(str::to_string).to_vec();
    // a handle that has not read them yet, and one that has and finds them changed
    for has_read in [false, true] {
        let repo = git2::Repository::open(&folder).unwrap();
        if has_read {
            assert_eq!(names(&repo), Ok(all.clone()));
            let text = std::fs::read_to_string(&packed).unwrap();
            std::fs::write(&packed, format!("{text}{} refs/tags/t\n", run(&folder, &["rev-parse", "HEAD"]).trim()))
                .unwrap();
        }
        if !lock_away(&packed) {
            return;
        }
        for question in 0..3 {
            assert!(names(&repo).is_err(), "has read: {has_read}, question {question}: {:?}", names(&repo));
        }
        give_back(&packed);
        assert_eq!(names(&repo), Ok(all.clone()), "has read: {has_read}");
        assert_eq!(repo.find_reference("refs/tags/t").is_ok(), has_read);
    }
}

/// The engine keeps open repositories: a second status is refused as the first was, and what comes back is all there.
#[test]
fn a_second_status_is_refused_as_the_first() {
    let sandbox = Sandbox::new("read_again_status");
    let folder = repository(&sandbox);
    let packed = folder.join(".git/packed-refs");
    let git = common::native(Vec::new());
    let at = git.open(&folder).unwrap();
    if !lock_away(&packed) {
        return;
    }
    for question in 0..3 {
        assert!(git.status(&at).is_err(), "question {question}");
    }
    give_back(&packed);
    assert_eq!(git.status(&at).unwrap().branch.as_deref(), Some("main"));
    let branches = git.read_inventory(&at, None).unwrap().branches;
    assert_eq!(branches.iter().map(|branch| branch.name.as_str()).collect::<Vec<_>>(), ["a", "b", "main", "side"]);
}

/// Cut in the middle by another program's write, and as it was before afterwards: the entries were gone by then.
#[test]
fn an_index_that_was_no_index_for_a_moment_is_read_again() {
    let sandbox = Sandbox::new("read_again_index");
    let folder = repository(&sandbox);
    let file = folder.join(".git/index");
    let whole = std::fs::read(&file).unwrap();
    let mut index = git2::Repository::open(&folder).unwrap().index().unwrap();
    assert_eq!(index.len(), 1);
    for cut in [0, 40, whole.len() - 1] {
        std::fs::write(&file, &whole[..cut]).unwrap();
        for question in 0..3 {
            assert!(index.read(false).is_err(), "cut at {cut}, question {question}");
        }
        std::fs::write(&file, &whole).unwrap();
        index.read(false).unwrap();
        assert_eq!(index.len(), 1, "cut at {cut}");
    }
}

/// What libgit2 did on the strength of the empty list: a branch was made over the packed one, and one in the place of its folder.
#[test]
fn no_reference_is_made_over_a_packed_one_that_could_not_be_read() {
    let sandbox = Sandbox::new("read_again_made");
    let folder = repository(&sandbox);
    let packed = folder.join(".git/packed-refs");
    let id = git2::Oid::from_str(run(&folder, &["rev-parse", "HEAD"]).trim()).unwrap();
    for name in ["refs/heads/a", "refs/heads/a/x"] {
        for still_away in [true, false] {
            let repo = git2::Repository::open(&folder).unwrap();
            if !lock_away(&packed) {
                return;
            }
            assert!(names(&repo).is_err());
            if !still_away {
                give_back(&packed);
            }
            assert!(repo.reference(name, id, false, "made").is_err(), "{name}, still away: {still_away}");
            give_back(&packed);
            assert!(!folder.join(".git").join(name).exists(), "{name}, still away: {still_away}");
        }
        // Git's answer, too
        let short = name.trim_start_matches("refs/heads/");
        let git = common::command().current_dir(&folder).args(["branch", short]).output().unwrap();
        assert!(!git.status.success(), "{name}");
    }
}

/// Our own writes look at the packed names under their locks: none of them changes anything while the file cannot be read,
/// also when its order was found good before and is not looked at again.
#[test]
fn no_write_takes_packed_references_that_cannot_be_read_for_missing() {
    use sgd_core::native_write;
    let sandbox = Sandbox::new("read_again_writes");
    let folder = repository(&sandbox);
    let packed = folder.join(".git/packed-refs");
    let cancel = sgd_core::Cancel::new();
    let git = common::native(Vec::new());
    let at = git.open(&folder).unwrap();
    // (a young file is read each time)
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    std::fs::File::options().write(true).open(&packed).unwrap().set_modified(old).unwrap();
    assert_eq!(git.list_branch_tips(&at).unwrap().len(), 4);
    let before = run(&folder, &["for-each-ref"]);
    let text = std::fs::read(&packed).unwrap();
    type Write<'a> = (&'a str, Box<dyn Fn() -> anyhow::Result<()> + 'a>);
    let writes: [Write<'_>; 7] = [
        ("create", Box::new(|| native_write::create_branch(&git, &at, "a", &cancel))),
        ("create below", Box::new(|| native_write::create_branch(&git, &at, "a/x", &cancel))),
        ("rename onto", Box::new(|| native_write::rename_branch(&git, &at, "side", "a", &cancel))),
        ("rename", Box::new(|| native_write::rename_branch(&git, &at, "b", "c", &cancel))),
        ("delete a packed one", Box::new(|| native_write::delete_branch(&git, &at, "a", true, &cancel).map(drop))),
        ("delete", Box::new(|| native_write::delete_branch(&git, &at, "side", true, &cancel).map(drop))),
        ("create, as the app does", Box::new(|| git.create_branch(&at, "a"))),
    ];
    if !lock_away(&packed) {
        return;
    }
    let done: Vec<_> = writes.iter().filter(|(_, write)| write().is_ok()).map(|(what, _)| *what).collect();
    give_back(&packed);
    assert!(done.is_empty(), "{done:?}");
    assert_eq!(run(&folder, &["for-each-ref"]), before);
    assert_eq!(std::fs::read(&packed).unwrap(), text);
    assert!(git.create_branch(&at, "a/x").is_err());
    git.create_branch(&at, "new").unwrap();
}
