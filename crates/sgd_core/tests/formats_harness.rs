//! The fixtures of the four repository kinds (`common/formats.rs`) are what they say: each has its format in the
//! configuration and in the bytes on disk, and all four have the same history. And what the engine does with the three
//! new kinds until it reads them: it refuses them by name and leaves every byte alone.

mod common;
#[path = "common/formats.rs"]
mod formats;

use common::run;
use formats::{Fixture, Kind, hex};
use sgd_core::unsupported;
use std::path::{Path, PathBuf};

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn read_text(path: &Path) -> String {
    String::from_utf8(read(path)).expect("a text file")
}

/// The files of `folder` with the extension.
fn files_named(folder: &Path, extension: &str) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).unwrap_or_else(|error| panic!("{}: {error}", folder.display()));
    let paths = entries.map(|entry| entry.unwrap().path());
    paths.filter(|path| path.extension().is_some_and(|found| found == extension)).collect()
}

fn number(bytes: &[u8]) -> usize {
    bytes.iter().fold(0, |number, byte| number << 8 | usize::from(*byte))
}

/// The Git directories of the linked worktrees, in `.git/worktrees`.
fn linked(fixture: &Fixture) -> Vec<PathBuf> {
    ["side", "stopped", "detached"].map(|name| fixture.repo.join(".git").join("worktrees").join(name)).to_vec()
}

#[test]
fn each_kind_has_its_format_in_the_configuration_and_on_disk() {
    for kind in Kind::ALL {
        let fixture = formats::make(kind, "formats_on_disk");
        the_configuration_names_the_format(&fixture);
        the_object_ids_have_the_length(&fixture);
        the_references_are_where_the_format_has_them(&fixture);
    }
}

fn the_configuration_names_the_format(fixture: &Fixture) {
    let kind = fixture.kind;
    let config = read_text(&fixture.repo.join(".git").join("config")).to_lowercase();
    let has = |line: &str| config.lines().any(|found| found.trim() == line);
    let default = kind == Kind::FilesSha1;
    assert!(has(&format!("repositoryformatversion = {}", if default { 0 } else { 1 })), "{kind:?}: {config}");
    assert_eq!(has("objectformat = sha256"), kind.is_sha256(), "{kind:?}: {config}");
    assert_eq!(has("refstorage = reftable"), kind.is_reftable(), "{kind:?}: {config}");
    assert_eq!(has("[extensions]"), !default, "{kind:?}: {config}");
    // and Git says the same in every checkout
    for checkout in fixture.checkouts() {
        let said = run(checkout, &["rev-parse", "--show-object-format", "--show-ref-format"]);
        assert_eq!(said, format!("{}\n{}\n", kind.object_format(), kind.ref_format()), "{}", checkout.display());
    }
}

fn the_object_ids_have_the_length(fixture: &Fixture) {
    let kind = fixture.kind;
    let (git, id_len) = (fixture.repo.join(".git"), kind.hex_len() / 2);

    // the history is in one pack, whose index (version 2) has ids of this length: the header, the table of 256
    // counts, then id, checksum and offset for each object, and two hashes
    let packs = files_named(&git.join("objects").join("pack"), "idx");
    assert_eq!(packs.len(), 1, "{kind:?}: {packs:?}");
    let idx = read(&packs[0]);
    assert_eq!(&idx[..8], b"\xfftOc\0\0\0\x02", "{kind:?}");
    let objects = number(&idx[8 + 255 * 4..8 + 256 * 4]);
    assert!(objects > 12, "{kind:?}: the history's objects are in the pack ({objects})");
    assert_eq!(idx.len(), 8 + 256 * 4 + objects * (id_len + 4 + 4) + 2 * id_len, "{kind:?}");

    // the objects written since (the stashes) are loose, named by the rest of the id
    let stash = run(&fixture.repo, &["rev-parse", "refs/stash"]);
    let stash = stash.trim();
    assert_eq!(stash.len(), kind.hex_len(), "{kind:?}");
    assert!(git.join("objects").join(&stash[..2]).join(&stash[2..]).is_file(), "{kind:?}: {stash}");

    // the first entry of each index: after the header (12 bytes) and the file's data (40) comes the id
    let folders = linked(fixture).into_iter().chain([git.clone()]);
    for (folder, checkout) in folders.zip([&fixture.side, &fixture.stopped, &fixture.detached, &fixture.repo]) {
        let index = read(&folder.join("index"));
        assert_eq!(&index[..4], b"DIRC", "{kind:?}");
        let first = formats::index(checkout);
        let expected = first.split_whitespace().nth(1).unwrap();
        assert_eq!(hex(&index[52..52 + id_len]), expected, "{kind:?}: {}", folder.display());
        assert_eq!(expected.len(), kind.hex_len(), "{kind:?}");
    }
}

