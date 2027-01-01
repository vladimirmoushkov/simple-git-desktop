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

/// The index leads from the name `id` to the entry of `other`.
fn mislead(pack: &Path, id: &str, other: &str) {
    let index = pack.with_extension("idx");
    let mut bytes = std::fs::read(&index).unwrap();
    let number = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let (count, digest, names) = (number(8 + 255 * 4), id.len() / 2, 8 + 256 * 4);
    let nth = |id: &str| {
        let raw: Vec<u8> = (0..digest).map(|i| u8::from_str_radix(&id[2 * i..2 * i + 2], 16).unwrap()).collect();
        (0..count).find(|i| bytes[names + i * digest..names + (i + 1) * digest] == raw[..]).unwrap()
    };
    let (one, two) = (nth(id), nth(other));
    for table in [names + count * digest, names + count * (digest + 4)] {
        for byte in 0..4 {
            bytes[table + one * 4 + byte] = bytes[table + two * 4 + byte];
        }
    }
    make_writable(&index);
    std::fs::write(index, bytes).unwrap();
}

fn files_below(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { found.extend(files_below(&path)) } else { found.push(path) }
    }
    found.sort();
    found
}

/// A file, a folder, a commit or a tag of the source is damaged: a bit is wrong, the name leads to another object of
/// its kind, or the content ends early. While the folder lists what goes, it doesn't look whether a folder's content is
/// that of its name (libgit2 patch 98). All the same a clone and a fetch end as with Git, name an object and leave nothing behind.
#[test]
fn a_clone_and_a_fetch_from_a_folder_find_what_is_damaged_there() {
    let sandbox = Sandbox::new("pack_reuse_spoilt");
    let mut wrong = Vec::new();
    let mut cases = 0;
    for is_packed in [false, true] {
        for (what, name) in [
            ("a file", "main~2:big.txt"),
            ("the tree of the tip", "main^{tree}"),
            ("the tree of a commit", "main~2^{tree}"),
            ("a folder", "main~2:folder"),
            ("the tip", "main"),
            ("a commit", "main~2"),
            ("a tag", "note"),
        ] {
            for how in ["a bit", "another object", "too short", "three bytes"] {
                if how == "three bytes" && !name.contains(':') && !name.contains('^') {
                    continue;
                }
                cases += 1;
                let case = format!("{what}, {how}, {}", if is_packed { "packed" } else { "loose" });
                let source = history(&sandbox, &format!("source{cases}"), 6);
                run(&source, &["tag", "-a", "-m", "the first", "earlier", "main~3"]);
                run(&source, &["tag", "-a", "-m", "the second", "note", "main~1"]);
                let id = run(&source, &["rev-parse", name]);
                let kind = run(&source, &["cat-file", "-t", &id]);
                let other = match (how, kind.as_str()) {
                    ("another object", "blob") => run(&source, &["rev-parse", "main:big.txt"]),
                    ("another object", "tree") => run(&source, &["rev-parse", "main~3:folder"]),
                    ("another object", "commit") => run(&source, &["rev-parse", "main~4"]),
                    ("another object", _) => run(&source, &["rev-parse", "earlier"]),
                    _ => {
                        let whole = common::command()
                            .arg("-C")
                            .arg(&source)
                            .args(["cat-file", &kind, &id])
                            .output()
                            .unwrap()
                            .stdout;
                        // (in the middle of an id, of a line or of a word; or in the mode of the first entry)
                        let part = if how == "three bytes" { &whole[..3] } else { &whole[..whole.len() - 9] };
                        let file = sandbox.path(&["part"]);
                        std::fs::write(&file, part).unwrap();
                        run(&source, &["hash-object", "-t", &kind, "-w", "--literally", file.to_str().unwrap()])
                    }
                };
                assert_ne!(id, other, "{case}");
                let objects = source.join(".git").join("objects");
                let loose = |id: &str| objects.join(&id[..2]).join(&id[2..]);
                if is_packed {
                    // (all of them are in it, what no reference leads to as well)
                    let names: Vec<String> = files_below(&objects)
                        .iter()
                        .filter_map(|file| {
                            let folder = file.parent()?.file_name()?.to_str()?;
                            (folder.len() == 2)
                                .then(|| format!("{folder}{}", file.file_name().unwrap().to_str().unwrap()))
                        })
                        .collect();
                    let into = objects.join("pack").join("pack");
                    run_input(
                        &source,
                        &names.join("\n"),
                        &["pack-objects", "-q", "--window=0", into.to_str().unwrap()],
                    );
                    run(&source, &["prune-packed"]);
                    assert!(!loose(&id).exists(), "{case}");
                    let pack = packs(&source)[0].clone();
                    if how == "a bit" { damage(&pack, &id, true) } else { mislead(&pack, &id, &other) }
                } else if how == "a bit" {
                    spoil_loose(&source, &id, false);
                } else {
                    make_writable(&loose(&id));
                    std::fs::copy(loose(&other), loose(&id)).unwrap();
                }
                let address = source.to_str().unwrap().to_string();
                let url = format!("file://{}{address}", if cfg!(windows) { "/" } else { "" });
                let theirs = sandbox.path(&[&format!("theirs{cases}")]);
                let git =
                    common::command().args(["clone", "-q", "--no-local", &address]).arg(&theirs).output().unwrap();
                if git.status.success() || theirs.exists() {
                    wrong.push(format!("{case}: Git makes a clone"));
                }
                let engine = engine();
                let mut check = |way: &str, result: anyhow::Result<()>| match result {
                    Ok(()) => wrong.push(format!("{case}, {way}: it was made")),
                    Err(error) => {
                        let said = format!("{error:#}");
                        println!("EVIDENCE|{case}, {way}: {}", said.replace(&id, "<ID>").replace(&other, "<OTHER>"));
                        // (what a reference leads to is read with the list, and the reference is named)
                        let reference = match what {
                            "the tip" => "'refs/heads/main'",
                            "a tag" => "'refs/tags/note'",
                            _ => &id,
                        };
                        if !said.contains(reference) {
                            wrong.push(format!("{case}, {way}: not named: {said}"));
                        }
                    }
                };
                for (way, address) in [("a clone of a path", &address), ("a clone", &url)] {
                    let to = sandbox.path(&[&format!("ours{cases}")]);
                    let made = engine.clone_repository_with_progress(address, &to, None, &Cancel::new(), None);
                    check(way, made.map(|_| ()));
                    assert!(!to.exists(), "{case}, {way}");
                }
                if what == "a tag" {
                    continue; // (a fetch takes the branches: `native_damaged_source.rs`)
                }
                let to = sandbox.init(&format!("fetch{cases}"));
                run(&to, &["remote", "add", "origin", &address]);
                let before = files_below(&to.join(".git").join("objects"));
                let location = engine.open(&to).unwrap();
                check("a fetch", engine.fetch_with_progress(&location, None, &Cancel::new(), None).map(|_| ()));
                assert!(run(&to, &["for-each-ref"]).is_empty(), "{case}");
                let after = files_below(&to.join(".git").join("objects"));
                if after != before {
                    wrong.push(format!("{case}: a fetch leaves {after:?}"));
                }
            }
        }
    }
    assert_eq!(cases, 50);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Of a damaged object that has a second, good copy, that one goes.
#[test]
fn a_clone_from_a_folder_takes_the_good_copy() {
    let sandbox = Sandbox::new("pack_reuse_second_copy");
    for name in ["main~2:big.txt", "main~2^{tree}", "main~2:folder", "main~2"] {
        let plain: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
        let source = history(&sandbox, &plain, 6);
        let id = run(&source, &["rev-parse", name]);
        let loose = source.join(".git").join("objects").join(&id[..2]);
        let kept = sandbox.path(&[&format!("{plain}-kept")]);
        copy_folder(&loose, &kept);
        repack(&source, &["--window=0"]); // (no other object needs this one)
        copy_folder(&kept, &loose);
        damage(&packs(&source)[0], &id, true);
        let to = sandbox.path(&[&format!("{plain}-to")]);
        let made = engine().clone_repository_with_progress(source.to_str().unwrap(), &to, None, &Cancel::new(), None);
        made.unwrap_or_else(|error| panic!("{name}: {error:#}"));
        assert_eq!(objects(&to, "main"), objects(&source, "main"), "{name}");
        run(&to, &["fsck", "--strict", "--no-dangling"]);
    }
}

/// Whoever takes a pack in parts gets few of them, however small the objects are, and gets all: a call can be a packet of its own.
/// When it wants no more, none comes.
#[test]
fn many_small_parts_go_in_few_writes() {
    let sandbox = Sandbox::new("pack_reuse_writes");
    let work = sandbox.init("work");
    let repository = git2::Repository::open(&work).unwrap();
    let odb = repository.odb().unwrap();
    let mut large = vec![0_u8; 300_000];
    let mut seed = 1_u32;
    large.fill_with(|| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 16) as u8
    });
    let mut ids: Vec<_> =
        (0..5_000).map(|i| odb.write(git2::ObjectType::Blob, format!("{i}").as_bytes()).unwrap()).collect();
    ids.insert(2_500, odb.write(git2::ObjectType::Blob, &large).unwrap());
    let builder = || {
        let mut builder = repository.packbuilder().unwrap();
        ids.iter().for_each(|id| builder.insert_object(*id, None).unwrap());
        builder
    };
    let (mut pack, mut writes) = (Vec::new(), 0);
    let begun = std::time::Instant::now();
    builder()
        .foreach(|part| {
            pack.extend_from_slice(part);
            writes += 1;
            true
        })
        .unwrap();
    // (what waits goes after a tenth of a second, too)
    let most = 2 * (pack.len() / 65_536 + 1) + begun.elapsed().as_millis() as usize / 100 + 2;
    println!("EVIDENCE|{} bytes in {writes} writes, at most {most}", pack.len());
    assert!(writes <= most, "{writes} of at most {most}");
    let file = sandbox.path(&["all.pack"]);
    std::fs::write(&file, &pack).unwrap();
    run(&work, &["index-pack", "--strict", file.to_str().unwrap()]);
    assert_eq!(entries_of(&work, &file).len(), ids.len());

    let mut writes = 0;
    let stopped = builder().foreach(|_| {
        writes += 1;
        writes < 2
    });
    assert!(stopped.is_err());
    assert_eq!(writes, 2);
}

