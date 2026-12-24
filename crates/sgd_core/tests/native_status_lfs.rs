//! Part 2 of the G2 fix round: Git LFS files in the built-in status are compared with their pointer in-process (size
//! first, then a streamed SHA-256) and must equal what `git status` answers through the real `git-lfs` clean filter;
//! one scan per checkout runs at a time and concurrent requests share the waiting one. The oracle needs `git-lfs` on
//! the PATH (Git for Windows ships it): a machine without it fails these tests rather than skipping them.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryStatus};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

fn describe(status: &RepositoryStatus) -> String {
    let mut text = format!("{:?}|{:?}|{}", status.head, status.branch, status.unread.len());
    for change in &status.changes {
        text.push_str(&format!(
            "\n{} {}{} {}",
            change.index_code, change.worktree_code, change.is_untracked, change.path
        ));
    }
    text
}

fn assert_same(checkout: &Path, what: &str) -> RepositoryStatus {
    let oracle = common::git();
    let location = oracle.open(checkout).expect("open (oracle)");
    let want = oracle.status_recursive(&location).expect("git status");
    let built_in = native();
    let location = built_in.open(checkout).expect("open");
    let got =
        built_in.status(&location).unwrap_or_else(|error| panic!("{what}: the built-in status failed: {error:#}"));
    assert_eq!(describe(&want), describe(&got), "{what}");
    assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
    got
}

