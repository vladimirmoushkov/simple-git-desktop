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
    // The files are "large" for a display limit of 512 KiB (the default, 4 MiB, is covered where text is).
    repo.display_limit(512 * 1024);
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

// @@section P4
/// Text that is not UTF-8 (Windows-1252, Shift-JIS, a stray byte): Git's bytes are the answer; the preview shows what
/// the command route's parser showed (invalid bytes as U+FFFD), and an export has Git's exact bytes.
#[test]
fn text_that_is_not_utf8_is_answered_with_git_bytes() {
    let repo = Repo::new("non-utf8");
    repo.keep_line_endings();
    let latin1 = |word: &str| -> Vec<u8> {
        (0..30).flat_map(|n| format!("line {n} {word} caf").into_bytes().into_iter().chain([0xE9, b'\n'])).collect()
    };
    let sjis: Vec<u8> =
        (0..30).flat_map(|n| [format!("n{n} ").as_bytes(), &[0x82, 0xA0, 0x82, 0xA2, b'\n']].concat()).collect();
    repo.write("latin1.txt", &latin1("before"));
    repo.write("sjis.txt", &sjis);
    repo.write("function.txt", &[b"caf\xE9 function\n".as_slice(), "x\n".repeat(20).as_bytes(), b"tail\n"].concat());
    repo.commit_all();
    repo.write("latin1.txt", &latin1("after"));
    repo.write("sjis.txt", &[sjis.as_slice(), b"more \x82\xA0\n"].concat());
    repo.write("function.txt", &[b"caf\xE9 function\n".as_slice(), "x\n".repeat(20).as_bytes(), b"TAIL\n"].concat());
    for name in ["latin1.txt", "sjis.txt", "function.txt"] {
        unstaged(&repo, &format!("{name}, unstaged"), &repo.request(DiffKind::Worktree, name), Expect::Match);
    }
    repo.write("new.txt", &latin1("new"));
    untracked(&repo, "a new Latin-1 file", &repo.request(DiffKind::Untracked, "new.txt"), Expect::Match);
    repo.run(&["add", "-A"]);
    for name in ["latin1.txt", "sjis.txt", "function.txt", "new.txt"] {
        staged(&repo, &format!("{name}, staged"), &repo.request(DiffKind::Index, name), Expect::Match);
    }
    // The export is Git's exact bytes, and the preview text is their lossy decoding.
    let request = repo.request(DiffKind::Index, "latin1.txt");
    let git_bytes = repo.command_route(&request);
    let exported = try_export_patch(&repo.git, &repo.location(), &request).expect("export");
    assert_eq!(exported, git_bytes, "an export of non-UTF-8 text is Git's bytes");
    assert!(std::str::from_utf8(&exported).is_err());
    let preview = try_patch(&repo.git, &repo.location(), &request).expect("preview");
    assert_eq!(preview, String::from_utf8_lossy(&git_bytes));
    assert!(preview.contains('\u{FFFD}'));
}

/// What Git keeps of a function line that is not valid UTF-8: its longest valid prefix.
#[test]
fn a_function_line_that_is_not_utf8_is_cut_where_git_cuts_it() {
    let repo = Repo::new("function-bytes");
    repo.keep_line_endings();
    let variants: [(&str, &[u8]); 8] = [
        ("stray continuation", b"n \x82\xA0"),
        ("complete two-byte", b"n \xC3\xA9"),
        ("cut three-byte", b"n \xE3\x81"),
        ("complete three-byte", b"n \xE3\x81\x82"),
        ("lead then ASCII", b"n \xC3("),
        ("valid then stray", b"n \xC3\xA9\x82"),
        ("no space before", b"n\x82\xA0"),
        ("overlong", b"n \xC0\x80"),
    ];
    let file = |function: &[u8], tail: &[u8]| -> Vec<u8> {
        let mut bytes = function.to_vec();
        bytes.push(b'\n');
        for n in 1..=12 {
            bytes.extend_from_slice(format!(" {n}\n").as_bytes());
        }
        bytes.extend_from_slice(tail);
        bytes
    };
    for (index, (_, function)) in variants.iter().enumerate() {
        repo.write(&format!("f{index}.txt"), &file(function, b"tail\n"));
    }
    repo.commit_all();
    for (index, (label, function)) in variants.iter().enumerate() {
        repo.write(&format!("f{index}.txt"), &file(function, b"TAIL\n"));
        unstaged(&repo, label, &repo.request(DiffKind::Worktree, &format!("f{index}.txt")), Expect::Match);
    }
}

