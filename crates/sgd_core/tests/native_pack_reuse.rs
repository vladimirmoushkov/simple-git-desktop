//! What a push sends of an object that is packed already: the entry of that pack as it stands there, when it is whole or its
//! base goes, too (libgit2 patch 31). And what must never be sent: an entry whose bytes don't have the CRC of its index.
//!
//! The packs are made without compression, so an entry that was copied is told from one that was made anew by its size. The
//! remote is a folder; the pack is the same over http and ssh.

mod common;

use common::Sandbox;
use sgd_core::{Cancel, Git, Progress};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn run(folder: &Path, arguments: &[&str]) -> String {
    common::run(folder, arguments).trim().to_string()
}

fn run_input(folder: &Path, input: &str, arguments: &[&str]) -> String {
    common::run_input(folder, input, arguments).trim().to_string()
}

/// (Git makes its packs read-only.)
#[allow(clippy::permissions_set_readonly_false)]
fn make_writable(file: &Path) {
    let mut permissions = std::fs::metadata(file).unwrap().permissions();
    permissions.set_readonly(false);
    std::fs::set_permissions(file, permissions).unwrap();
}

/// Of `verify-pack -v`: the type, the size (of a delta: the delta's), the size in the pack, and the base.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    kind: String,
    size: usize,
    packed: usize,
    base: Option<String>,
}

fn packs(repository: &Path) -> Vec<PathBuf> {
    let folder = PathBuf::from(run(repository, &["rev-parse", "--absolute-git-dir"])).join("objects").join("pack");
    let mut found: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|name| name == "pack"))
        .collect();
    found.sort();
    found
}

fn entries_of(repository: &Path, pack: &Path) -> BTreeMap<String, Entry> {
    run(repository, &["verify-pack", "-v", pack.to_str().unwrap()])
        .lines()
        .filter_map(|line| {
            let part: Vec<&str> = line.split_whitespace().collect();
            if part.len() < 5 || part[0].len() != common::id_digits() {
                return None;
            }
            let entry = Entry {
                kind: part[1].into(),
                size: part[2].parse().unwrap(),
                packed: part[3].parse().unwrap(),
                base: part.get(6).map(|base| base.to_string()),
            };
            Some((part[0].to_string(), entry))
        })
        .collect()
}

/// Of the only pack.
fn entries(repository: &Path) -> BTreeMap<String, Entry> {
    let packs = packs(repository);
    assert_eq!(packs.len(), 1, "{packs:?}");
    entries_of(repository, &packs[0])
}

fn text(seed: usize, lines: usize) -> String {
    (0..lines).map(|line| format!("line {line} of the file, {}\n", (line * 7919 + seed) % 1009)).collect()
}

/// `versions` commits, each with another line changed in `big.txt` and a file of its own.
fn history(sandbox: &Sandbox, name: &str, versions: usize) -> PathBuf {
    let work = sandbox.init(name);
    let mut lines: Vec<String> = text(1, 400).lines().map(String::from).collect();
    for version in 0..versions {
        lines[version * 13 % 400] = format!("changed in version {version}");
        sandbox.write(&work, "big.txt", &(lines.join("\n") + "\n"));
        sandbox.write(&work, &format!("folder/{version}.txt"), &text(version, 20));
        sandbox.commit(&work, &format!("version {version}"));
    }
    work
}

fn repack(work: &Path, more: &[&str]) {
    let mut arguments = vec!["-c", "pack.compression=0", "repack", "-a", "-d", "-f", "-q"];
    arguments.extend(more);
    run(work, &arguments);
}