fn big(seed: u8, length: usize) -> Vec<u8> {
    (0..length).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

fn lfs_repository(sandbox: &Sandbox) -> PathBuf {
    let version = common::command().args(["lfs", "version"]).output();
    assert!(version.is_ok_and(|out| out.status.success()), "git-lfs is needed on the PATH for these tests");
    let path = sandbox.init("repo");
    for (key, value) in [
        ("filter.lfs.clean", "git-lfs clean -- %f"),
        ("filter.lfs.smudge", "git-lfs smudge -- %f"),
        ("filter.lfs.process", "git-lfs filter-process"),
        ("filter.lfs.required", "true"),
    ] {
        run(&path, &["config", key, value]);
    }
    sandbox.write(&path, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    sandbox.write_bytes(&path, "assets/big.bin", &big(1, 200_000));
    sandbox.write_bytes(&path, "assets/small.bin", &big(2, 100));
    sandbox.write_bytes(&path, "assets/other.bin", &big(3, 5_000));
    sandbox.write(&path, "notes.txt", "notes\n");
    // Ten seconds old, so that no entry is racily clean, however fast the machine is: Git reads a racy file again, and
    // so does the engine (which names it unread where it cannot compare it).
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(10);
    for name in ["assets/big.bin", "assets/small.bin", "assets/other.bin", "notes.txt"] {
        std::fs::File::options().write(true).open(path.join(name)).unwrap().set_modified(old).unwrap();
    }
    run(&path, &["add", "-A"]);
    run(&path, &["commit", "--quiet", "-m", "assets"]);
    path
}

/// The pointer text the index holds for a file (what the clean filter wrote).
fn pointer_of(path: &Path, name: &str) -> Vec<u8> {
    let id = run(path, &["rev-parse", &format!("HEAD:{name}")]).trim().to_string();
    run(path, &["cat-file", "blob", &id]).into_bytes()
}

/// LFS files are compared with their pointers: a rewrite with the same bytes is clean, a changed byte (same size) or a
/// new size is modified, an emptied file is modified and the pointer text itself is as Git answers.
#[test]
fn lfs_files_are_compared_with_their_pointer_as_git_compares_them() {
    let sandbox = Sandbox::new("g2_lfs");
    let path = lfs_repository(&sandbox);
    assert_same(&path, "a fresh commit");
    std::thread::sleep(std::time::Duration::from_millis(60));
    // The same bytes written again: the modification time moves, the content does not.
    sandbox.write_bytes(&path, "assets/big.bin", &big(1, 200_000));
    sandbox.write_bytes(&path, "assets/small.bin", &big(2, 100));
    let got = assert_same(&path, "the same bytes again");
    assert!(got.changes.is_empty() && got.unread.is_empty(), "{got:?}");
    // One byte changed, the size kept.
    let mut changed = big(1, 200_000);
    changed[777] ^= 1;
    sandbox.write_bytes(&path, "assets/big.bin", &changed);
    let got = assert_same(&path, "one byte changed");
    assert!(got.changes.iter().any(|c| c.path == "assets/big.bin" && c.worktree_code == 'M'), "{got:?}");
    // Another size.
    sandbox.write_bytes(&path, "assets/big.bin", &big(1, 200_001));
    assert_same(&path, "another size");
    // Back to the committed bytes.
    sandbox.write_bytes(&path, "assets/big.bin", &big(1, 200_000));
    let got = assert_same(&path, "restored");
    assert!(got.changes.is_empty(), "{got:?}");
    // A small file changed, and one emptied.
    sandbox.write_bytes(&path, "assets/small.bin", &big(9, 100));
    sandbox.write_bytes(&path, "assets/other.bin", b"");
    assert_same(&path, "a small file changed and one emptied");
    // The pointer text itself in the working folder (what a checkout without smudging leaves).
    sandbox.write_bytes(&path, "assets/other.bin", &pointer_of(&path, "assets/other.bin"));
    sandbox.write_bytes(&path, "assets/small.bin", &big(2, 100));
    assert_same(&path, "the pointer text of the file itself");
    // Another file's pointer in it.
    sandbox.write_bytes(&path, "assets/other.bin", &pointer_of(&path, "assets/big.bin"));
    assert_same(&path, "another file's pointer text");
    // Deleted, and an ordinary file changed beside them.
    std::fs::remove_file(path.join("assets/big.bin")).unwrap();
    sandbox.write(&path, "notes.txt", "edited\n");
    assert_same(&path, "a deleted LFS file and an edited ordinary file");
    // An empty LFS file is committed as an empty blob: clean while empty, modified when written to.
    sandbox.write_bytes(&path, "assets/empty.bin", b"");
    run(&path, &["add", "-A"]);
    run(&path, &["commit", "--quiet", "-m", "empty"]);
    std::thread::sleep(std::time::Duration::from_millis(60));
    sandbox.write_bytes(&path, "assets/empty.bin", b"");
    assert_same(&path, "an empty LFS file, rewritten");
    sandbox.write_bytes(&path, "assets/empty.bin", &big(4, 300));
    assert_same(&path, "an empty LFS file with content");
}

/// A pointer that was committed as such (a checkout without smudging, then `git add`): the clean filter passes it
/// through, so Git calls the file clean also when it reads it again.
#[test]
fn a_pointer_committed_as_it_is_stays_clean_when_it_is_read_again() {
    let sandbox = Sandbox::new("g2_lfs_pointer_committed");
    let path = lfs_repository(&sandbox);
    sandbox.write_bytes(&path, "assets/other.bin", &pointer_of(&path, "assets/big.bin"));
    run(&path, &["add", "-A"]);
    run(&path, &["commit", "--quiet", "-m", "a pointer"]);
    // another modification time than the index has: the content decides
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
    let touch = || {
        let file = std::fs::File::options().write(true).open(path.join("assets/other.bin")).unwrap();
        file.set_modified(old).unwrap();
    };
    touch();
    let got = assert_same(&path, "a pointer committed as it is, read again");
    assert!(got.changes.is_empty() && got.unread.is_empty(), "{got:?}");
    // a pointer of the same length with another content
    let mut other = pointer_of(&path, "assets/big.bin");
    let at = other.windows(7).position(|w| w == b"sha256:").unwrap() + 7;
    other[at] = if other[at] == b'0' { b'1' } else { b'0' };
    sandbox.write_bytes(&path, "assets/other.bin", &other);
    touch();
    let got = assert_same(&path, "another pointer of the same length");
    assert!(got.changes.iter().any(|c| c.path == "assets/other.bin"), "{got:?}");
}

/// A pointer that was committed with CRLF, or with an extension's line, is what the clean filter gives again.
#[test]
fn a_pointer_in_an_unusual_form_stays_clean_when_it_is_read_again() {
    let sandbox = Sandbox::new("lfs_unusual_pointer");
    let path = lfs_repository(&sandbox);
    let plain = String::from_utf8(pointer_of(&path, "assets/big.bin")).unwrap();
    let extension = plain.replacen("oid ", &format!("ext-0-demo sha256:{}\noid ", "a".repeat(64)), 1);
    sandbox.write(&path, "assets/other.bin", &plain.replace('\n', "\r\n"));
    sandbox.write(&path, "assets/small.bin", &extension);
    run(&path, &["add", "-A"]);
    run(&path, &["commit", "--quiet", "-m", "unusual pointers"]);
    for name in ["assets/other.bin", "assets/small.bin"] {
        age(&path.join(name), 100);
    }
    let got = assert_same(&path, "pointers in unusual forms, read again");
    assert!(got.changes.is_empty() && got.unread.is_empty(), "{got:?}");
}

/// Where git-lfs was never installed Git takes the file for changed (it compares the raw content). Here it is a Git LFS
/// file all the same: the deliberate difference of docs/ARCHITECTURE.md.
#[test]
fn an_lfs_file_is_one_without_an_installed_git_lfs() {
    let sandbox = Sandbox::new("lfs_not_installed");
    let path = lfs_repository(&sandbox);
    run(&path, &["config", "--remove-section", "filter.lfs"]);
    sandbox.write_bytes(&path, "assets/big.bin", &big(1, 200_000));
    sandbox.write_bytes(&path, "assets/small.bin", &big(9, 100));
    age(&path.join("assets/big.bin"), 100);
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let got = built_in.status(&location).expect("status");
    let changed: Vec<&str> = got.changes.iter().map(|change| change.path.as_str()).collect();
    assert_eq!(changed, ["assets/small.bin"], "{got:?}");
    assert!(got.unread.is_empty(), "{got:?}");
}

/// An `lfs.extension.*` changes what the clean filter writes: those files are named, not compared.
#[test]
fn an_lfs_extension_refuses_the_lfs_files_only() {
    let sandbox = Sandbox::new("g2_lfs_extension");
    let path = lfs_repository(&sandbox);
    run(&path, &["config", "lfs.extension.demo.clean", "demo clean %f"]);
    run(&path, &["config", "lfs.extension.demo.smudge", "demo smudge %f"]);
    run(&path, &["config", "lfs.extension.demo.priority", "0"]);
    std::thread::sleep(std::time::Duration::from_millis(60));
    sandbox.write_bytes(&path, "assets/big.bin", &big(5, 200_000));
    sandbox.write(&path, "notes.txt", "edited\n");
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let got = built_in.status(&location).expect("status");
    let named: Vec<&str> = got.unread.iter().map(|u| u.path.as_str()).collect();
    assert_eq!(named, ["assets/big.bin"], "{got:?}");
    assert!(got.changes.iter().any(|c| c.path == "notes.txt"), "{got:?}");
    assert!(built_in.cli_attempts().is_empty());
}

/// Many requests for one checkout at once: every caller gets Git's answer, from at most one running and one waiting
/// scan.
#[test]
fn concurrent_status_reads_of_one_checkout_all_answer_as_git_does() {
    let sandbox = Sandbox::new("g2_scan_gate");
    let path = lfs_repository(&sandbox);
    std::thread::sleep(std::time::Duration::from_millis(60));
    sandbox.write_bytes(&path, "assets/other.bin", &big(7, 5_000));
    sandbox.write(&path, "untracked.txt", "u\n");
    let want = {
        let oracle = common::git();
        let location = oracle.open(&path).expect("open (oracle)");
        describe(&oracle.status_recursive(&location).expect("git status"))
    };
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let answers: Vec<String> = std::thread::scope(|scope| {
        let threads: Vec<_> =
            (0..8).map(|_| scope.spawn(|| describe(&built_in.status(&location).expect("status")))).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    for answer in &answers {
        assert_eq!(&want, answer);
    }
    assert!(built_in.cli_attempts().is_empty());
}

/// Attribute lines as Git's attr.c reads them: a quoted pattern is one, a line with a `# note` after the attributes and a
/// line starting with `!` are ignored (with a warning). libgit2 reads the first differently from Git and the other two
/// as lines, so the built-in status asks the attribute matcher that follows Git (`native_attributes`).
#[test]
fn quoted_patterns_notes_and_negations_in_attribute_files_are_read_as_git_reads_them() {
    let sandbox = Sandbox::new("g2_lfs_attr_lines");
    let version = common::command().args(["lfs", "version"]).output();
    assert!(version.is_ok_and(|out| out.status.success()), "git-lfs is needed on the PATH for these tests");
    let path = sandbox.init("repo");
    for (key, value) in [
        ("filter.lfs.clean", "git-lfs clean -- %f"),
        ("filter.lfs.smudge", "git-lfs smudge -- %f"),
        ("filter.lfs.process", "git-lfs filter-process"),
        ("filter.lfs.required", "true"),
    ] {
        run(&path, &["config", key, value]);
    }
    sandbox.write(
        &path,
        ".gitattributes",
        "\"my file.bin\" filter=lfs diff=lfs merge=lfs -text\n*.note filter=lfs # note\n!neg.dat filter=lfs\n",
    );
    sandbox.write_bytes(&path, "my file.bin", &big(1, 50_000));
    sandbox.write_bytes(&path, "a.note", &big(2, 3_000));
    sandbox.write_bytes(&path, "neg.dat", &big(3, 3_000));
    run(&path, &["add", "-A"]);
    run(&path, &["commit", "--quiet", "-m", "lines"]);
    // Only the quoted pattern sent a file through the filter.
    assert!(pointer_of(&path, "my file.bin").starts_with(b"version https://git-lfs.github.com/spec/v1"));
    for plain in ["a.note", "neg.dat"] {
        assert_eq!(
            run(&path, &["cat-file", "-s", &format!("HEAD:{plain}")]).trim(),
            "3000",
            "{plain} is stored as it is"
        );
    }
    assert_same(&path, "a fresh commit");
    std::thread::sleep(std::time::Duration::from_millis(60));
    // The same bytes written again: nothing changed, for the pointer file and for the two plain ones.
    sandbox.write_bytes(&path, "my file.bin", &big(1, 50_000));
    sandbox.write_bytes(&path, "a.note", &big(2, 3_000));
    sandbox.write_bytes(&path, "neg.dat", &big(3, 3_000));
    let got = assert_same(&path, "the same bytes again");
    assert!(got.changes.is_empty() && got.unread.is_empty(), "{got:?}");
    // Each file changed.
    sandbox.write_bytes(&path, "my file.bin", &big(9, 50_000));
    sandbox.write_bytes(&path, "a.note", &big(8, 3_000));
    sandbox.write_bytes(&path, "neg.dat", &big(7, 3_000));
    let got = assert_same(&path, "all three changed");
    assert_eq!(got.changes.len(), 3, "{got:?}");
}

/// Sets a file's modification time to `seconds` ago.
fn age(path: &std::path::Path, seconds: u64) {
    let when = std::time::SystemTime::now() - std::time::Duration::from_secs(seconds);
    std::fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(when).unwrap();
}

/// `attr.tree` names a tree Git reads attributes from: the status keeps its rows, and the files that would have to be
/// converted to be compared say why they are not read.
///
/// The files are written ten seconds before the commit, so that the index the commit writes is newer than they are:
/// an unchanged file is then clean by its stat alone and is not read. (A file written in the same clock tick as the
/// index is "racily clean" and has to be read; see the next test. This test used to depend on the clock.)
#[test]
fn attr_tree_refuses_the_files_that_need_conversion_only() {
    let sandbox = Sandbox::new("g2_lfs_attr_tree");
    let path = sandbox.init("repo");
    sandbox.write(&path, "a.txt", "one\n");
    sandbox.write(&path, "b.txt", "two\n");
    age(&path.join("a.txt"), 10);
    age(&path.join("b.txt"), 10);
    sandbox.commit(&path, "base");
    run(&path, &["config", "attr.tree", "HEAD"]);
    std::thread::sleep(std::time::Duration::from_millis(60));
    // The same size as before (4 bytes): Git reads such a file, with the attributes of `attr.tree`; a file of another
    // size is modified to Git without being read, and a row here too.
    sandbox.write(&path, "a.txt", "uno\n");
    sandbox.write(&path, "c.txt", "new\n");
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let status = built_in.status(&location).expect("a status, not a refusal");
    assert!(status.refused.is_none(), "{status:?}");
    assert_eq!(status.unread.iter().map(|u| u.path.as_str()).collect::<Vec<_>>(), ["a.txt"], "{status:?}");
    assert!(status.unread[0].reason.contains("attr.tree"), "{status:?}");
    assert!(status.changes.iter().any(|c| c.path == "c.txt" && c.is_untracked), "{status:?}");
    assert!(built_in.cli_attempts().is_empty());
}

/// A file written in the same clock tick as the index is racily clean: its stat equals the index's, but the stat cannot
/// prove it unchanged, so it has to be read, and under `attr.tree` it cannot be. It is reported as unread, never as
/// clean. The index file is aged here so that every entry is racy, whatever the clock did.
#[test]
fn a_racily_clean_file_is_unread_under_attr_tree_never_clean() {
    let sandbox = Sandbox::new("g2_lfs_attr_tree_racy");
    let path = sandbox.init("repo");
    sandbox.write(&path, "a.txt", "one\n");
    sandbox.write(&path, "b.txt", "two\n");
    sandbox.commit(&path, "base");
    run(&path, &["config", "attr.tree", "HEAD"]);
    // the index is older than the files it records: every entry is racy
    age(&path.join(".git").join("index"), 60);
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let status = built_in.status(&location).expect("a status, not a refusal");
    assert!(status.refused.is_none(), "{status:?}");
    let mut unread: Vec<&str> = status.unread.iter().map(|u| u.path.as_str()).collect();
    unread.sort();
    assert_eq!(unread, ["a.txt", "b.txt"], "{status:?}");
    assert!(status.changes.is_empty(), "a racy file is not shown as changed: {status:?}");
    assert!(status.unread.iter().all(|u| u.reason.contains("attr.tree")), "{status:?}");
    assert!(built_in.cli_attempts().is_empty());
}

/// G2 recheck N3: an LFS file whose content is its pointer's but whose executable bit differs from the index is a
/// change to Git (`core.filemode`), as it is for any file.
#[test]
fn n3_an_lfs_file_with_a_changed_mode_is_modified() {
    let sandbox = Sandbox::new("g2_lfs_mode");
    let path = lfs_repository(&sandbox);
    run(&path, &["config", "core.filemode", "true"]);
    // Windows has no executable bit: there the index says executable and the file cannot be.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = path.join("assets/big.bin");
        let mut permissions = std::fs::metadata(&file).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&file, permissions).unwrap();
    }
    #[cfg(not(unix))]
    {
        run(&path, &["update-index", "--chmod=+x", "assets/big.bin"]);
        run(&path, &["commit", "--quiet", "-m", "executable"]);
    }
    let got = assert_same(&path, "an LFS file with another mode");
    assert!(got.changes.iter().any(|c| c.path == "assets/big.bin" && c.worktree_code == 'M'), "{got:?}");
}

/// F11 of the review of T5c: a file committed as plain text, and a rule that makes it an LFS file afterwards. Its
/// stat data no longer fit the entry once it is rewritten (the same bytes), and Git's clean filter then gives a
/// pointer, which is not the blob in the index: ` M`. The built-in status read only the rows libgit2 reported, so it
/// said nothing.
#[test]
fn f11_a_stale_lfs_entry_is_compared_with_its_pointer_too() {
    let sandbox = Sandbox::new("g2_lfs_stale");
    let path = lfs_repository(&sandbox);
    sandbox.write(&path, "a.dat", "committed as plain text\n");
    run(&path, &["add", "a.dat"]);
    run(&path, &["commit", "--quiet", "-m", "plain data"]);
    sandbox.write(
        &path,
        ".gitattributes",
        "*.bin filter=lfs diff=lfs merge=lfs -text\n*.dat filter=lfs diff=lfs merge=lfs -text\n",
    );
    run(&path, &["add", ".gitattributes"]);
    run(&path, &["commit", "--quiet", "-m", "dat files are LFS files now"]);
    assert_same(&path, "nothing rewritten yet");
    std::thread::sleep(std::time::Duration::from_millis(60));
    sandbox.write(&path, "a.dat", "committed as plain text\n");
    let got = assert_same(&path, "the same bytes rewritten");
    assert!(got.changes.iter().any(|c| c.path == "a.dat" && c.worktree_code == 'M'), "{got:?}");
}

/// Git's index has 2 GiB as the size of a file of 4 GiB, as it has 32 bits for it and 0 means something else. The file has no
/// content and takes no room.
#[cfg(unix)]
#[test]
fn a_file_of_4_gib_that_nobody_changed_is_clean() {
    let sandbox = Sandbox::new("lfs_four_gib");
    let path = lfs_repository(&sandbox);
    let four = std::fs::File::create(path.join("four.bin")).unwrap();
    four.set_len(1 << 32).unwrap();
    four.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(10)).unwrap();
    drop(four);
    // (hashing 4 GiB is not what is tested: the pointer is made up)
    let pointer =
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 4294967296\n", "a".repeat(64));
    sandbox.write(&path, ".git/pointer", &pointer);
    run(&path, &["config", "--unset", "filter.lfs.process"]);
    run(&path, &["-c", "filter.lfs.clean=cat > /dev/null; cat .git/pointer", "add", "four.bin"]);
    run(&path, &["commit", "--quiet", "-m", "four"]);
    assert!(run(&path, &["ls-files", "--debug", "four.bin"]).contains("size: 2147483648"), "the premise");
    let got = assert_same(&path, "4 GiB");
    assert!(got.changes.is_empty() && got.unread.is_empty(), "{got:?}");
}