/// `count` loose objects and more: a commit of so many files that are alike in groups.
fn many_loose(sandbox: &Sandbox, name: &str, count: usize) -> PathBuf {
    let work = sandbox.init(name);
    for file in 0..count {
        let content = text(file / 10, 60) + &format!("{file}\n") + &text(file, 40);
        // (the end of a name says what is alike)
        sandbox.write(&work, &format!("folder{}/{}-of-{}.txt", file % 7, file % 10, file / 10), &content);
    }
    sandbox.commit(&work, "many files");
    work
}

unsafe extern "C" {
    /// How many threads the packbuilder can still start (libgit2 patch 31); each one that starts takes one away.
    static mut git_packbuilder__threads_to_be_had: std::ffi::c_int;
}

/// One test at a time has threads: the number above is for the whole program. (The packs of the other tests are too small for them.)
static THREADS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A push to a new remote when so many threads can be had: the pack that arrived, and how many were started.
fn push_with_threads(sandbox: &Sandbox, work: &Path, name: &str, to_be_had: i32) -> (Vec<u8>, i32) {
    let bare = remote(sandbox, work, name);
    unsafe { git_packbuilder__threads_to_be_had = to_be_had };
    let pushed = push(work, name, "main");
    let started = to_be_had - unsafe { git_packbuilder__threads_to_be_had };
    unsafe { git_packbuilder__threads_to_be_had = i32::MAX };
    pushed.unwrap();
    arrived(work, &bare, "main");
    // (else the next push goes to the same remote)
    run(work, &["branch", "--unset-upstream", "main"]);
    (std::fs::read(&packs(&bare)[0]).unwrap(), started)
}

/// However many threads search for deltas and compress, and however few of them can be started, the pack is the same, byte for byte.
#[test]
fn threads_do_not_change_the_pack() {
    let _one = THREADS.lock().unwrap_or_else(|broken| broken.into_inner());
    let sandbox = Sandbox::new("pack_reuse_threads");
    let work = many_loose(&sandbox, "work", 2_500);
    let processors = std::thread::available_parallelism().unwrap().get() as i32;
    // (without a window there is no search: the threads compress whole objects)
    for window in ["10", "0"] {
        run(&work, &["config", "pack.window", window]);
        run(&work, &["config", "pack.threads", "1"]);
        let (alone, started) = push_with_threads(&sandbox, &work, &format!("to-{window}-1"), 1_000);
        assert_eq!(started, 0);
        let deltas =
            entries(&sandbox.path(&[&format!("to-{window}-1")])).values().filter(|entry| entry.base.is_some()).count();
        assert!(if window == "0" { deltas == 0 } else { deltas > 1_500 }, "{deltas}");
        for (threads, to_be_had) in [(2, 1_000), (7, 1_000), (8, 1_000), (0, 1_000), (4, 0), (4, 1), (4, 2)] {
            run(&work, &["config", "pack.threads", &threads.to_string()]);
            let name = format!("to-{window}-{threads}-{to_be_had}");
            let (pack, started) = push_with_threads(&sandbox, &work, &name, to_be_had);
            println!("EVIDENCE|threads: {name}: {started} started");
            assert!(pack == alone, "{name}");
            // (at least a MiB for each: 2,500 files of 3 KB have enough for 4)
            let most = if threads == 0 { processors } else { threads.min(processors) };
            assert!(started >= most.min(4).min(to_be_had), "{name}: {started}");
            assert!(started <= 2 * most, "{name}: {started}");
        }
    }
}

unsafe extern "C" {
    /// Of the last search for deltas: the bytes to compare, and the most that one piece of it had (libgit2 patch 149).
    static mut git_packbuilder__compared: isize;
    static mut git_packbuilder__compared_in_one: isize;
}

/// What has to be compared can lie close together among the objects: here the files of one new commit, beside many in a pack. One
/// thread had all of it then. The pack stays the same for any number of threads, and versions of one file stay together.
#[test]
fn what_is_compared_is_shared_among_the_threads() {
    let _one = THREADS.lock().unwrap_or_else(|broken| broken.into_inner());
    let sandbox = Sandbox::new("pack_reuse_shares");
    let work = many_loose(&sandbox, "work", 2_500);
    repack(&work, &[]);
    // (twelve files of each name: only the folder is another one)
    for file in 0..240 {
        let content = text(file / 12, 900) + &format!("{file}\n") + &text(file, 40);
        sandbox.write(&work, &format!("new{}/part-{}.txt", file % 12, file / 12), &content);
    }
    sandbox.commit(&work, "larger files");
    let four_times = |of: &str| {
        let mut packs = Vec::new();
        for (nth, threads) in [1, 2, 8, 8].into_iter().enumerate() {
            run(&work, &["config", "pack.threads", &threads.to_string()]);
            packs.push(push_with_threads(&sandbox, &work, &format!("{of}-{nth}"), 1_000).0);
        }
        assert!(packs.iter().all(|pack| *pack == packs[0]), "{of}");
        // SAFETY: two counters; nothing is pushed while they are read.
        let (all, one) = unsafe { (git_packbuilder__compared, git_packbuilder__compared_in_one) };
        println!("EVIDENCE|shares: {of}: {one} of {all} bytes to compare in one piece, a pack of {}", packs[0].len());
        (all, one, entries(&sandbox.path(&[&format!("{of}-0")])))
    };
    let (all, one, stored) = four_times("many");
    assert!(all > 3_000_000 && one < all / 4, "{one} of {all}");
    assert!(stored.values().filter(|entry| entry.base.is_some()).count() > 200);

    // two versions of a file that is like no other, and larger than all of them together
    let mut lines: Vec<String> =
        (0..700_000).map(|line: u64| format!("{:x}", line.wrapping_mul(0x9e37_79b9_7f4a_7c15))).collect();
    for version in 0..2 {
        lines[350_000] = format!("version {version}");
        sandbox.write(&work, "large.bin", &lines.join("\n"));
        sandbox.commit(&work, &format!("a large file, version {version}"));
    }
    let versions = [1, 0].map(|back| run(&work, &["rev-parse", &format!("HEAD~{back}:large.bin")]));
    let (all, one, stored) = four_times("one-large");
    let large: isize = versions.iter().map(|id| run(&work, &["cat-file", "-s", id]).parse::<isize>().unwrap()).sum();
    assert_eq!(versions.iter().filter(|id| stored[*id].base.is_some()).count(), 1, "one of them is a delta");
    assert!(one >= large && one < all - (all - large) / 2, "{one} of {all}, and the large file has {large}");
}

/// `size` bytes in lines that are like no others.
fn numbers(seed: u64, size: usize) -> Vec<String> {
    let mut state = seed;
    let mut next = |_| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        format!("{state:016x}\n")
    };
    (0..size / 17).map(&mut next).collect()
}

/// `count` files, each with another line changed than the one before it, under the names that `name` gives.
fn write_alike(sandbox: &Sandbox, work: &Path, count: usize, size: usize, name: impl Fn(usize) -> String) {
    let mut lines = numbers(1, size);
    for version in 0..count {
        let at = version * 7919 % lines.len();
        lines[at] = format!("version {version}\n");
        sandbox.write(work, &name(version), &lines.concat());
    }
}

/// The sizes of Git's packs of `HEAD`: with the files sorted by their own names, as libgit2 does it, and by their whole paths, as Git
/// does it by itself. (Both name the base of a delta in full, as libgit2 does. `git push` gives its distance and sends about 1 % less.)
fn sizes_of_git(sandbox: &Sandbox, work: &Path, threads: usize) -> [u64; 2] {
    let own_name = |line: &str| match line.split_once(' ') {
        Some((id, path)) => format!("{id} {}\n", path.rsplit('/').next().unwrap()),
        None => format!("{line}\n"),
    };
    let own_names: String = run(work, &["rev-list", "--objects", "HEAD"]).lines().map(own_name).collect();
    let lists: [(&str, &str, &[&str]); 2] = [("own", &own_names, &[]), ("whole", "HEAD\n", &["--revs"])];
    lists.map(|(kind, list, how)| {
        let to = sandbox.path(&[&format!("git-{kind}-{threads}")]);
        let name = run_input(work, list, &[&["pack-objects", "-q"], how, &[to.to_str().unwrap()]].concat());
        std::fs::metadata(sandbox.path(&[&format!("git-{kind}-{threads}-{name}.pack")])).unwrap().len()
    })
}