fn remote(sandbox: &Sandbox, work: &Path, name: &str) -> PathBuf {
    let bare = sandbox.path(&[name]);
    run(&sandbox.root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
    run(work, &["remote", "add", name, bare.to_str().unwrap()]);
    bare
}

fn engine() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

fn push(work: &Path, to: &str, branch: &str) -> anyhow::Result<()> {
    let git = engine();
    let location = git.open(work).unwrap();
    git.push_with_progress(&location, branch, Some(to), None, &Cancel::new(), None)
}

fn objects(repository: &Path, branch: &str) -> Vec<String> {
    let mut found: Vec<String> = run(repository, &["rev-list", "--objects", branch])
        .lines()
        .map(|line| line.split(' ').next().unwrap().to_string())
        .collect();
    found.sort();
    found
}

/// The push arrived whole and sound.
fn arrived(work: &Path, bare: &Path, branch: &str) {
    assert_eq!(run(work, &["rev-parse", branch]), run(bare, &["rev-parse", branch]));
    assert_eq!(objects(work, branch), objects(bare, branch));
    run(bare, &["fsck", "--strict", "--no-dangling"]);
}

/// The same kind, size and base, and for a whole object the same number of bytes. (A delta names its base in another way.)
fn is_copied(ours: &Entry, theirs: &Entry) -> bool {
    let whole = ours.base.is_none();
    (&ours.kind, ours.size, &ours.base) == (&theirs.kind, theirs.size, &theirs.base)
        && (!whole || ours.packed == theirs.packed)
}

#[test]
fn a_packed_object_goes_as_its_pack_has_it() {
    let sandbox = Sandbox::new("pack_reuse_plain");
    let work = history(&sandbox, "work", 30);
    repack(&work, &[]);
    let before = entries(&work);
    let bare = remote(&sandbox, &work, "to");
    push(&work, "to", "main").unwrap();
    arrived(&work, &bare, "main");
    let after = entries(&bare);
    let deltas = before.values().filter(|entry| entry.base.is_some()).count();
    println!("EVIDENCE|reuse: {} objects, {deltas} deltas", before.len());
    assert!(deltas > 25);
    let other: Vec<_> = after.iter().filter(|(id, entry)| !is_copied(entry, &before[*id])).collect();
    assert!(other.is_empty() && after.len() == before.len(), "{other:#?}");
}

/// The older versions of the file are deltas on the newest one, which does not go.
#[test]
fn a_delta_whose_base_does_not_go_is_made_anew() {
    let sandbox = Sandbox::new("pack_reuse_base");
    let work = history(&sandbox, "work", 30);
    repack(&work, &[]);
    run(&work, &["branch", "old", "main~20"]);
    let (before, sent) = (entries(&work), objects(&work, "old"));
    let left: Vec<&String> =
        sent.iter().filter(|id| before[*id].base.as_ref().is_some_and(|base| !sent.contains(base))).collect();
    assert!(!left.is_empty(), "no delta loses its base");
    let bare = remote(&sandbox, &work, "to");
    push(&work, "to", "old").unwrap();
    arrived(&work, &bare, "old");
    let after = entries(&bare);
    assert_eq!(after.len(), sent.len());
    for id in left {
        assert_ne!(after[id].base, before[id].base);
    }
    assert!(after.iter().filter(|(id, entry)| is_copied(entry, &before[*id])).count() > sent.len() / 2);

    // the rest, to a remote that has the beginning
    push(&work, "to", "main").unwrap();
    arrived(&work, &bare, "main");
}

/// Loose objects beside packed ones: the packed ones are copied, and a loose one can be a delta on a packed one.
#[test]
fn new_objects_go_with_packed_ones() {
    let sandbox = Sandbox::new("pack_reuse_mixed");
    let work = history(&sandbox, "work", 10);
    repack(&work, &[]);
    let before = entries(&work);
    let content = std::fs::read_to_string(work.join("big.txt")).unwrap();
    sandbox.write(&work, "big.txt", &content.replace("line 17 of the file", "a line that is new"));
    sandbox.commit(&work, "loose");
    let new = run(&work, &["rev-parse", "HEAD:big.txt"]);
    let bare = remote(&sandbox, &work, "to");
    push(&work, "to", "main").unwrap();
    arrived(&work, &bare, "main");
    let after = entries(&bare);
    // (or a whole one became a delta on a new object: no pack had both)
    let is_on_a_new_one = |entry: &Entry| entry.base.as_ref().is_some_and(|base| !before.contains_key(base));
    assert!(before.iter().all(|(id, entry)| is_copied(&after[id], entry) || is_on_a_new_one(&after[id])));
    assert!(before.iter().filter(|(id, entry)| is_copied(&after[*id], entry)).count() > before.len() - 5);
    assert!(after[&new].base.is_some(), "{:?}", after[&new]);
}

/// What the index calls the place of an object, and its CRC.
fn damage(pack: &Path, id: &str, in_the_data: bool) {
    let index = pack.with_extension("idx");
    let mut bytes = std::fs::read(&index).unwrap();
    let number = |bytes: &[u8], at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let (count, digest) = (number(&bytes, 8 + 255 * 4), id.len() / 2);
    let raw: Vec<u8> = (0..digest).map(|i| u8::from_str_radix(&id[2 * i..2 * i + 2], 16).unwrap()).collect();
    let names = 8 + 256 * 4;
    let nth = (0..count).find(|i| bytes[names + i * digest..names + (i + 1) * digest] == raw[..]).unwrap();
    let crc = names + count * digest + nth * 4;
    let place = number(&bytes, crc + count * 4);
    let file = if in_the_data {
        bytes = std::fs::read(pack).unwrap();
        // (behind the entry's head and the name of a base)
        bytes[place + 60] ^= 1;
        pack
    } else {
        bytes[crc] ^= 1;
        &index
    };
    make_writable(file);
    std::fs::write(file, bytes).unwrap();
}

/// One bit is wrong, in the data or only in the CRC, of a small and a large whole object and of a delta. With another copy, loose or
/// in a second pack, the push arrives; without one it names the object and the remote is not changed. A CRC that is wrong for
/// good data does no harm.
#[test]
fn a_damaged_entry_is_never_sent() {
    let sandbox = Sandbox::new("pack_reuse_damaged");
    for what in ["small", "large", "delta"] {
        for copy in ["none", "loose", "pack"] {
            for in_the_data in [true, false] {
                let name = format!("{what}-{copy}-{in_the_data}");
                let work = history(&sandbox, &name, 6);
                let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
                let mut noise = |bytes: usize| -> Vec<u8> {
                    let mut next = || {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        (seed >> 32) as u8
                    };
                    (0..bytes).map(|_| next()).collect()
                };
                sandbox.write_bytes(&work, "small.bin", &noise(5_000));
                sandbox.write_bytes(&work, "large.bin", &noise(300_000));
                sandbox.commit(&work, "binary");
                // (all objects are still loose)
                let objects = work.join(".git").join("objects");
                let kept = sandbox.path(&[&format!("{name}-kept")]);
                copy_folder(&objects, &kept);
                repack(&work, &[]);
                let id = if what == "delta" {
                    let all = entries(&work);
                    let is_wanted = |entry: &Entry| entry.kind == "blob" && entry.base.is_some() && entry.packed > 70;
                    let found = all.iter().find(|(_, entry)| is_wanted(entry));
                    found.unwrap_or_else(|| panic!("no such delta: {all:#?}")).0.clone()
                } else {
                    run(&work, &["rev-parse", &format!("HEAD:{what}.bin")])
                };
                let pack = packs(&work)[0].clone();
                if copy == "pack" {
                    run_input(
                        &work,
                        &format!("{id}\n"),
                        &["pack-objects", "-q", objects.join("pack/other").to_str().unwrap()],
                    );
                    // the damaged one is the newer one, so that it is asked first
                    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
                    for other in packs(&work).iter().filter(|other| **other != pack) {
                        make_writable(other);
                        std::fs::File::options().append(true).open(other).unwrap().set_modified(old).unwrap();
                    }
                }
                damage(&pack, &id, in_the_data);
                if copy == "loose" {
                    copy_folder(&kept.join(&id[..2]), &objects.join(&id[..2]));
                }
                let bare = remote(&sandbox, &work, &format!("{name}-to"));
                let pushed = push(&work, &format!("{name}-to"), "main");
                if in_the_data && copy == "none" {
                    let said = format!("{:#}", pushed.unwrap_err());
                    println!("EVIDENCE|damaged {name}: {said}");
                    assert!(said.contains(&id), "{name}: {said}");
                    assert!(run(&bare, &["for-each-ref"]).is_empty(), "{name}");
                    assert!(said.contains("The remote was not changed.") && !said.contains("may "), "{name}: {said}");
                } else {
                    pushed.unwrap_or_else(|error| panic!("{name}: {error:#}"));
                    assert_eq!(run(&bare, &["rev-parse", "main"]), run(&work, &["rev-parse", "main"]));
                    run(&bare, &["fsck", "--strict", "--no-dangling"]);
                }
            }
        }
    }
}

/// The object of a name, loose, with one bit changed or gone.
fn spoil_loose(repository: &Path, id: &str, is_gone: bool) {
    let objects = PathBuf::from(run(repository, &["rev-parse", "--absolute-git-dir"])).join("objects");
    let file = objects.join(&id[..2]).join(&id[2..]);
    make_writable(&file);
    if is_gone {
        std::fs::remove_file(&file).unwrap();
    } else {
        let mut bytes = std::fs::read(&file).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        std::fs::write(&file, bytes).unwrap();
    }
}

/// An object of an older commit is missing, or its only copy is damaged. The push names it and says that the remote was not
/// changed: what this repository can't give is known before the pack has its end.
#[test]
fn a_push_names_the_object_that_is_missing_here() {
    let sandbox = Sandbox::new("pack_reuse_missing");
    for (what, at) in [("blob", "HEAD~2:big.txt"), ("tree", "HEAD~2^{tree}"), ("commit", "HEAD~2")] {
        for is_gone in [true, false] {
            let name = format!("{what}-{is_gone}");
            let work = history(&sandbox, &name, 6);
            let id = run(&work, &["rev-parse", at]);
            let bare = remote(&sandbox, &work, &format!("{name}-to"));
            spoil_loose(&work, &id, is_gone);
            let said = format!("{:#}", push(&work, &format!("{name}-to"), "main").unwrap_err());
            println!("EVIDENCE|push {name}: {said}");
            // (a tree or commit that can't be read is found earlier, by the search for the files of Git LFS)
            assert!(said.contains(&id) || (what != "blob" && !is_gone), "{name}: {said}");
            assert!(!said.contains("may ") && !said.contains("unable to access"), "{name}: {said}");
            assert!(
                said.contains("The remote was not changed.") || said.contains("nothing was pushed"),
                "{name}: {said}"
            );
            assert!(run(&bare, &["for-each-ref"]).is_empty(), "{name}");
            assert_eq!(packs(&bare), Vec::<PathBuf>::new(), "{name}");
        }
    }
}

/// The same for a repository that a fetch or a clone reads from its folder: the object is named, no reference is made.
#[test]
fn a_fetch_and_a_clone_name_the_object_that_the_folder_lacks() {
    let sandbox = Sandbox::new("pack_reuse_source");
    for is_gone in [true, false] {
        let name = format!("source-{is_gone}");
        let source = history(&sandbox, &name, 6);
        let id = run(&source, &["rev-parse", "HEAD~2:big.txt"]);
        spoil_loose(&source, &id, is_gone);
        let address = source.to_str().unwrap();
        let check = |how: &str, error: anyhow::Error| {
            let said = format!("{error:#}");
            println!("EVIDENCE|{how} {name}: {said}");
            assert!(said.contains(&id) && said.contains("cannot take the objects from"), "{how} {name}: {said}");
        };
        let to = sandbox.path(&[&format!("{name}-clone")]);
        let engine = engine();
        check("clone", engine.clone_repository_with_progress(address, &to, None, &Cancel::new(), None).unwrap_err());
        assert!(!to.exists(), "{name}");
        let to = sandbox.init(&format!("{name}-fetch"));
        run(&to, &["remote", "add", "origin", address]);
        let location = engine.open(&to).unwrap();
        check("fetch", engine.fetch_with_progress(&location, None, &Cancel::new(), None).unwrap_err());
        assert!(run(&to, &["for-each-ref"]).is_empty(), "{name}");
    }
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        if entry.path().is_dir() {
            copy_folder(&entry.path(), &to.join(entry.file_name()));
        } else {
            let _ = std::fs::copy(entry.path(), to.join(entry.file_name()));
        }
    }
}

