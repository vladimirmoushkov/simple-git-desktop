//! What `BUILD004` answered and the in-process routes declined: binary files of any size, submodule pointers, renamed
//! empty files, text that is not UTF-8, Git LFS pointers. Each against real Git. Included from the parity tests.

use super::*;

/// `len` bytes of a deterministic pseudo-random stream with a NUL near the start, so Git sees it as binary.
fn binary_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    let mut bytes: Vec<u8> = (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect();
    bytes[4] = 0;
    bytes
}

// @@section P1
/// Pictures, PDFs and archives are binary to Git whatever their size: "Binary files differ" from the first 8000 bytes
/// of each side, with the object id hashed as a stream.
#[test]
fn binary_files_of_any_size_are_printed_as_binary() {
    let repo = Repo::new("binary-sizes");
    repo.keep_line_endings();
    let big = 3 * 1024 * 1024;
    repo.write("seed.txt", b"seed\n");
    repo.write("picture.png", &binary_bytes(big, 1));
    repo.write("archive.zip", &binary_bytes(big + 17, 2));
    repo.write("small.bin", &binary_bytes(100, 3));
    repo.commit_all();
    // Modified (large to large), replaced by a small one, small replaced by a large one, deleted.
    repo.write("picture.png", &binary_bytes(big, 4));
    repo.write("archive.zip", &binary_bytes(200, 5));
    repo.write("small.bin", &binary_bytes(big, 6));
    for name in ["picture.png", "archive.zip", "small.bin"] {
        unstaged(&repo, &format!("{name} edited"), &repo.request(DiffKind::Worktree, name), Expect::Match);
    }
    repo.run(&["add", "-A"]);
    for name in ["picture.png", "archive.zip", "small.bin"] {
        staged(&repo, &format!("{name} staged"), &repo.request(DiffKind::Index, name), Expect::Match);
    }
    repo.run(&["commit", "--quiet", "-m", "binary edits"]);
    let commit = repo.run(&["rev-parse", "HEAD"]).trim().to_string();
    for name in ["picture.png", "archive.zip", "small.bin"] {
        let mut request = repo.request(DiffKind::Commit, name);
        request.commit = Some(commit.clone());
        committed(&repo, &format!("{name} committed"), &request, Expect::Match);
    }
    // Added without being tracked, and deleted from the working folder.
    repo.write("new.pdf", &binary_bytes(big, 7));
    untracked(&repo, "a large untracked picture", &repo.request(DiffKind::Untracked, "new.pdf"), Expect::Match);
    std::fs::remove_file(repo.root.join("picture.png")).expect("delete");
    unstaged(&repo, "a large file deleted", &repo.request(DiffKind::Worktree, "picture.png"), Expect::Match);
    // A large text file is not binary, and is not shown (yet): declined, never "Binary files differ".
    repo.write("big.txt", "a line of text in a large file\n".repeat(40_000).as_bytes());
    untracked(&repo, "a large text file", &repo.request(DiffKind::Untracked, "big.txt"), Expect::NotHandled(true));
}

// @@section P2
/// A submodule's pointer in History and in the staged changes: one line, `Subproject commit <id>`.
#[test]
fn a_submodule_pointer_is_shown_in_commits_and_staged_changes() {
    let repo = Repo::new("gitlink-pointer");
    repo.keep_line_endings();
    repo.write("a.txt", b"a\n");
    let first = repo.commit_all();
    repo.write("a.txt", b"a\nb\n");
    let second = repo.commit_all();
    let pointer = |commit: &str| format!("160000,{commit},libs/sub");
    repo.run(&["update-index", "--add", "--cacheinfo", &pointer(&first)]);
    repo.run(&["commit", "--quiet", "-m", "add the submodule"]);
    let added = repo.run(&["rev-parse", "HEAD"]).trim().to_string();
    repo.run(&["update-index", "--cacheinfo", &pointer(&second)]);
    repo.run(&["commit", "--quiet", "-m", "move the pointer"]);
    let moved = repo.run(&["rev-parse", "HEAD"]).trim().to_string();
    repo.run(&["update-index", "--force-remove", "libs/sub"]);
    repo.run(&["commit", "--quiet", "-m", "remove the submodule"]);
    let removed = repo.run(&["rev-parse", "HEAD"]).trim().to_string();
    for (label, commit) in [("added", &added), ("moved", &moved), ("removed", &removed)] {
        let mut request = repo.request(DiffKind::Commit, "libs/sub");
        request.commit = Some(commit.clone());
        committed(&repo, &format!("submodule {label}"), &request, Expect::Match);
    }
    // Staged: the pointer moved, then removed again.
    repo.run(&["update-index", "--add", "--cacheinfo", &pointer(&first)]);
    repo.run(&["commit", "--quiet", "-m", "add it back"]);
    repo.run(&["update-index", "--cacheinfo", &pointer(&second)]);
    staged(&repo, "pointer moved", &repo.request(DiffKind::Index, "libs/sub"), Expect::Match);
    // A repository that ignores submodule changes prints nothing for them: not this route's answer.
    repo.config("diff.ignoreSubmodules", "all");
    staged(&repo, "diff.ignoreSubmodules=all", &repo.request(DiffKind::Index, "libs/sub"), Expect::NotHandled(false));
}

// @@section P3
/// Git pairs two empty files by identity (a rename of 100 %).
#[test]
fn a_renamed_empty_file_is_a_rename() {
    let repo = Repo::new("empty-rename");
    repo.keep_line_endings();
    repo.write("empty.txt", b"");
    repo.write("other.txt", b"other\n");
    repo.commit_all();
    std::fs::create_dir_all(repo.root.join("moved")).expect("folder");
    repo.run(&["mv", "empty.txt", "moved/empty.txt"]);
    repo.run(&["add", "-A"]);
    let mut request = repo.request(DiffKind::Index, "moved/empty.txt");
    request.old_path = Some("empty.txt".into());
    staged(&repo, "an empty file renamed, staged", &request, Expect::Match);
    repo.run(&["commit", "--quiet", "-m", "move"]);
    let commit = repo.run(&["rev-parse", "HEAD"]).trim().to_string();
    let mut request = repo.request(DiffKind::Commit, "moved/empty.txt");
    request.old_path = Some("empty.txt".into());
    request.commit = Some(commit);
    committed(&repo, "an empty file renamed, committed", &request, Expect::Match);
}
