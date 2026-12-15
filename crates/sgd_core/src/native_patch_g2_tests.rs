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

