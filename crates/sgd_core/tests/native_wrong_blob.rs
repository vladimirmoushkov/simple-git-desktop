//! A blob whose content is not what its name says (a damaged disk, a store that was tampered with). Git shows it, checks
//! it out and merges it without a word; the built-in engine shows it too, and refuses to use it for anything that is written
//! (docs/ARCHITECTURE.md).

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, DiffKind, DiffRequest};
use std::path::Path;

fn git(repository: &Path, arguments: &[&str]) -> String {
    run(repository, arguments).trim().to_string()
}

/// Puts the blob that has the content `other` in the place of the one that `revision` names.
fn exchange(repository: &Path, revision: &str, other: &str) {
    let object = |id: &str| repository.join(".git/objects").join(&id[..2]).join(&id[2..]);
    let wrong = repository.join("wrong.tmp");
    std::fs::write(&wrong, other).unwrap();
    let wrong_id = git(repository, &["hash-object", "-w", "wrong.tmp"]);
    std::fs::remove_file(&wrong).unwrap();
    let target = object(&git(repository, &["rev-parse", revision]));
    std::fs::remove_file(&target).unwrap();
    std::fs::rename(object(&wrong_id), target).unwrap();
}

#[test]
fn a_blob_with_the_content_of_another_is_not_used() {
    let sandbox = Sandbox::new("wrong_blob");
    let repository = sandbox.init("repository");
    let lines = |second: &str, last: &str| format!("one\n{second}\nthree\nfour\nfive\nsix\n{last}\n");
    sandbox.write(&repository, "a.txt", &lines("two", "seven"));
    sandbox.commit(&repository, "base");
    let main = git(&repository, &["branch", "--show-current"]);
    git(&repository, &["checkout", "-q", "-b", "theirs"]);
    sandbox.write(&repository, "a.txt", &lines("TWO", "seven"));
    sandbox.commit(&repository, "theirs");
    let theirs = git(&repository, &["rev-parse", "HEAD"]);
    git(&repository, &["checkout", "-q", &main]);
    sandbox.write(&repository, "a.txt", &lines("two", "SEVEN"));
    sandbox.commit(&repository, "ours");
    let ours = git(&repository, &["rev-parse", "HEAD"]);
    exchange(&repository, "theirs:a.txt", &lines("WRONG", "seven"));

    // Git takes it as it is.
    assert!(git(&repository, &["show", "theirs:a.txt"]).contains("WRONG"));
    assert!(git(&repository, &["diff", "theirs^", "theirs"]).contains("+WRONG"));

    let built_in = common::native(Vec::new());
    let location = built_in.open(&repository).unwrap();
    let request = DiffRequest {
        directory: repository.clone(),
        path: "a.txt".into(),
        old_path: None,
        kind: DiffKind::Commit,
        commit: Some(theirs.clone()),
        parent: Some(git(&repository, &["rev-parse", "theirs^"])),
        ignore_whitespace: false,
        full_context: false,
    };
    let refused = |what: &str, error: Option<String>| {
        let error = error.unwrap_or_else(|| panic!("{what} used the wrong blob"));
        println!("WRONG BLOB {what}: {error}");
        assert_eq!(git(&repository, &["rev-parse", "HEAD"]), ours, "{what}");
        assert_eq!(git(&repository, &["status", "--porcelain"]), "", "{what}");
        assert_eq!(std::fs::read_to_string(repository.join("a.txt")).unwrap(), lines("two", "SEVEN"), "{what}");
    };
    let said = |error: anyhow::Error| format!("{error:#}");
    // What is only looked at is what `git diff` shows.
    let shown = built_in.patch(&location, &request).unwrap();
    assert!(shown.iter().any(|line| line.text == "+WRONG"), "{shown:?}");
    refused("a merge", built_in.merge_branch(&location, &main, &ours, "theirs", None, &Cancel::new()).err().map(said));

    // A switch leaves the one file as it is and names it, like any file it cannot write.
    let told = built_in.switch_noticing(&location, "theirs", None, &Cancel::new()).unwrap();
    println!("WRONG BLOB a switch: {told:?}");
    assert!(told.len() == 1 && told[0].starts_with("a.txt was not written"), "{told:?}");
    assert_eq!(git(&repository, &["rev-parse", "HEAD"]), theirs);
    assert_eq!(std::fs::read_to_string(repository.join("a.txt")).unwrap(), lines("two", "SEVEN"));
    assert_eq!(git(&repository, &["status", "--porcelain"]), "M a.txt");

    // Git writes the wrong line at a switch, and its merge commits it.
    git(&repository, &["checkout", "-q", "--force", "theirs"]);
    assert!(std::fs::read_to_string(repository.join("a.txt")).unwrap().contains("WRONG"));
    git(&repository, &["checkout", "-q", "--force", &main]);
    git(&repository, &["merge", "-q", "--no-edit", "theirs"]);
    assert!(git(&repository, &["show", "HEAD:a.txt"]).contains("WRONG"));
}

/// The object of a folder that differs between the branches is missing.
#[test]
fn a_switch_names_a_folder_that_is_missing() {
    let sandbox = Sandbox::new("missing_folder");
    let repository = sandbox.init("repository");
    sandbox.write(&repository, "same/a.txt", "same\n");
    sandbox.write(&repository, "top/deep/a.txt", "one\n");
    sandbox.commit(&repository, "one");
    let main = git(&repository, &["branch", "--show-current"]);
    git(&repository, &["checkout", "-q", "-b", "other"]);
    sandbox.write(&repository, "top/deep/a.txt", "two\n");
    sandbox.commit(&repository, "two");
    git(&repository, &["checkout", "-q", &main]);
    let missing = git(&repository, &["rev-parse", "other:top/deep"]);
    std::fs::remove_file(repository.join(".git/objects").join(&missing[..2]).join(&missing[2..])).unwrap();
    let index = std::fs::read(repository.join(".git/index")).unwrap();
    let built_in = common::native(Vec::new());
    let location = built_in.open(&repository).unwrap();
    let error = built_in.switch(&location, "other", None, &Cancel::new()).expect_err("a missing folder");
    let error = format!("{error:#}");
    println!("MISSING FOLDER: {error}");
    assert!(error.contains(&missing), "{error}");
    assert_eq!(git(&repository, &["branch", "--show-current"]), main);
    assert_eq!(std::fs::read_to_string(repository.join("top/deep/a.txt")).unwrap(), "one\n");
    assert_eq!(std::fs::read(repository.join(".git/index")).unwrap(), index);
    assert!(!repository.join(".git/index.lock").exists() && !repository.join(".git/HEAD.lock").exists());
}
