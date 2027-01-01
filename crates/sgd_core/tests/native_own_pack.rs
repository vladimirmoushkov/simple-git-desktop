//! A push into a folder writes a pack, and the same call takes it in there. The number at its end is made twice, by the writer and
//! over what has arrived, both times with the system's SHA-1 or SHA-256 (`third_party/libgit2-sys/README.md`, patch 153). Git has to
//! find the pack whole, and a pack that is changed on its way gets no name.

mod common;

use common::{Sandbox, run};
use std::ffi::{CString, c_char, c_int, c_uint, c_void};
use std::path::{Path, PathBuf};

const FORMATS: [&str; 2] = ["sha1", "sha256"];

fn repo(sandbox: &Sandbox, format: &str, name: &str, bare: bool) -> PathBuf {
    let repo = sandbox.path(&[&format!("{format}-{name}")]);
    std::fs::create_dir_all(&repo).unwrap();
    let format = format!("--object-format={format}");
    let mut words = vec!["init", "-q", "-b", "main", &format];
    words.extend(bare.then_some("--bare"));
    run(&repo, &words);
    repo
}

/// So many bytes that don't get smaller.
fn noise(size: usize, mut seed: u64) -> Vec<u8> {
    let mut next = || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 40) as u8
    };
    (0..size).map(|_| next()).collect()
}

/// Small files in some folders, versions of one that differ in a line, and a file that needs several pieces.
fn fill(sandbox: &Sandbox, repo: &Path, versions: usize) {
    let long = |version: usize| {
        let line =
            |number: usize| format!("line {number} {}\n", if number == version * 7 { "changed" } else { "same" });
        (0..400).map(line).collect::<String>()
    };
    for version in 0..versions {
        sandbox.write(repo, "long.txt", &long(version));
        sandbox.write(repo, &format!("d{}/{version}.txt", version % 3), &format!("file {version}\n"));
        if version == 0 {
            sandbox.write_bytes(repo, "large.bin", &noise(3_000_000, 7));
        }
        sandbox.commit(repo, &format!("version {version}"));
    }
}

fn packs(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).unwrap().flatten().map(|entry| entry.path());
    entries.filter(|path| path.extension().is_some_and(|end| end == "pack")).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn git_finds_what_was_pushed_to_a_folder_whole() {
    let sandbox = Sandbox::new("own_pack");
    for format in FORMATS {
        let (work, to) = (repo(&sandbox, format, "work", false), repo(&sandbox, format, "to.git", true));
        run(&work, &["remote", "add", "origin", to.to_str().unwrap()]);
        // (the first pack, and one that comes to it)
        for versions in [6, 3] {
            fill(&sandbox, &work, versions);
            let git = common::native([]);
            git.push(&git.open(&work).unwrap(), "main", Some("origin"), None).unwrap();
            assert_eq!(run(&to, &["rev-parse", "main"]), run(&work, &["rev-parse", "main"]), "{format}");
            run(&to, &["fsck", "--strict"]);
        }
        let packs = packs(&to.join("objects").join("pack"));
        assert_eq!(packs.len(), 2, "{format}: {packs:?}");
        for pack in packs {
            run(&to, &["verify-pack", pack.to_str().unwrap()]);
            // (its name is the number at its end, and Git's index of it is the one that was written)
            let bytes = std::fs::read(&pack).unwrap();
            let number = hex(&bytes[bytes.len() - if format == "sha1" { 20 } else { 32 }..]);
            assert_eq!(pack.file_stem().unwrap().to_str().unwrap(), format!("pack-{number}"));
            let index = sandbox.path(&[&format!("{format}-gits.idx")]);
            run(&to, &["index-pack", "--strict", "-o", index.to_str().unwrap(), pack.to_str().unwrap()]);
            assert_eq!(std::fs::read(&index).unwrap(), std::fs::read(pack.with_extension("idx")).unwrap(), "{format}");
        }
    }
}

type Indexer = *mut c_void;

unsafe extern "C" {
    fn git_indexer_options_init(options: *mut [u32; 32], version: c_uint) -> c_int;
    fn git_indexer_new(out: *mut Indexer, folder: *const c_char, options: *mut [u32; 32]) -> c_int;
    fn git_indexer__set_own_pack(indexer: Indexer) -> c_int;
    fn git_indexer_append(indexer: Indexer, data: *const c_void, size: usize, stats: *mut [usize; 8]) -> c_int;
    fn git_indexer_commit(indexer: Indexer, stats: *mut [usize; 8]) -> c_int;
    fn git_indexer_free(indexer: Indexer);
}