/// An index without CRCs: everything is made anew.
#[test]
fn nothing_is_copied_by_an_index_of_version_1() {
    let sandbox = Sandbox::new("pack_reuse_v1");
    let work = history(&sandbox, "work", 6);
    run(&work, &["config", "pack.indexVersion", "1"]);
    repack(&work, &[]);
    let before = entries(&work);
    let bare = remote(&sandbox, &work, "to");
    push(&work, "to", "main").unwrap();
    arrived(&work, &bare, "main");
    let after = entries(&bare);
    let big = |all: &BTreeMap<String, Entry>| all.values().filter(|e| e.kind == "blob" && e.packed > 8_000).count();
    assert!(big(&before) > 0 && big(&after) == 0, "{before:#?}\n{after:#?}");
}

/// In one pack the first object is a delta on the last, in another the last on the first, and each is found in the pack where it
/// is a delta.
#[test]
fn two_packs_that_need_each_other_are_no_circle() {
    let sandbox = Sandbox::new("pack_reuse_circle");
    let work = sandbox.init("work");
    let long = text(3, 300);
    sandbox.write(&work, "1", &long);
    sandbox.write(&work, "2", "only in the second pack\n");
    sandbox.write(&work, "3", &long.replace("line 5 of", "row 5 of"));
    sandbox.commit(&work, "one");
    let id = |name: &str| run(&work, &["rev-parse", name]);
    let (first, second, third) = (id("HEAD:1"), id("HEAD:2"), id("HEAD:3"));
    let folder = work.join(".git").join("objects").join("pack");
    let pack = |list: String, name: &str| {
        let out = folder.join(name);
        run_input(&work, &list, &["pack-objects", "-q", "--no-reuse-delta", out.to_str().unwrap()]);
        let file = packs(&work).into_iter().find(|path| path.file_name().unwrap().to_str().unwrap().starts_with(name));
        entries_of(&work, &file.unwrap())
    };
    // (the one that Git looks at first becomes the base; the names it is given say which that is)
    let (commit, tree) = (id("HEAD"), id("HEAD^{tree}"));
    let one = pack(format!("{commit}\n{tree}\n{first} a\n{third} z\n"), "one");
    let two = pack(format!("{second} m\n{first} z\n{third} a\n"), "two");
    assert_eq!(one[&first].base.as_ref(), Some(&third), "{one:#?}");
    assert_eq!(two[&third].base.as_ref(), Some(&first), "{two:#?}");
    run(&work, &["prune-packed", "-q"]);
    let bare = remote(&sandbox, &work, "to");
    push(&work, "to", "main").unwrap();
    arrived(&work, &bare, "main");
}