/// The search for deltas is cut into pieces for the threads. What is alike can lie on both sides of a cut, under any names: the pack
/// is as small as Git's all the same, whatever number of threads either has, and no chain of deltas is longer than it may be.
///
/// There are two bars. 5 % over Git's pack of the same list with the same names is for the cuts. 10 % over the pack that Git makes by
/// itself is for the order, which differs: Git sorts by the whole path.
#[test]
fn a_pack_is_no_larger_than_gits_where_files_are_alike() {
    let _one = THREADS.lock().unwrap_or_else(|broken| broken.into_inner());
    type Make = fn(&Sandbox, &Path);
    let histories: [(&str, Make); 6] = [
        ("few large files alike", |sandbox, work| {
            write_alike(sandbox, work, 25, 400_000, |nth| format!("large-{nth}.txt"));
        }),
        ("versions of a file under other names", |sandbox, work| {
            write_alike(sandbox, work, 200, 60_000, |nth| format!("large-{nth}.txt"));
        }),
        ("nothing alike", |sandbox, work| {
            for nth in 0..40 {
                sandbox.write(work, &format!("other-{nth}.txt"), &numbers(nth * 7 + 3, 100_000).concat());
            }
        }),
        ("small files alike in many folders", |sandbox, work| {
            write_alike(sandbox, work, 1_000, 3_000, |nth| format!("folder-{nth}/part.txt"));
        }),
        // The hard one for the second bar: Git's order finds more here. It does so for some hundred files up to about 1,000. With 2,000
        // ours is the smaller pack, and the row would show nothing.
        ("the same under many names", |sandbox, work| {
            write_alike(sandbox, work, 1_000, 3_000, |nth| format!("folder-{nth}/part-{}.txt", nth % 97));
        }),
        ("a large file beside small ones", |sandbox, work| {
            write_alike(sandbox, work, 500, 3_000, |nth| format!("folder-{nth}/part.txt"));
            sandbox.write(work, "large.bin", &numbers(99, 5_000_000).concat());
        }),
    ];
    let mut wrong = Vec::new();
    for (nth, (what, make)) in histories.into_iter().enumerate() {
        let sandbox = Sandbox::new(&format!("pack_reuse_alike_{nth}"));
        let work = sandbox.init("work");
        make(&sandbox, &work);
        sandbox.commit(&work, what);
        let mut first = Vec::new();
        for threads in [1, 2, 4, 8] {
            run(&work, &["config", "pack.threads", &threads.to_string()]);
            let [own_names, whole_paths] = sizes_of_git(&sandbox, &work, threads);
            let to = format!("to-{threads}");
            let (ours, _) = push_with_threads(&sandbox, &work, &to, 1_000);
            let deep = depth(&entries(&sandbox.path(&[&to])));
            let size = ours.len() as u64;
            let row = format!(
                "{what}, {threads} threads: Git {own_names} bytes by own names and {whole_paths} by whole paths, ours {size}, {deep} deep"
            );
            println!("EVIDENCE|alike: {row}");
            if threads == 1 {
                first = ours.clone();
            }
            let is_small = size <= own_names + own_names / 20 && size <= whole_paths + whole_paths / 10;
            if ours != first || !is_small || deep > 50 {
                wrong.push(row);
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// What a thread can't read ends the push with its words, and a cancel reaches all of them.
#[test]
fn threads_end_with_an_error_and_with_a_cancel() {
    let _one = THREADS.lock().unwrap_or_else(|broken| broken.into_inner());
    let sandbox = Sandbox::new("pack_reuse_threads_end");
    let work = many_loose(&sandbox, "work", 2_500);
    run(&work, &["config", "pack.threads", "4"]);
    let bare = remote(&sandbox, &work, "to");
    let git = engine();
    let location = git.open(&work).unwrap();
    // (the last one comes too late on every machine)
    for after in [1, 5, 15, 30, 60, 120, 250, 5_000] {
        let name = format!("cancel-{after}");
        let to = remote(&sandbox, &work, &name);
        let cancel = Cancel::new();
        let ended = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(after));
                cancel.cancel();
            });
            git.push_with_progress(&location, "main", Some(&name), None, &cancel, None)
        });
        println!("EVIDENCE|threads: a cancel after {after} ms: {ended:?}");
        let Err(error) = ended else {
            arrived(&work, &to, "main");
            // (else the pushes below go to the same remote, which has everything)
            run(&work, &["branch", "--unset-upstream", "main"]);
            continue;
        };
        let unsure =
            sgd_core::push_unsure(&error).is_some_and(|unsure| matches!(unsure.end, sgd_core::PushEnd::Cancelled));
        assert!(unsure || sgd_core::is_cancelled(&error), "{after}: {error:#}");
        assert!(run(&to, &["for-each-ref"]).is_empty(), "{after}");
    }
    // (without a search for deltas it is the thread that compresses which reads the object)
    for (window, file) in [("10", "folder3/3-of-70.txt"), ("0", "folder4/4-of-70.txt")] {
        run(&work, &["config", "pack.window", window]);
        let id = run(&work, &["rev-parse", &format!("HEAD:{file}")]);
        spoil_loose(&work, &id, false);
        let said = format!("{:#}", push(&work, "to", "main").unwrap_err());
        println!("EVIDENCE|threads: {said}");
        assert!(said.contains(&format!("object {id} is damaged")), "{said}");
        assert!(said.contains("The remote was not changed."), "{said}");
        assert!(run(&bare, &["for-each-ref"]).is_empty());
        spoil_loose(&work, &id, true);
        assert_eq!(run(&work, &["hash-object", "-w", file]), id);
    }
    push(&work, "to", "main").unwrap();
    arrived(&work, &bare, "main");
}

/// `pack.compression`, or `core.compression` without it, and `pack.depth`.
#[test]
fn the_settings_for_packs_are_kept() {
    let sandbox = Sandbox::new("pack_reuse_settings");
    let work = history(&sandbox, "work", 40);
    let sent = |name: &str| {
        let bare = remote(&sandbox, &work, name);
        push(&work, name, "main").unwrap();
        arrived(&work, &bare, "main");
        run(&work, &["branch", "--unset-upstream", "main"]);
        entries(&bare)
    };
    let size = |entries: &BTreeMap<String, Entry>| entries.values().map(|entry| entry.packed).sum::<usize>();
    let is_plain = |entries: &BTreeMap<String, Entry>| entries.values().all(|entry| entry.packed > entry.size);
    let usual = sent("usual");
    assert!(!is_plain(&usual));
    run(&work, &["config", "core.compression", "0"]);
    assert!(is_plain(&sent("core-0")));
    run(&work, &["config", "pack.compression", "1"]);
    let fast = sent("pack-1");
    assert!(!is_plain(&fast) && size(&fast) >= size(&usual), "{} {}", size(&fast), size(&usual));
    run(&work, &["config", "pack.depth", "1"]);
    let flat = sent("depth-1");
    assert!(flat.values().any(|entry| entry.base.is_some()));
    assert!(flat.values().filter_map(|entry| entry.base.as_ref()).all(|base| flat[base].base.is_none()));
    run(&work, &["config", "pack.depth", "-1"]);
    assert!(sent("depth-below-0").values().all(|entry| entry.base.is_none()));
    run(&work, &["config", "--unset", "pack.depth"]);
    run(&work, &["config", "pack.window", "-1"]);
    assert!(sent("window-below-0").values().all(|entry| entry.base.is_none()));
    run(&work, &["config", "pack.deltaCacheLimit", "-1"]);
    assert_eq!(sent("cache-limit-below-0").len(), usual.len());
    // (what Git refuses, too)
    let bare = remote(&sandbox, &work, "to");
    for (name, value) in [
        ("pack.compression", "12"),
        ("pack.compression", "-2"),
        ("pack.compression", "abc"),
        ("core.compression", "10"),
        ("pack.threads", "-1"),
        ("pack.threads", "abc"),
        ("pack.depth", "abc"),
        ("pack.windowMemory", "-1"),
        ("pack.windowMemory", "abc"),
        ("pack.deltaCacheSize", "-1"),
        ("pack.deltaCacheLimit", "abc"),
    ] {
        let before = std::fs::read(work.join(".git/config")).unwrap();
        run(&work, &["config", name, value]);
        let said = format!("{:#}", push(&work, "to", "main").unwrap_err());
        println!("EVIDENCE|settings: {name}={value}: {said}");
        assert!(said.to_lowercase().contains(&name.to_lowercase()), "{name}={value}: {said}");
        assert!(!said.contains("unable to access"), "{name}={value}: {said}");
        assert!(run(&bare, &["for-each-ref"]).is_empty(), "{name}={value}");
        std::fs::write(work.join(".git/config"), before).unwrap();
    }
}