fn the_references_are_where_the_format_has_them(fixture: &Fixture) {
    let kind = fixture.kind;
    let git = fixture.repo.join(".git");
    let stopped = git.join("worktrees").join("stopped");
    if !kind.is_reftable() {
        assert_eq!(read_text(&git.join("HEAD")), "ref: refs/heads/main\n", "{kind:?}");
        assert_eq!(read_text(&stopped.join("HEAD")), "ref: refs/heads/picked\n", "{kind:?}");
        assert_eq!(read_text(&stopped.join("CHERRY_PICK_HEAD")).trim().len(), kind.hex_len(), "{kind:?}");
        assert!(git.join("refs").join("heads").is_dir() && !git.join("reftable").exists(), "{kind:?}");
        // the history's references are packed, the later ones loose
        let packed = read_text(&git.join("packed-refs"));
        let main = packed.lines().find(|line| line.ends_with(" refs/heads/main")).expect("main is packed");
        assert_eq!(main.split(' ').next().unwrap().len(), kind.hex_len(), "{kind:?}: {packed}");
        assert_eq!(read_text(&git.join("refs").join("heads").join("picked")).trim().len(), kind.hex_len());
        assert!(git.join("logs").join("refs").join("stash").is_file(), "{kind:?}");
        return;
    }
    // the main stack, and one of its own for each linked worktree; the old places hold a stub or nothing
    for folder in linked(fixture).iter().chain([&git]) {
        assert_eq!(read_text(&folder.join("HEAD")), "ref: refs/heads/.invalid\n", "{kind:?}: {}", folder.display());
        assert!(folder.join("refs").join("heads").is_file(), "{kind:?}: {}", folder.display());
        for name in ["logs", "packed-refs", "ORIG_HEAD", "CHERRY_PICK_HEAD", "AUTO_MERGE"] {
            assert!(!folder.join(name).exists(), "{kind:?}: {name} in {}", folder.display());
        }
        let stack = folder.join("reftable");
        let tables = read_text(&stack.join("tables.list"));
        assert!(!tables.is_empty(), "{kind:?}: {}", folder.display());
        for table in tables.lines() {
            // version 1 is SHA-1; version 2 names its hash after the block size and the two update numbers
            let bytes = read(&stack.join(table));
            assert_eq!(&bytes[..4], b"REFT", "{kind:?}: {table}");
            assert_eq!(bytes[4], if kind.is_sha256() { 2 } else { 1 }, "{kind:?}: {table}");
            assert_eq!(&bytes[24..28] == b"s256", kind.is_sha256(), "{kind:?}: {table}");
        }
    }
}

#[test]
fn the_same_history_is_in_all_four() {
    let fixtures = Kind::ALL.map(|kind| formats::make(kind, "formats_same"));
    let expected = fixtures[0].answers();
    for fixture in &fixtures {
        formats::verify(&fixture.repo);
        formats::verify(&fixture.stopped);
        assert_eq!(fixture.checkouts().len(), 4);
        assert_eq!(fixture.answers(), expected, "{:?} against FilesSha1", fixture.kind);
    }

    // what is in it, so that four empty answers are no success (the texts are equal, so one of them is enough)
    let count = |start: &str| expected.lines().filter(|line| line.starts_with(start)).count();
    let part = |name: &str| {
        let text = expected.split("== ").find_map(|part| part.strip_prefix(&format!("{name}\n")));
        text.unwrap_or_else(|| panic!("no {name} in {expected}"))
    };
    // the 12 commits of the stream and the newest stash's two (the older stash is only in the log of `refs/stash`)
    let parents: Vec<usize> = part("log")
        .lines()
        .filter_map(|line| line.strip_prefix("  parents"))
        .map(|ids| ids.matches("<commit ").count())
        .collect();
    let with = |number: usize| parents.iter().filter(|count| **count == number).count();
    assert_eq!((parents.len(), with(0), with(2), with(3)), (14, 1, 2, 1), "{expected}");
    assert_eq!((count("worktree <root>/"), count("locked on a drive that is away")), (4, 1), "{expected}");
    for text in ["On main: the first stash", "On main: the second stash"] {
        assert!(part("reflogs").contains(text), "{text} in {}", part("reflogs"));
    }
    let status = part("repo: status");
    for line in ["# branch.upstream origin/main", "# branch.ab +6 -0", "# stash 2", "? \"new file \\303\\274.txt\""] {
        assert!(status.lines().any(|found| found == line), "{line} in {status}");
    }
    for change in ["1 M. N...", "1 .M N...", "1 .D N..."] {
        assert_eq!(status.matches(change).count(), 1, "{change} in {status}");
    }
    let status = part("stopped: status");
    assert!(status.contains("u UU N...") && status.contains("# branch.head picked"), "{status}");
    let refs = part("stopped: refs");
    for name in ["HEAD", "ORIG_HEAD", "CHERRY_PICK_HEAD", "AUTO_MERGE", "refs/remotes/origin/HEAD", "refs/stash"] {
        assert!(refs.lines().any(|line| line.starts_with(&format!("{name} "))), "{name} in {refs}");
    }
    assert!(refs.contains("\nrefs/tags/light commit ") && refs.contains("\nrefs/tags/v1.0 tag "), "{refs}");
    let odd = run(&fixtures[3].repo, &["ls-tree", "-r", "--name-only", "odd-names"]);
    assert!(odd.contains("\"tab\\there.txt\"") && odd.contains("\"say \\\"hello\\\".txt\""), "{odd}");
}

