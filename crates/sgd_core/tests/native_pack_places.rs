//! The place that a pack's index gives, for an object and for the base of a delta, is checked before it is read
//! (`third_party/libgit2-sys/README.md`, patch 43).

mod common;
#[path = "common/histories.rs"]
mod histories;

use common::{Sandbox, command, run};
use std::path::{Path, PathBuf};

const FAN_OUT: usize = 8;
const NAMES: usize = FAN_OUT + 256 * 4;

/// The index of the only pack below `folder`, writable.
fn the_index(folder: &Path) -> PathBuf {
    let packs = std::fs::read_dir(folder.join(".git/objects/pack")).unwrap();
    let index =
        packs.map(|entry| entry.unwrap().path()).find(|path| path.extension().is_some_and(|e| e == "idx")).unwrap();
    histories::make_writable(&index);
    index
}

fn number_at(bytes: &[u8], at: usize) -> usize {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

/// Where the index keeps the place of `id`.
fn place_of(index: &[u8], id: git2::Oid) -> usize {
    let (count, width) = (number_at(index, NAMES - 4), id.as_bytes().len());
    let row = (0..count).find(|row| &index[NAMES + row * width..][..width] == id.as_bytes()).unwrap();
    NAMES + count * (width + 4) + row * 4
}

/// Reads `id` (header and content) with other places for `changed` in the index: each time an error, as with Git.
fn read_with_another_place(folder: &Path, changed: git2::Oid, id: git2::Oid) {
    let index = the_index(folder);
    let good = std::fs::read(&index).unwrap();
    let pack = std::fs::metadata(index.with_extension("pack")).unwrap().len() as u32;
    let place = place_of(&good, changed);
    let places = [pack - 8, pack, pack + 4_096, pack + 0x10_0000, 0x0800_0000, 0x1000_0000, 0x1fff_f000, 0x7fff_fff0];
    for offset in places {
        let mut bytes = good.clone();
        bytes[place..place + 4].copy_from_slice(&offset.to_be_bytes());
        std::fs::write(&index, bytes).unwrap();
        let repo = git2::Repository::open(folder).unwrap();
        let odb = repo.odb().unwrap();
        assert!(odb.read_header(id).is_err(), "header, offset {offset}");
        assert!(odb.read(id).is_err(), "content, offset {offset}");
        let output = command().current_dir(folder).args(["cat-file", "-p", &id.to_string()]).output().unwrap();
        assert!(!output.status.success(), "Git, offset {offset}");
    }
    std::fs::write(&index, good).unwrap();
    let repo = git2::Repository::open(folder).unwrap();
    let odb = repo.odb().unwrap();
    assert!(odb.read_header(id).is_ok() && odb.read(id).is_ok());
}

fn id_of(folder: &Path, name: &str) -> git2::Oid {
    run(folder, &["rev-parse", name]).trim().parse().unwrap()
}

#[test]
fn the_place_of_an_object_is_checked() {
    let sandbox = Sandbox::new("place_of_an_object");
    let folder = histories::checkout(&sandbox, "one", false);
    std::fs::write(folder.join("a.txt"), "one\n").unwrap();
    run(&folder, &["add", "a.txt"]);
    run(&folder, &["commit", "--quiet", "-m", "one"]);
    run(&folder, &["repack", "--quiet", "-a", "-d"]);
    let commit = id_of(&folder, "HEAD");
    read_with_another_place(&folder, commit, commit);
}

/// A delta that names its base by id: the place of the base comes from the index, too.
#[test]
fn the_place_of_a_base_is_checked() {
    let sandbox = Sandbox::new("place_of_a_base");
    let folder = histories::checkout(&sandbox, "one", false);
    let long: String = (0..2_000).map(|line| format!("line {line} {}\n", line * 7_919 % 1_013)).collect();
    for text in [long.clone(), format!("{long}more\n")] {
        std::fs::write(folder.join("a.txt"), text).unwrap();
        run(&folder, &["add", "a.txt"]);
        run(&folder, &["commit", "--quiet", "-m", "one"]);
    }
    run(&folder, &["config", "repack.useDeltaBaseOffset", "false"]);
    run(&folder, &["repack", "--quiet", "-a", "-d", "-f"]);
    let index = the_index(&folder);
    let rows = run(&folder, &["verify-pack", "-v", index.to_str().unwrap()]);
    let delta = rows.lines().map(|row| row.split_whitespace().collect::<Vec<_>>()).find(|row| row.len() == 7).unwrap();
    read_with_another_place(&folder, delta[6].parse().unwrap(), delta[0].parse().unwrap());
}