/// Two large files that have nothing in common: comparing them is one piece of work, and so is compressing each. A cancel ends it
/// halfway (libgit2 patch 89). How late it may be is counted against the whole push. A busy computer can make one push slow and
/// the next one fast, or a single cancel late: then it is tried again. Without the patch every try is late.
#[test]
fn a_cancel_ends_the_work_on_a_large_object() {
    // (it starts threads, which another test counts)
    let _one = THREADS.lock().unwrap_or_else(|broken| broken.into_inner());
    let sandbox = Sandbox::new("pack_reuse_cancel_large");
    let work = sandbox.init("work");
    for file in 1..=2_u64 {
        let mut state = file;
        let lines = std::iter::repeat_with(|| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            format!("{state:016x}\n")
        });
        sandbox.write(&work, &format!("large-{file}.txt"), &lines.take(500_000).collect::<String>());
    }
    sandbox.commit(&work, "two large files");
    let ids: Vec<String> = (1..=2).map(|file| run(&work, &["rev-parse", &format!("main:large-{file}.txt")])).collect();
    let content = read_all(&work, &ids);

    let git = engine();
    // (the comparing is most of the first; the compressing, on threads of its own, most of the second)
    for (threads, compression) in [("1", "0"), ("8", "9")] {
        run(&work, &["config", "pack.compression", compression]);
        run(&work, &["config", "pack.threads", threads]);
        let whole = remote(&sandbox, &work, &format!("whole-{threads}"));
        let begun = std::time::Instant::now();
        push(&work, &format!("whole-{threads}"), "main").unwrap();
        let mut takes = begun.elapsed();
        // (the upstream decides where the next one goes)
        run(&work, &["branch", "--unset-upstream", "main"]);

        let mut to = format!("stopped-{threads}");
        let mut stopped = remote(&sandbox, &work, &to);
        let location = git.open(&work).unwrap();
        let is_over = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            // somebody else reads the same objects meanwhile: the cancel is not theirs
            let reader = scope.spawn(|| {
                let mut times = 0;
                // (it ends by itself, too, when the test fails)
                while !is_over.load(std::sync::atomic::Ordering::Relaxed) && begun.elapsed().as_secs() < 120 {
                    assert!(read_all(&work, &ids) == content);
                    times += 1;
                }
                times
            });
            for part in [15, 35, 55, 75] {
                let (mut is_heard, mut is_through) = (false, false);
                for attempt in 0..5 {
                    let (cancel, cancelled) = (Cancel::new(), std::sync::Mutex::new(None));
                    let since = std::time::Instant::now();
                    let (ended, end) = std::thread::scope(|scope| {
                        scope.spawn(|| {
                            std::thread::sleep(takes * part / 100);
                            *cancelled.lock().unwrap() = Some(std::time::Instant::now());
                            cancel.cancel();
                        });
                        let ended = git.push_with_progress(&location, "main", Some(&to), None, &cancel, None);
                        (ended, std::time::Instant::now())
                    });
                    let Err(error) = ended else {
                        // (the push that was measured was a slow one)
                        println!(
                            "EVIDENCE|{threads} threads, {part} % of {takes:?}: it arrived after {:?}",
                            end - since
                        );
                        (takes, is_through) = (takes.min(end - since), true);
                        run(&work, &["branch", "--unset-upstream", "main"]);
                        to = format!("stopped-{threads}-{part}-{attempt}");
                        stopped = remote(&sandbox, &work, &to);
                        continue;
                    };
                    let late = end.saturating_duration_since(cancelled.lock().unwrap().unwrap());
                    println!("EVIDENCE|cancel at {part} % of {takes:?}, {threads} threads: {late:?} later: {error:#}");
                    let unsure = sgd_core::push_unsure(&error).map(|unsure| &unsure.end);
                    let is_cancel = sgd_core::is_cancelled(&error) || unsure == Some(&sgd_core::PushEnd::Cancelled);
                    assert!(is_cancel, "{threads} threads, {part} %: {error:#}");
                    assert!(run(&stopped, &["for-each-ref"]).is_empty());
                    let left: Vec<_> =
                        std::fs::read_dir(stopped.join("objects/pack")).unwrap().map(|e| e.unwrap().path()).collect();
                    assert!(left.is_empty(), "{left:?}");
                    is_heard = late < takes / 4;
                    if is_heard {
                        break;
                    }
                }
                // (near its end a push can be over each time before the cancel comes)
                assert!(is_heard || (is_through && part > 35), "{threads} threads, {part} % of {takes:?}: always late");
            }
            is_over.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(reader.join().unwrap() > 0);
        });

        // the same push then sends the same pack
        push(&work, &to, "main").unwrap();
        arrived(&work, &stopped, "main");
        assert!(std::fs::read(&packs(&stopped)[0]).unwrap() == std::fs::read(&packs(&whole)[0]).unwrap());
        run(&work, &["branch", "--unset-upstream", "main"]);
    }
}

/// How long a cancel takes: `SGD_ONE_PUSH` is a repository whose `origin` is a folder, `SGD_AFTER` a list of milliseconds.
#[test]
#[ignore = "a measurement"]
fn how_long_a_cancel_takes() {
    let Ok(work) = std::env::var("SGD_ONE_PUSH") else {
        println!("nothing was asked for");
        return;
    };
    let git = engine();
    let location = git.open(Path::new(&work)).unwrap();
    for after in std::env::var("SGD_AFTER").unwrap().split(',').map(|after| after.parse().unwrap()) {
        let (cancel, cancelled) = (Cancel::new(), std::sync::Mutex::new(None));
        let ended = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(after));
                *cancelled.lock().unwrap() = Some(std::time::Instant::now());
                cancel.cancel();
            });
            let ended = git.push_with_progress(&location, "main", Some("origin"), None, &cancel, None);
            let took = cancelled.lock().unwrap().map(|at| at.elapsed());
            println!("CANCEL|after {after} ms: {} after {took:?}", if ended.is_ok() { "arrived" } else { "ended" });
            ended
        });
        assert!(ended.is_err());
    }
}