/// The packs of a repository that this one borrows from.
#[test]
fn objects_of_an_alternate_are_copied() {
    let sandbox = Sandbox::new("pack_reuse_alternate");
    let source = history(&sandbox, "source", 10);
    repack(&source, &[]);
    let before = entries(&source);
    let work = sandbox.path(&["work"]);
    run(&sandbox.root, &["clone", "-q", "--shared", source.to_str().unwrap(), work.to_str().unwrap()]);
    run(&work, &["remote", "remove", "origin"]);
    assert_eq!(packs(&work), Vec::<PathBuf>::new());
    let bare = remote(&sandbox, &work, "to");
    push(&work, "to", "main").unwrap();
    arrived(&work, &bare, "main");
    let after = entries(&bare);
    assert!(after.iter().all(|(id, entry)| is_copied(entry, &before[id])));
}

/// How long the longest chain of deltas is.
fn depth(all: &BTreeMap<String, Entry>) -> usize {
    let length = |id: &String| std::iter::successors(all[id].base.as_ref(), |base| all[*base].base.as_ref()).count();
    all.keys().map(length).max().unwrap()
}

/// A chain that is far longer than this library would make one.
#[test]
fn a_long_chain_is_copied() {
    let sandbox = Sandbox::new("pack_reuse_chain");
    let work = sandbox.init("work");
    let mut stream = String::new();
    let mut lines: Vec<String> = text(5, 200).lines().map(String::from).collect();
    for version in 0..700 {
        lines[version % 200] = format!("changed in version {version:04}");
        let content = lines.join("\n");
        stream += "commit refs/heads/main\ncommitter T <t@example.com> 1700000000 +0000\ndata 1\nm\n";
        stream += &format!("M 100644 inline a.txt\ndata {}\n{content}\n", content.len());
    }
    run_input(&work, &stream, &["-c", "pack.compression=0", "fast-import", "--quiet", "--force", "--depth=4000"]);
    let before = entries(&work);
    println!("EVIDENCE|reuse: a chain of {}", depth(&before));
    assert!(depth(&before) > 200, "{}", depth(&before));
    let bare = remote(&sandbox, &work, "to");
    push(&work, "to", "main").unwrap();
    arrived(&work, &bare, "main");
    assert_eq!(depth(&entries(&bare)), depth(&before));
}