fn said(code: c_int) -> Result<(), String> {
    if code >= 0 {
        return Ok(());
    }
    Err(git2::Error::last_error(code).message().to_string())
}

/// What a push into a folder does with the bytes of its pack; `late`: it says that the pack is its own only after the first piece.
fn take_in(folder: &Path, format: &str, bytes: &[u8], late: bool) -> Result<(), String> {
    let place = CString::new(folder.to_str().unwrap()).unwrap();
    let (mut indexer, mut options, mut stats) = (std::ptr::null_mut(), [0_u32; 32], [0_usize; 8]);
    unsafe {
        said(git_indexer_options_init(&raw mut options, 1))?;
        // (version, mode, kind of ids)
        options[2] = if format == "sha1" { 1 } else { 2 };
        said(git_indexer_new(&raw mut indexer, place.as_ptr(), &raw mut options))?;
        let mut done = if late { Ok(()) } else { said(git_indexer__set_own_pack(indexer)) };
        for piece in bytes.chunks(1000) {
            done = done
                .and_then(|()| said(git_indexer_append(indexer, piece.as_ptr().cast(), piece.len(), &raw mut stats)));
            if late {
                done = done.and_then(|()| said(git_indexer__set_own_pack(indexer)));
            }
        }
        done = done.and_then(|()| said(git_indexer_commit(indexer, &raw mut stats)));
        git_indexer_free(indexer);
        done
    }
}

#[test]
fn a_pack_that_is_changed_on_its_way_gets_no_name() {
    let sandbox = Sandbox::new("own_pack_changed");
    for format in FORMATS {
        let work = repo(&sandbox, format, "work", false);
        fill(&sandbox, &work, 5);
        let repository = git2::Repository::open(&work).unwrap();
        let mut builder = repository.packbuilder().unwrap();
        let mut walk = repository.revwalk().unwrap();
        walk.push_head().unwrap();
        builder.insert_walk(&mut walk).unwrap();
        let mut bytes = git2::Buf::new();
        builder.write_buf(&mut bytes).unwrap();
        let good = bytes.to_vec();

        // The first object's size has 4 bits in its first byte and 7 in each that follows. Then its zlib stream begins, whose second
        // byte only tells how much work was done: another one gives the same object.
        let begins = 12 + good[12..].iter().position(|byte| byte & 0x80 == 0).unwrap() + 1;
        assert_eq!(good[begins], 0x78, "{format}: a zlib stream");
        let other_level = if good[begins + 1] == 0x9c { 0x01 } else { 0x9c };
        let end = good.len() - 1;
        let number = good.len() - if format == "sha1" { 20 } else { 32 };
        let changes = [
            ("nothing", None),
            ("what no object shows", Some((begins + 1, other_level))),
            ("the number's first byte", Some((number, !good[number]))),
            ("its last byte", Some((end, !good[end]))),
            ("the middle", Some((good.len() / 2, !good[good.len() / 2]))),
        ];
        for (number, (what, change)) in changes.into_iter().enumerate() {
            let folder = sandbox.path(&[&format!("{format}-{number}")]);
            std::fs::create_dir_all(&folder).unwrap();
            let mut bytes = good.clone();
            if let Some((at, byte)) = change {
                bytes[at] = byte;
            }
            let taken = take_in(&folder, format, &bytes, false);
            println!("EVIDENCE|a pack that is changed on its way|{format}, {what}|{taken:?}");
            assert_eq!(taken.is_ok(), change.is_none(), "{format}, {what}: {taken:?}");
            if change.is_some() && what != "the middle" {
                assert_eq!(taken.unwrap_err(), "packfile trailer mismatch", "{format}, {what}");
            }
            let left = std::fs::read_dir(&folder).unwrap().count();
            assert_eq!(
                (packs(&folder).len(), left),
                if change.is_none() { (1, 2) } else { (0, 0) },
                "{format}, {what}"
            );
        }

        // it can't be said when something has come already: the number would be that of a part
        let folder = sandbox.path(&[&format!("{format}-late")]);
        std::fs::create_dir_all(&folder).unwrap();
        let taken = take_in(&folder, format, &good, true).unwrap_err();
        assert!(taken.contains("already"), "{format}: {taken}");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0, "{format}");
    }
}