/// The work on the deltas after the last object of a push to a folder (`SGD_ONE_PUSH`, as above): how many reports come from it,
/// the longest time between two, and what follows the last one. A cancel is looked for with each report.
#[test]
#[ignore = "a measurement"]
fn how_long_the_end_of_a_push_takes() {
    let Ok(work) = std::env::var("SGD_ONE_PUSH") else {
        println!("nothing was asked for");
        return;
    };
    let git = engine();
    let location = git.open(Path::new(&work)).unwrap();
    let reports = std::cell::RefCell::new(Vec::new());
    let progress = |progress: Progress| {
        if progress.phase == "Writing objects" && progress.completed.is_some() && progress.completed == progress.total {
            reports.borrow_mut().push(std::time::Instant::now());
        }
    };
    git.push_with_progress(&location, "main", Some("origin"), Some(&progress), &Cancel::new(), None).unwrap();
    let (reports, end) = (reports.into_inner(), std::time::Instant::now());
    let longest = reports.windows(2).map(|two| two[1] - two[0]).max();
    let last = *reports.last().unwrap();
    println!(
        "END|{} reports after the last object in {:?}|longest without one {longest:?}|{:?} after the last one",
        reports.len(),
        last - reports[0],
        end - last
    );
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

/// A cancel after the last object was sent, while the receiving side works out the deltas, ends the push, too.
#[test]
fn a_cancel_while_deltas_are_resolved_changes_nothing() {
    let sandbox = Sandbox::new("pack_reuse_cancel_late");
    let work = sandbox.init("work");
    let mut lines: Vec<String> = text(1, 60_000).lines().map(String::from).collect();
    for version in 0..80 {
        lines[version * 700] = format!("changed in version {version}");
        sandbox.write(&work, "large.txt", &(lines.join("\n") + "\n"));
        sandbox.commit(&work, &format!("version {version}"));
    }
    run(&work, &["repack", "-a", "-d", "-f", "-q", "--window=3", "--depth=40"]);
    let bare = remote(&sandbox, &work, "to");
    let git = engine();
    let location = git.open(&work).unwrap();
    let cancel = Cancel::new();
    let (reports, begun) = (std::cell::RefCell::new(Vec::new()), std::time::Instant::now());
    let progress = |progress: Progress| {
        if progress.phase == "Writing objects" && progress.completed.is_some() && progress.completed == progress.total {
            // (the first one is that of the last object; each after it comes from the work on the deltas)
            reports.borrow_mut().push(begun.elapsed());
            if reports.borrow().len() == 2 {
                cancel.cancel();
            }
        }
    };
    let ended = git.push_with_progress(&location, "main", Some("to"), Some(&progress), &cancel, None);
    let (reports, all) = (reports.into_inner(), begun.elapsed());
    println!("EVIDENCE|reuse: reports after the last object at {reports:?}, ended at {all:?}");
    assert!(cancel.is_cancelled(), "no report came from the work on the deltas");
    println!("EVIDENCE|reuse: cancelled after the last object: {ended:?}");
    let error = ended.unwrap_err();
    let unsure = sgd_core::push_unsure(&error).is_some_and(|unsure| matches!(unsure.end, sgd_core::PushEnd::Cancelled));
    assert!(unsure || sgd_core::is_cancelled(&error), "{error:#}");
    assert!(run(&bare, &["for-each-ref"]).is_empty());
    push(&work, "to", "main").unwrap();
    arrived(&work, &bare, "main");
}

unsafe extern "C" {
    /// What the packs have borrowed for the bases they keep, beyond what each may have; and other limits for both (libgit2 patch 65).
    fn git_pack_cache__borrowed() -> usize;
    fn git_pack_cache__set_limits(each: usize, shared: usize);
}

/// The ids in the order in which the only pack has them.
fn in_pack_order(repository: &Path) -> Vec<String> {
    let listed = run(repository, &["verify-pack", "-v", packs(repository)[0].to_str().unwrap()]);
    let mut all: Vec<(u64, String)> = (listed.lines())
        .filter_map(|line| {
            let part: Vec<&str> = line.split_whitespace().collect();
            (part.len() >= 5 && part[0].len() == common::id_digits())
                .then(|| (part[4].parse().unwrap(), part[0].to_string()))
        })
        .collect();
    all.sort();
    all.into_iter().map(|(_, id)| id).collect()
}

/// Tags say in which order a pack is written: first what comes before the newest tagged object, then the tagged ones, then
/// the rest; and the base of a delta always comes before the delta. The ids of the tags are read once, with their list (libgit2
/// patch 73), and only for those whose object goes the name is looked up. The kinds that a list of ids alone would get wrong: a
/// symbolic tag, and a tag file that cannot be read but hides a packed tag of that name; that one marks nothing. A tag of an
/// object that doesn't go marks nothing either: an annotated tag, a tag of a tag (their own objects stay here), one that leads
/// nowhere, and a branch.
///
/// The largest commit is the base of the others here, and it is neither the newest nor a tagged one: its deltas are listed before
/// it, so it has to be moved in front. Commits of one second are listed with the older ones first.
#[test]
fn tags_decide_the_order_of_a_pack() {
    let sandbox = Sandbox::new("pack_order_of_tags");
    for (name, seconds) in [("a-second-apart", 1), ("in-one-second", 0)] {
        let work = sandbox.init(name);
        for version in 0..60 {
            // (too short for a delta; the commits are not, for their messages are long and alike)
            let message = format!("{version}\n\n{}", text(1, if version == 40 { 21 } else { 20 }));
            sandbox.write(&work, "file.txt", &format!("{version}\n"));
            run(&work, &["add", "-A"]);
            let date = format!("{} +0000", 1_700_000_000 + version * seconds);
            let dates = [("GIT_AUTHOR_DATE", date.as_str()), ("GIT_COMMITTER_DATE", date.as_str())];
            common::run_with(&dates, &work, &["commit", "-q", "-m", &message]);
        }
        run(&work, &["config", "pack.threads", "1"]);
        // without deltas and without tags the objects go as they are listed
        let plain = remote(&sandbox, &work, &format!("{name}-plain"));
        run(&work, &["config", "pack.window", "0"]);
        push(&work, &format!("{name}-plain"), "main").unwrap();
        run(&work, &["config", "--unset", "pack.window"]);
        let listed = in_pack_order(&plain);
        assert_eq!(listed.len(), 180);
        let at = |back: usize| run(&work, &["rev-parse", &format!("main~{back}")]);
        run(&work, &["tag", "packed", &at(30)]);
        run(&work, &["tag", "hidden", &at(35)]);
        run(&work, &["pack-refs", "--all"]);
        std::fs::write(work.join(".git/refs/tags/hidden"), "this is no id\n").unwrap();
        run(&work, &["tag", "loose", &at(10)]);
        run(&work, &["tag", "folders/deep/tag", &at(50)]);
        run(&work, &["branch", "side", &at(40)]);
        run(&work, &["symbolic-ref", "refs/tags/symbolic", "refs/heads/side"]);
        run(&work, &["symbolic-ref", "refs/tags/dangling", "refs/heads/not-there"]);
        run(&work, &["tag", "-a", "-m", "annotated", "annotated", &at(5)]);
        run(&work, &["tag", "-a", "-m", "a tag of a tag", "nested", "annotated"]);
        let nowhere = "1".repeat(common::id_digits());
        std::fs::write(work.join(".git/refs/tags/nowhere"), format!("{nowhere}\n")).unwrap();
        let tagged = [at(10), at(30), at(40), at(50)];

        let bare = remote(&sandbox, &work, &format!("{name}-tagged"));
        run(&work, &["branch", "--unset-upstream"]);
        push(&work, &format!("{name}-tagged"), "main").unwrap();
        arrived(&work, &bare, "main");
        let stored = entries(&bare);
        let first = listed.iter().position(|id| tagged.contains(id)).unwrap();
        let mut wanted: Vec<&String> = listed[..first].iter().collect();
        wanted.extend(listed.iter().filter(|id| tagged.contains(id)));
        for kind in ["commit", "tree", "blob"] {
            wanted.extend(listed[first..].iter().filter(|id| !tagged.contains(id) && stored[*id].kind == kind));
        }
        let mut expected: Vec<&String> = Vec::new();
        for id in &wanted {
            let mut line = vec![*id];
            while let Some(base) = &stored[line[line.len() - 1]].base {
                line.push(base);
            }
            for id in line.into_iter().rev() {
                if !expected.contains(&id) {
                    expected.push(id);
                }
            }
        }
        assert_ne!(wanted, expected, "{name}: no base had to be moved");
        assert_eq!(in_pack_order(&bare).iter().collect::<Vec<_>>(), expected, "{name}");
    }
}

/// The base of a delta stays here, so the delta has to be made anew or go whole. What lies whole in the same pack stays whole
/// then, as with Git: whoever made that pack has looked for deltas already, and doing it again is what cost time (libgit2 patch
/// 83). The other way round is tried: the object that has to be made anew becomes a delta of the one that lies whole. An object
/// that is loose, or whole in another pack, is compared both ways, as before.
#[test]
fn what_lies_whole_in_a_pack_stays_whole_beside_a_delta_made_anew() {
    let sandbox = Sandbox::new("whole_beside_remade");
    let body = |end: &str, times: usize| text(1, 400) + &end.repeat(times);
    let unlike: String = (0..300).map(|line| format!("{} other {line}\n", line * line * 31)).collect();
    let orders = [("x", "y", 40, 1), ("x", "y", 1, 40), ("y", "x", 40, 1), ("y", "x", 1, 40)];
    for (number, (delta_at, whole_at, more_there, more_here)) in orders.into_iter().enumerate() {
        for place in ["same", "other", "loose"] {
            let work = sandbox.init(&format!("{number}-{place}"));
            let versions = [
                (delta_at, body("base\n", 1)),
                (delta_at, body("made anew\n", more_there)),
                ("unlike", unlike.clone()),
                (whole_at, body("whole\n", more_here)),
            ];
            let mut streams = vec![String::new()];
            for (at, (path, text)) in versions.iter().enumerate() {
                let mut from = "";
                if at == 3 && place != "same" {
                    streams.push(String::new());
                    from = "from refs/heads/main^0\n";
                }
                *streams.last_mut().unwrap() += &format!(
                    "commit refs/heads/main\ncommitter T <t@example.com> {} +0000\ndata 1\nx\n{from}M 100644 inline {path}\ndata {}\n{text}\n",
                    1_700_000_000 + at,
                    text.len()
                );
            }
            for (at, stream) in streams.iter().enumerate() {
                let limit = if at == 1 && place == "loose" { "100" } else { "1" };
                let limit = format!("fastimport.unpackLimit={limit}");
                common::run_input(&work, stream, &["-c", &limit, "fast-import", "--quiet"]);
            }
            let there = packs(&work.join(".git"));
            assert_eq!(there.len(), if place == "other" { 2 } else { 1 }, "{number} {place}");
            run(&work, &["config", "pack.threads", "1"]);
            let id = |name: String| run(&work, &["rev-parse", &name]);
            let (base, delta) = (id(format!("main~3:{delta_at}")), id(format!("main:{delta_at}")));
            let whole = id(format!("main:{whole_at}"));
            let source: Vec<_> = there.iter().map(|pack| entries_of(&work, pack)).collect();
            assert!(source.iter().any(|pack| pack.get(&delta).is_some_and(|entry| entry.base.as_ref() == Some(&base))));
            assert!(source.iter().filter_map(|pack| pack.get(&whole)).all(|entry| entry.base.is_none()));
            assert_eq!(source.iter().filter(|pack| pack.contains_key(&whole)).count(), usize::from(place != "loose"));

            let mut stored = Vec::new();
            for by_git in [true, false] {
                let name = format!("{number}-{place}-{by_git}");
                let bare = remote(&sandbox, &work, &name);
                // (each pack is kept as it comes, so that the second one can be looked at)
                run(&bare, &["config", "receive.unpackLimit", "1"]);
                run(&work, &["push", "-q", &name, "main~3:refs/heads/main"]);
                let before = packs(&bare);
                if by_git {
                    run(&work, &["push", "-q", "--no-thin", &name, "main"]);
                } else {
                    // (only Git's receiving side reads it, and the app refuses to push without following it)
                    run(&bare, &["config", "--unset", "receive.unpackLimit"]);
                    push(&work, &name, "main").unwrap();
                    run(&work, &["branch", "--unset-upstream"]);
                }
                let new: Vec<_> = packs(&bare).into_iter().filter(|pack| !before.contains(pack)).collect();
                assert_eq!(new.len(), 1, "{name}");
                let new = entries_of(&bare, &new[0]);
                let bases: Vec<_> = new.iter().map(|(id, entry)| (id.clone(), entry.base.clone())).collect();
                assert!(new.contains_key(&delta) && new.contains_key(&whole) && !new.contains_key(&base), "{name}");
                stored.push((bases, new[&delta].base.clone(), new[&whole].base.clone()));
                run(&bare, &["fsck", "--full", "--strict"]);
            }
            assert_eq!(stored[1], stored[0], "{number} {place}: ours, and Git's");
            println!("EVIDENCE: {number} {place}: {} {}", stored[1].1.is_some(), stored[1].2.is_some());
            assert_eq!(stored[1].1.is_some(), delta_at == "x", "{number} {place}: the one made anew");
            assert_eq!(stored[1].2.is_some(), delta_at == "y" && place != "same", "{number} {place}: the whole one");
        }
    }
}

/// A tag object that goes itself (`push.followTags`) is marked by its own tag, and so is a tag of a tag; what they lead to is
/// not marked by them.
#[test]
fn a_tag_of_a_tag_counts_by_its_own_object() {
    let sandbox = Sandbox::new("pack_order_of_tag_objects");
    let work = sandbox.init("work");
    for version in 0..20 {
        sandbox.write(&work, "file.txt", &format!("{version}\n"));
        sandbox.commit(&work, &format!("version {version}"));
    }
    run(&work, &["config", "push.followTags", "true"]);
    run(&work, &["tag", "-a", "-m", "annotated", "annotated", "main~5"]);
    run(&work, &["tag", "-a", "-m", "a tag of a tag", "nested", "annotated"]);
    run(&work, &["tag", "light", "main~10"]);
    let bare = remote(&sandbox, &work, "follow");
    push(&work, "follow", "main").unwrap();
    arrived(&work, &bare, "main");
    let order = in_pack_order(&bare);
    let place = |name: &str| order.iter().position(|id| *id == run(&work, &["rev-parse", name]));
    let light = place("light").unwrap();
    let mut marked = vec![light];
    for name in ["annotated", "nested"] {
        // (whether a tag of a tag goes along is the business of push.followTags)
        marked.extend(place(name));
    }
    assert!(marked.len() > 1, "no tag object went along");
    marked.sort();
    let together: Vec<usize> = (marked[0]..marked[0] + marked.len()).collect();
    assert_eq!(marked, together, "the marked ones go one after the other: {order:?}");
    let target = place("main~5").unwrap();
    assert!(!marked.contains(&target));
}

/// Tags that are moved and deleted by another program while a pack is written: each push arrives whole. Which of them were
/// there when the order was made decides about the order only.
#[test]
fn tags_that_change_meanwhile_do_no_harm() {
    let sandbox = Sandbox::new("pack_order_changing_tags");
    let work = sandbox.init("work");
    for version in 0..30 {
        sandbox.write(&work, "file.txt", &format!("{version}\n"));
        sandbox.commit(&work, &format!("version {version}"));
    }
    let commits: Vec<String> = run(&work, &["rev-list", "main"]).lines().map(String::from).collect();
    let tags = work.join(".git/refs/tags");
    for number in 0..300 {
        std::fs::write(tags.join(format!("t{number}")), format!("{}\n", commits[number % 30])).unwrap();
    }
    run(&work, &["pack-refs", "--all"]);
    let (is_over, changes) = (std::sync::atomic::AtomicBool::new(false), std::sync::atomic::AtomicUsize::new(0));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for turn in 0.. {
                if is_over.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                let file = tags.join(format!("t{}", turn % 300));
                // (as Git writes one: beside it, then in its place; Windows may refuse either while it is read)
                let new = tags.join("new.lock");
                let moved = std::fs::write(&new, format!("{}\n", commits[turn * 7 % 30])).is_ok()
                    && std::fs::rename(&new, &file).is_ok();
                let deleted = turn % 3 == 0 && std::fs::remove_file(&file).is_ok();
                changes.fetch_add(usize::from(moved) + usize::from(deleted), std::sync::atomic::Ordering::SeqCst);
            }
        });
        // (the thread ends also when a push panics)
        let pushes = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for round in 0..20 {
                let name = format!("changing-{round}");
                let bare = remote(&sandbox, &work, &name);
                if round > 0 {
                    run(&work, &["branch", "--unset-upstream"]);
                }
                push(&work, &name, "main").unwrap();
                arrived(&work, &bare, "main");
            }
        }));
        is_over.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Err(panic) = pushes {
            std::panic::resume_unwind(panic);
        }
    });
    assert!(changes.into_inner() > 100);
}

