//! The fixes of the G2 review, each against real Git (`Expect::Match` means byte for byte). Included from the parity
//! tests, whose `Repo` and `judge` it uses.

use super::*;

/// A tracked file taken through the unstaged, staged and commit routes: `before` committed, then `after` in the
/// working folder, staged, and committed. Every step is compared with Git.
fn through_every_route(repo: &Repo, label: &str, path: &str, before: &[u8], after: &[u8], expect: Expect) {
    repo.write(path, before);
    repo.commit_all();
    repo.write(path, after);
    unstaged(repo, &format!("{label}, unstaged"), &repo.request(DiffKind::Worktree, path), expect);
    repo.run(&["add", path]);
    staged(repo, &format!("{label}, staged"), &repo.request(DiffKind::Index, path), expect);
    repo.run(&["commit", "--quiet", "-m", "change"]);
    let commit = repo.run(&["rev-parse", "HEAD"]).trim().to_string();
    let mut request = repo.request(DiffKind::Commit, path);
    request.commit = Some(commit);
    committed(repo, &format!("{label}, committed"), &request, expect);
}

const BEFORE: &[u8] = b"one\ntwo\nthree\nfour\nfive\n";
const AFTER: &[u8] = b"one\ntwo\nTHREE\nfour\nfive\n";

/// A setting without a value is true (`[core] autocrlf` alone): libgit2's entry has no value, and reading it as text
/// panics. Git converts the CRLF file on its way in, and so must the in-process route.
#[test]
fn a_setting_without_a_value_is_true() {
    let repo = Repo::new("valueless-setting");
    repo.config("core.safecrlf", "false");
    repo.write("seed.txt", b"seed\n");
    repo.write("tracked.txt", b"one\ntwo\nthree\n");
    repo.commit_all();
    // `git config` cannot write a bare name: append it to the repository's own file.
    let path = repo.root.join(".git").join("config");
    let mut text = std::fs::read_to_string(&path).expect("read the configuration");
    text.push_str("[core]\n\tautocrlf\n");
    std::fs::write(&path, text).expect("write the configuration");
    repo.write("new.txt", b"x\r\ny\r\n");
    untracked(&repo, "a bare core.autocrlf", &repo.request(DiffKind::Untracked, "new.txt"), Expect::Match);
    repo.write("tracked.txt", b"one\r\nTWO\r\nthree\r\n");
    unstaged(&repo, "a bare core.autocrlf", &repo.request(DiffKind::Worktree, "tracked.txt"), Expect::Match);
}

/// `has_crlf_in_index` is "the index blob has CRLF and does not look binary", not "has a CR": a blob that looks binary
/// (here a control character, and UTF-16 text) does not stop the conversion of the working file's line endings.
#[test]
fn a_binary_looking_index_blob_does_not_stop_the_conversion() {
    let repo = Repo::new("index-blob-binary");
    repo.config("core.autocrlf", "false");
    repo.config("core.safecrlf", "false");
    repo.write("seed.txt", b"seed\n");
    repo.commit_all();
    let utf16: Vec<u8> = "ab\r\ncd\r\n".encode_utf16().flat_map(|unit| unit.to_le_bytes()).collect();
    for (name, blob) in [("control.txt", b"a\x01b\r\nkeep\r\n".to_vec()), ("utf16.txt", utf16)] {
        repo.stage_blob(name, &blob);
    }
    repo.run(&["commit", "--quiet", "-m", "blobs"]);
    repo.config("core.autocrlf", "true");
    repo.write("control.txt", b"plain\r\nkeep\r\n");
    repo.write("utf16.txt", b"plain\r\nkeep\r\n");
    for name in ["control.txt", "utf16.txt"] {
        unstaged(
            &repo,
            &format!("index blob that looks binary: {name}"),
            &repo.request(DiffKind::Worktree, name),
            Expect::Match,
        );
    }
}

/// Git looks at the owner's execute bit only.
#[test]
fn only_the_owners_execute_bit_makes_a_file_executable() {
    assert!(owner_executable(0o100755));
    assert!(owner_executable(0o100744));
    assert!(owner_executable(0o100700));
    assert!(!owner_executable(0o100644));
    assert!(!owner_executable(0o100010), "group alone");
    assert!(!owner_executable(0o100001), "others alone");
    assert!(!owner_executable(0o100654));
}

/// A rename that is declined says why it was declined, not a rename reason that does not apply.
#[test]
fn a_declined_rename_names_the_real_reason() {
    let repo = Repo::new("rename-reason");
    repo.keep_line_endings();
    let latin1: Vec<u8> =
        (0..40).flat_map(|n| format!("line {n} caf").into_bytes().into_iter().chain([0xE9, b'\n'])).collect();
    repo.write("old.txt", &latin1);
    repo.commit_all();
    repo.run(&["mv", "old.txt", "new.txt"]);
    repo.run(&["add", "-A"]);
    let mut request = repo.request(DiffKind::Index, "new.txt");
    request.old_path = Some("old.txt".into());
    let result = try_staged_patch(&repo.git, &repo.location(), &request, &Purpose::display(&repo.git));
    match result {
        Err(Stop::Unsupported(reason)) => {
            assert!(reason.contains("UTF-8"), "the reason is the encoding: {reason}");
            assert!(!reason.contains("renamed"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
    // A working-folder request that names an old path says what is true of it.
    let mut working = repo.request(DiffKind::Worktree, "new.txt");
    working.old_path = Some("old.txt".into());
    let result = try_small_working_patch(&repo.git, &repo.location(), &working, &Purpose::display(&repo.git));
    assert!(matches!(&result, Err(Stop::Unsupported(reason)) if reason.contains("renamed")), "{result:?}");
}

// ---------------------------------------------------------------------------------------------------------------
// D5: only a real "no such entry" is absent

/// The answer of a commit read of `request`.
fn commit_answer(repo: &Repo, request: &DiffRequest) -> Route<String> {
    try_small_commit_patch(&repo.git, &repo.location(), request, &Purpose::display(&repo.git))
}

#[test]
fn a_missing_tree_object_is_not_an_absent_file() {
    let repo = Repo::new("missing-tree");
    repo.keep_line_endings();
    repo.write("dir/file.txt", BEFORE);
    repo.write("other.txt", b"x\n");
    repo.commit_all();
    repo.write("dir/file.txt", AFTER);
    let second = repo.commit_all();
    let mut request = repo.request(DiffKind::Commit, "dir/file.txt");
    request.commit = Some(second);
    // The folder `dir` of the parent commit: its tree object is gone (a damaged repository).
    let tree = repo.run(&["rev-parse", "HEAD~1:dir"]).trim().to_string();
    let loose = repo.root.join(".git").join("objects").join(&tree[..2]).join(&tree[2..]);
    let mut permissions = std::fs::metadata(&loose).expect("a loose tree object").permissions();
    permissions.set_readonly(false);
    std::fs::set_permissions(&loose, permissions).expect("make it writable");
    std::fs::remove_file(&loose).expect("remove the tree object");
    let answer = commit_answer(&repo, &request);
    assert!(
        matches!(&answer, Err(Stop::Failed(reason)) if reason.contains("dir/file.txt")),
        "a tree that cannot be read must not be answered as 'the file is new', and is not a decline: {answer:?}"
    );
}