/// `make` twice is a twin: the ids themselves are the same, not only the neutral names. And the neutral names do tell
/// contents apart.
#[test]
fn a_second_fixture_is_a_twin_until_one_changes() {
    let kind = Kind::ReftableSha256;
    let (ours, theirs) = (formats::make(kind, "formats_twin_a"), formats::make(kind, "formats_twin_b"));
    for (left, right) in ours.checkouts().into_iter().zip(theirs.checkouts()) {
        assert_eq!(formats::refs(left), formats::refs(right), "{kind:?}");
        assert_eq!(formats::index(left), formats::index(right), "{kind:?}");
        assert_ne!(left, right);
        // each knows its own folders, not those it was copied from
        let top = PathBuf::from(run(right, &["rev-parse", "--show-toplevel"]).trim_end());
        assert_eq!(std::fs::canonicalize(top).unwrap(), std::fs::canonicalize(right).unwrap(), "{kind:?}");
    }
    // the indexes know the files' times: Git finds a clean checkout clean without reading a file again
    for clean in [&theirs.side, &theirs.detached] {
        assert_eq!(run(clean, &["diff-files", "--name-only"]), "", "{kind:?}: {}", clean.display());
    }
    assert_eq!(formats::reflogs(&ours.repo), formats::reflogs(&theirs.repo), "{kind:?}");
    assert_eq!(ours.answers(), theirs.answers(), "{kind:?}");

    let commit = |fixture: &Fixture, text: &str| {
        fixture.sandbox.write(&fixture.side, "side.txt", text);
        formats::git_at(100, &fixture.side, &["commit", "--quiet", "--all", "-m", "Side: change the file"]);
    };
    commit(&ours, "one\n");
    commit(&theirs, "two\n");
    assert_ne!(ours.answers(), theirs.answers(), "{kind:?}: the file's content differs");
}

/// Until the engine reads a format, opening such a repository is refused with a sentence that names the format, from
/// every folder a person can open, and no file is written, added, deleted or touched. (The phase that reads a kind takes
/// it out of this list.)
#[test]
fn the_engine_refuses_the_new_kinds_by_name_and_changes_nothing() {
    for kind in Kind::ALL {
        let fixture = formats::make(kind, "formats_refused");
        let before = formats::snapshot(&fixture.sandbox.root);
        assert!(before.len() > 50, "{kind:?}: the snapshot holds the repository ({} entries)", before.len());
        let source = fixture.repo.join("src");
        for folder in fixture.checkouts().into_iter().chain([source.as_path()]) {
            let git = common::native(Vec::new());
            let opened = git.open(folder);
            if kind == Kind::FilesSha1 {
                // the control: the same repository in the kind the engine reads opens, and its changes are Git's
                let location = opened.unwrap_or_else(|error| panic!("{}: {error:#}", folder.display()));
                let status = git.status(&location).unwrap_or_else(|error| panic!("{}: {error:#}", folder.display()));
                let expected = formats::status(folder).lines().filter(|line| !line.starts_with('#')).count();
                assert_eq!(status.changes.len(), expected, "{}", folder.display());
                continue;
            }
            let error = opened.expect_err("a kind the engine does not read");
            let refusal = unsupported(&error).unwrap_or_else(|| panic!("{kind:?}: {error:#}"));
            assert_eq!(refusal.operation, "open this repository", "{kind:?}");
            // libgit2 1.9 names the extension or its value, the engine on libgit2 2.0 the format
            let words =
                refusal.requirement.to_lowercase().replace("sha-256", "sha256").replace("refstorage", "reftable");
            let named =
                (kind.is_sha256() && words.contains("sha256")) || (kind.is_reftable() && words.contains("reftable"));
            assert!(named, "{kind:?}: {}", refusal.requirement);
            assert!(git.cli_attempts().is_empty(), "{kind:?}: {:?}", git.cli_attempts());
        }
        assert!(formats::snapshot(&fixture.sandbox.root) == before, "{kind:?}: something in the repository changed");
    }
}