/// Every object of `ids` read by its name, in this order.
fn read_all(repository: &Path, ids: &[String]) -> Vec<Vec<u8>> {
    let repository = git2::Repository::open(repository).unwrap();
    let odb = repository.odb().unwrap();
    ids.iter().map(|id| odb.read(common::oid(id)).unwrap().data().to_vec()).collect()
}

/// Threads that read one pack, while there is room for few bases or for none, and bases go all the time: the content is Git's.
/// What the pack borrowed for them comes back when it is closed.
#[test]
fn a_small_cache_changes_no_object() {
    // (alone in a program: the limits, and what is borrowed, are for all of it)
    if std::env::var_os("SGD_TEST_ALONE").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .env("SGD_TEST_ALONE", "1")
            .args(["--exact", "a_small_cache_changes_no_object", "--nocapture"])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
        assert!(output.status.success() && said.contains(" 1 passed"), "{said}");
        println!("{said}");
        return;
    }
    let sandbox = Sandbox::new("pack_cache");
    let work = history(&sandbox, "work", 60);
    // (with bases of more than 1 MiB, which libgit2 never kept before patch 142)
    for version in 0..3 {
        sandbox.write(&work, "large.txt", &(text(7, 40_000) + &format!("{version}\n")));
        sandbox.commit(&work, "a large one");
    }
    repack(&work, &[]);
    let ids: Vec<String> = entries(&work).into_keys().collect();
    let right: Vec<Vec<u8>> = ids
        .iter()
        .map(|id| {
            let kind = run(&work, &["cat-file", "-t", id]);
            let output = common::command().current_dir(&work).args(["cat-file", &kind, id]).output().unwrap();
            assert!(output.status.success(), "{id}");
            output.stdout
        })
        .collect();
    let all: usize = right.iter().map(Vec::len).sum();
    let largest = right.iter().map(Vec::len).max().unwrap();
    assert!(largest > 1 << 20);
    let borrowed = || unsafe { git_pack_cache__borrowed() };
    // The versions of a large file, each a delta to another, are kept as bases, so that the next one is made from its
    // neighbour and not from the start of the chain (patch 142). A pack without a share of its own borrows all it keeps.
    let set_limits = |each: usize, shared: usize| unsafe { git_pack_cache__set_limits(each, shared) };
    // (each version has the changes of those before it, so its neighbour is the best base for it)
    let deep = sandbox.init("deep");
    let content = text(7, 40_000);
    let mut lines: Vec<String> = content.lines().map(String::from).collect();
    for version in 0..24 {
        for part in 0..10 {
            lines[version * 1_500 + part * 100] = format!("changed in version {version}, part {part}");
        }
        sandbox.write(&deep, "large.txt", &(lines.join("\n") + "\n"));
        sandbox.commit(&deep, "one more");
    }
    repack(&deep, &[]);
    set_limits(0, 100 << 20);
    {
        let repository = git2::Repository::open(&deep).unwrap();
        let odb = repository.odb().unwrap();
        for id in run(&deep, &["log", "--format=%H:large.txt"]).lines() {
            let id = run(&deep, &["rev-parse", id]);
            odb.read(common::oid(id.trim())).unwrap();
        }
        assert!(borrowed() > 8 << 20, "large bases are not kept: {}", borrowed());
        assert!(borrowed() <= 16 << 20, "too much for large bases: {}", borrowed());
    }
    assert_eq!(borrowed(), 0);
    // They take no room from the small ones, also when there is none left for them.
    {
        let repository = git2::Repository::open(&work).unwrap();
        let odb = repository.odb().unwrap();
        let read = |large: bool| {
            for (id, content) in ids.iter().zip(&right).filter(|(_, content)| (content.len() > 1 << 20) == large) {
                assert!(odb.read(common::oid(id)).unwrap().data() == content.as_slice(), "{id}");
            }
        };
        read(false);
        let small = borrowed();
        assert!(small > 0);
        set_limits(0, small);
        read(true);
        assert_eq!(borrowed(), small, "a large base took the place of small ones");
        set_limits(0, 100 << 20);
        read(true);
        assert!(borrowed() > small + (1 << 20), "a large base found no room beside the small ones");
    }
    assert_eq!(borrowed(), 0);
    // (room for all, for a few, for one, for less than the largest, for none)
    for (each, shared) in [
        (0, 100 * all),
        (3 * largest, 0),
        (0, 3 * largest),
        (largest, largest),
        (largest / 2, 0),
        (0, largest / 2),
        (0, 0),
    ] {
        unsafe { git_pack_cache__set_limits(each, shared) };
        // (the pack stays open as long as this has it)
        let keeps = git2::Repository::open(&work).unwrap();
        keeps.odb().unwrap().read(common::oid(&ids[0])).unwrap();
        // one reader, so that it is the same each time: what the pack needs beyond its own share it borrows
        let alone = git2::Repository::open(&work).unwrap();
        let odb = alone.odb().unwrap();
        let mut most = 0;
        for id in &ids {
            odb.read(common::oid(id)).unwrap();
            most = most.max(borrowed());
        }
        drop(odb);
        drop(alone);
        assert!(most <= shared && (most > 0 || shared < largest), "{each} {shared}: {most}");
        std::thread::scope(|scope| {
            for thread in 0..6 {
                let (ids, right, work) = (&ids, &right, &work);
                scope.spawn(move || {
                    for turn in 0..3 {
                        let mut order: Vec<usize> = (0..ids.len()).collect();
                        order.rotate_left((thread * 31 + turn * 7) % ids.len());
                        if thread % 2 == 1 {
                            order.reverse();
                        }
                        let read = read_all(work, &order.iter().map(|at| ids[*at].clone()).collect::<Vec<_>>());
                        let differs = order.iter().zip(&read).find(|(at, read)| right[**at] != **read);
                        assert!(differs.is_none(), "{each} {shared}: {}", ids[*differs.unwrap().0]);
                    }
                });
            }
        });
        println!("EVIDENCE|cache: {each} and {shared} of {all} bytes: {} borrowed, at most {most} by one", borrowed());
        // The threads have ended, so this is what the pack has now. Which bases stay depends on who read last: a pack with
        // a share of its own can have come down to it again, and then it owes nothing.
        assert!(borrowed() <= shared, "{each} {shared}: {}", borrowed());
        assert!(borrowed() > 0 || each > 0 || shared < largest, "{each} {shared}");
        drop(keeps);
        assert_eq!(borrowed(), 0, "{each} {shared}");
    }
}