/// Somebody repacks the repository when the push has begun: the packs it began with are gone, and it goes on from them.
#[test]
fn a_repack_during_the_push_does_no_harm() {
    let sandbox = Sandbox::new("pack_reuse_repack");
    let work = history(&sandbox, "work", 30);
    repack(&work, &[]);
    let old = packs(&work);
    let bare = remote(&sandbox, &work, "to");
    let git = engine();
    let location = git.open(&work).unwrap();
    let done = std::cell::Cell::new(false);
    let progress = |progress: Progress| {
        if progress.phase == "Writing objects" && !done.replace(true) {
            repack(&work, &["--window=0"]);
        }
    };
    git.push_with_progress(&location, "main", Some("to"), Some(&progress), &Cancel::new(), None).unwrap();
    assert!(done.get() && packs(&work) != old);
    arrived(&work, &bare, "main");
}

/// A cancel while entries are being copied leaves the remote as it was.
#[test]
fn a_cancel_while_entries_are_copied_changes_nothing() {
    let sandbox = Sandbox::new("pack_reuse_cancel");
    let work = history(&sandbox, "work", 30);
    repack(&work, &[]);
    let bare = remote(&sandbox, &work, "to");
    let git = engine();
    let location = git.open(&work).unwrap();
    let cancel = Cancel::new();
    let progress = |progress: Progress| {
        if progress.phase == "Writing objects" && progress.completed.unwrap_or(0) > 5 {
            cancel.cancel();
        }
    };
    let error = git.push_with_progress(&location, "main", Some("to"), Some(&progress), &cancel, None).unwrap_err();
    println!("EVIDENCE|reuse: cancelled: {error:#}");
    let unsure = sgd_core::push_unsure(&error).is_some_and(|unsure| matches!(unsure.end, sgd_core::PushEnd::Cancelled));
    assert!(unsure || sgd_core::is_cancelled(&error), "{error:#}");
    assert!(run(&bare, &["for-each-ref"]).is_empty());
    push(&work, "to", "main").unwrap();
    arrived(&work, &bare, "main");
}

#[test]
fn the_same_with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