// @@section P5
/// Git LFS: the staged changes and a commit compare the pointer files (two blobs, no filter runs); the working file goes
/// through the `lfs` filter, which is not reproduced, and says so.
#[test]
fn git_lfs_pointers_are_compared_and_the_working_file_is_declined() {
    let repo = Repo::new("lfs");
    repo.keep_line_endings();
    let pointer = |oid: &str, size: u32| {
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n").into_bytes()
    };
    repo.write(".gitattributes", b"*.psd filter=lfs diff=lfs merge=lfs -text\n");
    repo.write("art.psd", &pointer(&"a".repeat(64), 1000));
    repo.commit_all();
    repo.write("art.psd", &pointer(&"b".repeat(64), 2048));
    repo.run(&["add", "art.psd"]);
    staged(&repo, "an LFS pointer edited, staged", &repo.request(DiffKind::Index, "art.psd"), Expect::Match);
    repo.run(&["commit", "--quiet", "-m", "new art"]);
    let commit = repo.run(&["rev-parse", "HEAD"]).trim().to_string();
    let mut request = repo.request(DiffKind::Commit, "art.psd");
    request.commit = Some(commit);
    committed(&repo, "an LFS pointer edited, committed", &request, Expect::Match);
    // The working file is converted by the filter: not reproduced, whatever its content.
    repo.write("art.psd", &pointer(&"c".repeat(64), 4096));
    unstaged(
        &repo,
        "an LFS file edited, unstaged",
        &repo.request(DiffKind::Worktree, "art.psd"),
        Expect::NotHandled(true),
    );
    let declined = try_small_working_patch(
        &repo.git,
        &repo.location(),
        &repo.request(DiffKind::Worktree, "art.psd"),
        &Purpose::display(&repo.git),
    );
    assert!(matches!(&declined, Err(Stop::Unsupported(reason)) if reason.contains("filter")), "{declined:?}");
}

// @@section P6
/// The default limit is 4 MiB per side: a lock file of 2 MiB is answered in-process, one over the limit is not (and says
/// so).
#[test]
fn a_text_file_under_four_mib_is_answered_by_default() {
    let repo = Repo::new("default-limit");
    repo.keep_line_endings();
    let lock = |size: usize, bump: &str| -> String {
        let mut text = String::new();
        let mut n = 0;
        while text.len() < size {
            n += 1;
            let version = if n % 4001 == 0 { bump } else { "1.0.0" };
            text.push_str(&format!("    \"pkg-{n}\": {{\n      \"version\": \"{version}\"\n    }},\n"));
        }
        text
    };
    repo.write("lock.json", lock(2 * 1024 * 1024, "1.0.0").as_bytes());
    repo.write("huge.json", lock(4 * 1024 * 1024 + 4096, "1.0.0").as_bytes());
    repo.commit_all();
    repo.write("lock.json", lock(2 * 1024 * 1024, "9.9.9").as_bytes());
    repo.write("huge.json", lock(4 * 1024 * 1024 + 4096, "9.9.9").as_bytes());
    unstaged(&repo, "2 MiB lock file", &repo.request(DiffKind::Worktree, "lock.json"), Expect::Match);
    unstaged(&repo, "over 4 MiB", &repo.request(DiffKind::Worktree, "huge.json"), Expect::NotHandled(true));
    let declined = try_small_working_patch(
        &repo.git,
        &repo.location(),
        &repo.request(DiffKind::Worktree, "huge.json"),
        &Purpose::display(&repo.git),
    );
    assert!(matches!(&declined, Err(Stop::Unsupported(reason)) if reason.contains("larger than")), "{declined:?}");
}