/// What comes of the list for a pack: the ids, or the kind of libgit2's error and its words.
type Listed = Result<Vec<String>, String>;

/// The objects of the pack for `tips` without what `there` has.
fn listed(work: &Path, tips: &[&str], there: &[&str]) -> Listed {
    let make = || -> Result<Vec<u8>, git2::Error> {
        let repository = git2::Repository::open(work)?;
        let mut walk = repository.revwalk()?;
        for tip in tips {
            walk.push(common::oid(&run(work, &["rev-parse", tip])))?;
        }
        for hidden in there {
            walk.hide(common::oid(&run(work, &["rev-parse", hidden])))?;
        }
        let mut builder = repository.packbuilder()?;
        builder.insert_walk(&mut walk)?;
        let mut pack = Vec::new();
        builder.foreach(|part| {
            pack.extend_from_slice(part);
            true
        })?;
        Ok(pack)
    };
    let pack = make().map_err(|error| format!("{:?}: {}", error.code(), error.message()))?;
    let file = work.join(".git").join("listed.pack");
    std::fs::write(&file, pack).unwrap();
    // (what is in the pack is looked at in a repository of its own: this one can have damaged objects)
    let apart = work.join(".git").join("apart.git");
    if !apart.exists() {
        run(work, &["init", "-q", "--bare", apart.to_str().unwrap()]);
    }
    run(&apart, &["index-pack", file.to_str().unwrap()]);
    Ok(entries_of(&apart, &file).into_keys().collect())
}

/// The same, by Git.
fn listed_by_git(work: &Path, tips: &[&str], there: &[&str]) -> Vec<String> {
    let there: Vec<String> = there.iter().map(|name| format!("^{name}")).collect();
    let arguments: Vec<&str> = ["--no-replace-objects", "rev-list", "--objects"]
        .into_iter()
        .chain(tips.iter().copied())
        .chain(there.iter().map(String::as_str))
        .collect();
    let mut ids: Vec<String> =
        run(work, &arguments).lines().map(|line| line.split(' ').next().unwrap().to_string()).collect();
    ids.sort();
    ids
}

/// The shapes that have been looked at, by name: a case that is lost would else not be noticed.
#[derive(Default)]
struct Shapes(Vec<String>);

impl Shapes {
    fn is(&mut self, name: &str, work: &Path, tips: &[&str], there: &[&str], right: &[String]) {
        let ids = listed(work, tips, there).unwrap_or_else(|said| panic!("{name}: {said}"));
        assert_eq!(ids, right, "{name}");
        self.0.push(name.into());
    }

    fn as_git(&mut self, name: &str, work: &Path, tips: &[&str], there: &[&str]) {
        self.is(name, work, tips, there, &listed_by_git(work, tips, there));
    }

    /// Refused; libgit2's words have `words` in them.
    fn fails(&mut self, name: &str, work: &Path, tips: &[&str], there: &[&str], words: &[&str]) {
        let said = listed(work, tips, there).expect_err(name);
        assert!(words.iter().all(|word| said.contains(word)), "{name}: {said}");
        self.0.push(name.into());
    }
}

/// Files that change seldom and often, in folders that are the same in many commits and in two places.
fn folders(sandbox: &Sandbox, name: &str, versions: usize) -> PathBuf {
    let work = sandbox.init(name);
    for version in 0..versions {
        sandbox.write(&work, "big.txt", &text(version, 300));
        for folder in ["one", "two/deep"] {
            sandbox.write(&work, &format!("{folder}/same.txt"), &format!("same {}\n", version / 5));
            sandbox.write(&work, &format!("{folder}/n{}.txt", version % 7), &format!("file {}\n", version % 4));
        }
        sandbox.write(&work, &format!("own/{version}.txt"), &text(version, 20));
        sandbox.commit(&work, &format!("version {version}"));
    }
    work
}

/// What goes into a pack, for many shapes of repositories: a tree is read once, when it first comes by, and what comes again is
/// passed over. That must leave nothing out and refuse nothing new, and what was refused stays refused (libgit2 patch 66). With
/// `the_same_with_sha256_names` these are the 142 cases of README.md.
#[test]
fn trees_that_come_again_hide_nothing() {
    let sandbox = Sandbox::new("pack_listing");
    let mut shapes = Shapes::default();
    let id = |work: &Path, name: &str| run(work, &["rev-parse", name]);

    for how in ["loose", "packed", "loose and packed"] {
        let work = folders(&sandbox, &how.replace(' ', "-"), 25);
        match how {
            "loose" => {}
            "packed" => _ = run(&work, &["repack", "-a", "-d", "-q"]),
            _ => _ = run(&work, &["repack", "-a", "-q"]),
        }
        for (what, there) in
            [("all", None), ("some", Some("main~10")), ("one", Some("main~1")), ("nothing", Some("main"))]
        {
            shapes.as_git(&format!("{how}, {what}"), &work, &["main"], there.as_slice());
        }
    }

    let work = folders(&sandbox, "merge", 25);
    run(&work, &["repack", "-a", "-d", "-q"]);
    run(&work, &["checkout", "-q", "-b", "side", "main~5"]);
    sandbox.write(&work, "side.txt", "side\n");
    sandbox.commit(&work, "side");
    run(&work, &["checkout", "-q", "main"]);
    run(&work, &["merge", "-q", "side", "-m", "merged"]);
    shapes.as_git("a merge, one side is there", &work, &["main"], &["side"]);
    shapes.as_git("a merge, the other side is there", &work, &["main"], &["main~1"]);
    shapes.as_git("two tips", &work, &["main~1", "side"], &["main~8"]);

    let shallow = sandbox.path(&["shallow"]);
    let (from, to) = (work.to_str().unwrap(), shallow.to_str().unwrap());
    run(&sandbox.root, &["clone", "-q", "--no-local", "--depth", "5", from, to]);
    shapes.as_git("a shallow repository", &shallow, &["HEAD"], &[]);
    sandbox.write(&shallow, "new.txt", "new\n");
    sandbox.commit(&shallow, "new");
    shapes.as_git("a shallow repository, a new commit", &shallow, &["HEAD"], &["HEAD~1"]);

    let work = folders(&sandbox, "replaced", 6);
    for (what, by) in [("main~2", "main~4"), ("main:big.txt", "main~3:big.txt"), ("main:one", "main:two/deep")] {
        // (two of them can be the same tree)
        if id(&work, what) != id(&work, by) {
            run(&work, &["replace", &id(&work, what), &id(&work, by)]);
        }
    }
    shapes.as_git("replaced objects go as they are", &work, &["main"], &[]);

    let work = folders(&sandbox, "grafts", 8);
    let graft = format!("{} {}\n", id(&work, "main~2"), id(&work, "main~5"));
    std::fs::write(work.join(".git/info/grafts"), graft).unwrap();
    shapes.as_git("grafts", &work, &["main"], &[]);

    // An object that is missing, damaged or another one. What is only in the commits that are there is not needed.
    let work = folders(&sandbox, "bad", 9);
    let (tree, blob) = (id(&work, "main^{tree}"), id(&work, "main:own/1.txt"));
    let without = listed_by_git(&work, &["main"], &["main~3"]);
    let file_of = |id: &str| work.join(".git/objects").join(&id[..2]).join(&id[2..]);
    for (what, name) in [
        ("the tree of the tip", "main^{tree}"),
        ("a folder", "main:own"),
        ("a folder of many commits", "main:one"),
        ("a folder in what is there", "main~4:own"),
        ("a file", "main~2:big.txt"),
        ("a commit", "main~3"),
    ] {
        let bad = id(&work, name);
        let right = std::fs::read(file_of(&bad)).unwrap();
        make_writable(&file_of(&bad));
        for how in ["missing", "damaged", "another object"] {
            let words: &[&str] = match how {
                "missing" => {
                    std::fs::remove_file(file_of(&bad)).unwrap();
                    &["not found", &bad]
                }
                "damaged" => {
                    let mut bytes = right.clone();
                    let middle = bytes.len() / 2;
                    bytes[middle] ^= 0x55;
                    std::fs::write(file_of(&bad), bytes).unwrap();
                    if what == "a file" { &[&bad, "is damaged"] } else { &[] }
                }
                _ => {
                    std::fs::copy(file_of(if what == "a file" { &tree } else { &blob }), file_of(&bad)).unwrap();
                    make_writable(&file_of(&bad));
                    &[&bad]
                }
            };
            shapes.fails(&format!("{what} is {how}, all"), &work, &["main"], &[], words);
            let name = format!("{what} is {how}, some");
            if what == "a folder in what is there" {
                shapes.is(&name, &work, &["main"], &["main~3"], &without);
            } else {
                shapes.fails(&name, &work, &["main"], &["main~3"], words);
            }
            std::fs::write(file_of(&bad), &right).unwrap();
        }
    }

    // Trees made by hand. (Git's own mktree refuses some of them.)
    let work = folders(&sandbox, "by-hand", 4);
    let (folder, file, main) = (id(&work, "main:one"), id(&work, "main:big.txt"), id(&work, "main"));
    let commit = |entries: &[(&str, &str, &str)]| {
        let mut tree = Vec::new();
        for (mode, name, id) in entries {
            tree.extend_from_slice(format!("{mode} {name}\0").as_bytes());
            tree.extend((0..id.len()).step_by(2).map(|at| u8::from_str_radix(&id[at..at + 2], 16).unwrap()));
        }
        let file = sandbox.path(&["tree"]);
        std::fs::write(&file, tree).unwrap();
        let tree = run(&work, &["hash-object", "-t", "tree", "-w", "--literally", file.to_str().unwrap()]);
        run(&work, &["commit-tree", &tree, "-p", "main", "-m", "made by hand"])
    };
    let twice =
        commit(&[("100755", "a", &file), ("100644", "b", &file), ("40000", "c", &folder), ("40000", "d", &folder)]);
    shapes.as_git("a tree and a file under two names", &work, &[&twice], &[]);
    let gone = "1".repeat(main.len());
    let links = commit(&[("120000", "a", &file), ("160000", "b", &main), ("160000", "c", &gone)]);
    shapes.as_git("submodules and a link", &work, &[&links], &[]);

    let all = listed_by_git(&work, &["main"], &[]);
    let (tree, blob) = ("40000", "100644");
    let words = ["NotFound: ", "requested type does not match"];
    for (what, entries) in [
        ("a tree named as a file", vec![(blob, "a", folder.as_str())]),
        ("a tree named as a file, then as a tree", vec![(blob, "a", &folder), (tree, "b", &folder)]),
        ("a tree named as a tree, then as a file", vec![(tree, "a", &folder), (blob, "b", &folder)]),
    ] {
        let tip = commit(&entries);
        let mut new = vec![id(&work, &format!("{tip}^{{tree}}")), tip.clone()];
        new.sort();
        shapes.is(&format!("{what}, the rest is there"), &work, &[&tip], &["main"], &new);
        new.extend(all.iter().cloned());
        new.sort();
        shapes.is(what, &work, &[&tip], &[], &new);
    }
    for (what, entries, words) in [
        ("a file named as a tree", vec![(tree, "a", file.as_str())], words),
        ("a file named as a file, then as a tree", vec![(blob, "a", &file), (tree, "b", &file)], words),
        ("a commit named as a tree", vec![(tree, "a", &main)], words),
        (
            "two entries of one name",
            vec![(blob, "a", &file), (blob, "a", &file)],
            ["GenericError: ", "duplicate entries"],
        ),
    ] {
        let tip = commit(&entries);
        shapes.fails(what, &work, &[&tip], &[], &words);
        shapes.fails(&format!("{what}, the rest is there"), &work, &[&tip], &["main"], &words);
    }

    // (These four, with both kinds of ids, an earlier version of the patch got wrong: it refused the first two, and the error of
    // the others was of another kind.)
    for name in [
        "a tree named as a file",
        "a tree named as a file, then as a tree",
        "two entries of one name",
        "two entries of one name, the rest is there",
    ] {
        assert!(shapes.0.iter().any(|shape| shape == name), "{name}");
    }
    assert_eq!(shapes.0.len(), 71, "{:#?}", shapes.0);
}

/// What a push leaves out must be there. Histories of random changes, with files and folders that are moved and copied, commits that
/// are undone and branches that are merged, are pushed every few steps to a folder, which has all of it afterwards. What goes is
/// looked for by path first, and a moved file in a limited number of folders (libgit2 patch 92), so it can be more than needed.
#[test]
fn what_is_left_out_is_there() {
    let sandbox = Sandbox::new("pack_reuse_histories");
    let (mut sent, mut needed, mut pushes) = (0, 0, 0);
    for seed in 1..=8_u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut any = move |of: usize| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize % of
        };
        let work = sandbox.init(&format!("work-{seed}"));
        let bare = remote(&sandbox, &work, &format!("to-{seed}"));
        // many folders, so that not all of them are read
        for folder in 0..60 {
            for file in 0..2 {
                let name = format!("{}/{folder}/{file}.txt", folder % 7);
                sandbox.write(&work, &name, &format!("{folder} {file}\n").repeat(9));
            }
        }
        sandbox.commit(&work, "the first");
        let mut branches = vec!["main".to_string()];
        for step in 0..24 {
            let files: Vec<String> = run(&work, &["ls-files"]).lines().map(String::from).collect();
            let folder_of = |file: &str| file.rsplit_once('/').map_or(String::new(), |(folder, _)| folder.to_string());
            let (file, other) = (&files[any(files.len())], &files[any(files.len())]);
            let to = match any(3) {
                0 => format!("{}/new-{step}", folder_of(other)),
                1 => format!("{}/new-{step}", any(7)),
                _ => format!("new-{step}/deep/{}", any(3)),
            };
            let to = to.trim_start_matches('/');
            // (a folder doesn't go into itself)
            let folder = folder_of(file);
            let can_go = !folder.is_empty() && !to.starts_with(&format!("{folder}/"));
            let mut is_commit = true;
            match any(9) {
                0 => _ = sandbox.write(&work, file, &format!("changed in {step}\n").repeat(9)),
                1 => _ = sandbox.write(&work, to, &format!("written in {step}\n").repeat(9)),
                2 => _ = std::fs::copy(work.join(other), work.join(file)).unwrap(),
                3 => {
                    std::fs::create_dir_all(work.join(to).parent().unwrap()).unwrap();
                    run(&work, &["mv", file, to]);
                }
                4 if can_go => copy_folder(&work.join(folder_of(file)), &work.join(to)),
                5 if can_go => {
                    std::fs::create_dir_all(work.join(to).parent().unwrap()).unwrap();
                    run(&work, &["mv", &folder_of(file), to]);
                }
                6 => {
                    // back to the files of an older commit
                    let count: usize = run(&work, &["rev-list", "--count", "HEAD"]).parse().unwrap();
                    run(&work, &["rm", "-r", "-q", "--cached", "."]);
                    run(&work, &["read-tree", "-u", "--reset", &format!("HEAD~{}", any(count.min(4)))]);
                }
                7 => {
                    let name = format!("side-{step}");
                    let first: Vec<String> =
                        run(&work, &["rev-list", "--first-parent", "HEAD"]).lines().map(String::from).collect();
                    run(&work, &["checkout", "-q", "-b", &name, &first[any(first.len().min(6))]]);
                    branches.push(name);
                    is_commit = false;
                }
                _ => {
                    let side = &branches[any(branches.len())];
                    let strategy = if any(2) == 0 { "ours" } else { "theirs" };
                    let mut merge = common::command();
                    merge.current_dir(&work).args(["merge", "-q", "-X", strategy, "-m", "merged", side]);
                    if !merge.output().unwrap().status.success() {
                        run(&work, &["merge", "--abort"]);
                    }
                    is_commit = false;
                }
            }
            if is_commit {
                sandbox.commit(&work, &format!("step {step}"));
            }
            if any(3) == 0 {
                let branch = run(&work, &["branch", "--show-current"]);
                let before = run(&bare, &["for-each-ref", "--format=^%(objectname)"]);
                let had = packs(&bare);
                let tip = run(&work, &["rev-parse", "HEAD"]);
                push(&work, &format!("to-{seed}"), &branch).unwrap();
                arrived(&work, &bare, &branch);
                for pack in packs(&bare).iter().filter(|pack| !had.contains(pack)) {
                    sent += entries_of(&bare, pack).len();
                }
                let asked = format!("{tip}\n{before}\n");
                needed += run_input(&work, &asked, &["rev-list", "--objects", "--stdin"]).lines().count();
                pushes += 1;
            }
        }
    }
    println!("EVIDENCE|histories: {pushes} pushes sent {sent} objects, of which Git's listing names {needed}");
    assert!(pushes > 30, "{pushes}");
}

#[test]
fn the_same_with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
