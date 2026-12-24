//! Storing a pack that arrives, beside `git index-pack --stdin --fix-thin`: good packs, thin ones, broken ones and ones cut
//! short, into a repository that has nothing, a part or the same already. What both leave in `objects/pack` is compared, and
//! what they say. The packs are made here, byte by byte. The table behind
//! `artifacts/nogit/design/indexer-behaviour.md`: `SGD_TABLE=1 cargo test -p sgd_core --test native_indexer -- --nocapture`.

#[path = "common/mod.rs"]
mod common;

use common::{Sandbox, command, run};
use flate2::{Compression, write::ZlibEncoder};
use git2::{ObjectType, Oid, Repository};
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const COMMIT: u8 = 1;
const TREE: u8 = 2;
const BLOB: u8 = 3;
const TAG: u8 = 4;

fn deflated(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

/// The type and the size, as they stand before an object.
fn head(kind: u8, size: usize) -> Vec<u8> {
    let mut byte = (kind << 4) | (size & 15) as u8;
    let mut rest = size >> 4;
    let mut out = Vec::new();
    while rest > 0 {
        out.push(byte | 0x80);
        byte = (rest & 0x7f) as u8;
        rest >>= 7;
    }
    out.push(byte);
    out
}

fn whole(kind: u8, data: &[u8]) -> Vec<u8> {
    [head(kind, data.len()), deflated(data)].concat()
}

/// A change against the object that begins `back` bytes before this one.
fn against_offset(back: usize, change: &[u8]) -> Vec<u8> {
    let mut distance = vec![(back & 0x7f) as u8];
    let mut rest = back >> 7;
    while rest > 0 {
        rest -= 1;
        distance.insert(0, 0x80 | (rest & 0x7f) as u8);
        rest >>= 7;
    }
    [head(6, change.len()), distance, deflated(change)].concat()
}

fn against_name(base: Oid, change: &[u8]) -> Vec<u8> {
    [head(7, change.len()), base.as_bytes().to_vec(), deflated(change)].concat()
}

fn number(mut value: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while value > 0x7f {
        out.push(0x80 | (value & 0x7f) as u8);
        value >>= 7;
    }
    out.push(value as u8);
    out
}

/// A change that takes the whole base and adds `more` (fewer than 128 bytes).
fn adds(base: &[u8], more: &[u8]) -> Vec<u8> {
    let size = base.len() as u32;
    let mut out = [number(base.len()), number(base.len() + more.len())].concat();
    if size > 0 {
        out.extend([0x80 | 0x10 | 0x20, size as u8, (size >> 8) as u8]);
    }
    if !more.is_empty() {
        out.push(more.len() as u8);
        out.extend(more);
    }
    out
}

fn sealed(mut bytes: Vec<u8>) -> Vec<u8> {
    let sum = Sha1::digest(&bytes);
    bytes.extend(sum.as_slice());
    bytes
}

fn pack_of(version: u32, count: u32, objects: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = b"PACK".to_vec();
    bytes.extend(version.to_be_bytes());
    bytes.extend(count.to_be_bytes());
    objects.iter().for_each(|object| bytes.extend(object));
    sealed(bytes)
}

fn pack(objects: &[Vec<u8>]) -> Vec<u8> {
    pack_of(2, objects.len() as u32, objects)
}

fn id(kind: ObjectType, data: &[u8]) -> Oid {
    Oid::hash_object(kind, data).unwrap()
}

/// What is there before the pack comes.
type Before = Box<dyn Fn(&Path)>;

struct Case {
    id: &'static str,
    what: &'static str,
    pack: Vec<u8>,
    before: Before,
}

const TEXT: &[u8] = b"the first line of a text that is long enough\nand the second line of the same text\n";

fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    let nothing = || -> Before { Box::new(|_| ()) };
    let mut add = |id, what, pack, before| cases.push(Case { id, what, pack, before });
    let blob = id(ObjectType::Blob, TEXT);
    let longer = [TEXT, b"more\n"].concat();
    let longest = [longer.as_slice(), b"and more\n"].concat();
    let whole_blob = whole(BLOB, TEXT);
    let tree_data = [b"100644 f\0".as_slice(), blob.as_bytes()].concat();
    let tree = id(ObjectType::Tree, &tree_data);
    let commit_data =
        format!("tree {tree}\nauthor T <t@example.com> 1 +0000\ncommitter T <t@example.com> 1 +0000\n\nm\n")
            .into_bytes();
    let commit = id(ObjectType::Commit, &commit_data);
    let tag_data = format!("object {commit}\ntype commit\ntag v\ntagger T <t@example.com> 1 +0000\n\nm\n").into_bytes();
    let four = vec![whole(COMMIT, &commit_data), whole(TREE, &tree_data), whole_blob.clone(), whole(TAG, &tag_data)];
    let stores_text: fn(&Path) = |repo| {
        Repository::open(repo).unwrap().blob(TEXT).unwrap();
    };

    // good ones
    add("g01", "no object at all", pack(&[]), nothing());
    add("g02", "a commit, a tree, a blob and a tag", pack(&four), nothing());
    add("g03", "an empty blob", pack(&[whole(BLOB, b"")]), nothing());
    let by_offset = against_offset(whole_blob.len(), &adds(TEXT, b"more\n"));
    add("g04", "a change against an earlier place", pack(&[whole_blob.clone(), by_offset.clone()]), nothing());
    let by_name = against_name(blob, &adds(TEXT, b"more\n"));
    add("g05", "a change against a name that came before", pack(&[whole_blob.clone(), by_name.clone()]), nothing());
    add("g06", "a change against a name that comes later", pack(&[by_name.clone(), whole_blob.clone()]), nothing());
    let second = against_name(id(ObjectType::Blob, &longer), &adds(&longer, b"and more\n"));
    add(
        "g07",
        "a chain of names, the last one first",
        pack(&[second.clone(), by_name.clone(), whole_blob.clone()]),
        nothing(),
    );
    add("g08", "an object the repository has", pack(&four), Box::new(stores_text));
    add("g09", "version 3", pack_of(3, 1, std::slice::from_ref(&whole_blob)), nothing());
    add("g10", "a tree whose blob is nowhere", pack(&[whole(TREE, &tree_data)]), nothing());
    add("g11", "a commit that is no commit", pack(&[whole(COMMIT, b"nonsense")]), nothing());

    // thin ones
    add("t01", "thin, the base is there", pack(std::slice::from_ref(&by_name)), Box::new(stores_text));
    add("t02", "thin, the base is nowhere", pack(std::slice::from_ref(&by_name)), nothing());
    add(
        "t03",
        "thin, two changes on one base",
        pack(&[by_name.clone(), against_name(blob, &adds(TEXT, b"other\n"))]),
        Box::new(stores_text),
    );
    add(
        "t04",
        "thin, a chain, the first change first",
        pack(&[by_name.clone(), second.clone()]),
        Box::new(stores_text),
    );
    add("t07", "thin, a chain, the last change first", pack(&[second.clone(), by_name.clone()]), Box::new(stores_text));
    add(
        "t05",
        "thin, one base is there and one is not",
        pack(&[by_name.clone(), against_name(commit, &adds(b"x", b"y"))]),
        Box::new(stores_text),
    );
    let a_name = id(ObjectType::Blob, b"in a circle, a");
    add(
        "t06",
        "two changes, each against the other's name",
        pack(&[
            against_name(a_name, &adds(b"a", b"b")),
            against_name(id(ObjectType::Blob, b"in a circle, b"), &adds(b"a", b"b")),
        ]),
        nothing(),
    );

    // cut short
    let good = pack(&four);
    for (id, what, at) in [
        ("c01", "nothing comes", 0),
        ("c02", "cut in the header", 7),
        ("c03", "cut after the header", 12),
        ("c04", "cut in the first object", 40),
        ("c05", "cut between two objects", 12 + four[0].len()),
        ("c06", "cut before the checksum", good.len() - 20),
        ("c07", "cut in the checksum", good.len() - 3),
    ] {
        add(id, what, good[..at].to_vec(), nothing());
    }

    // broken ones
    let mut wrong = good.clone();
    *wrong.last_mut().unwrap() ^= 1;
    add("b01", "a wrong checksum", wrong, nothing());
    let mut flipped = good[..good.len() - 20].to_vec();
    flipped[12 + four[0].len() - 2] ^= 1;
    add("b02", "a byte of an object changed, the checksum right", sealed(flipped), nothing());
    let mut wrong = good.clone();
    wrong[0] = b'Q';
    add("b03", "it does not begin with PACK", wrong, nothing());
    add("b04", "version 4", pack_of(4, 1, std::slice::from_ref(&whole_blob)), nothing());
    add("b05", "more objects announced than there are", pack_of(2, 5, &four), nothing());
    add("b06", "fewer objects announced than there are", pack_of(2, 3, &four), nothing());
    add("b07", "bytes after the checksum", [good.as_slice(), b"rest"].concat(), nothing());
    add(
        "b08",
        "a change against itself (distance 0)",
        pack(&[whole_blob.clone(), against_offset(0, &adds(TEXT, b"x"))]),
        nothing(),
    );
    add(
        "b09",
        "a change against a place before the pack",
        pack(&[whole_blob.clone(), against_offset(5000, &adds(TEXT, b"x"))]),
        nothing(),
    );
    add(
        "b10",
        "a change against a place where no object begins",
        pack(&[whole_blob.clone(), against_offset(whole_blob.len() - 1, &adds(TEXT, b"x"))]),
        nothing(),
    );
    let change = adds(&longest, b"x");
    add(
        "b11",
        "a change for a base of another size",
        pack(&[whole_blob.clone(), against_name(blob, &change)]),
        nothing(),
    );
    let change = [number(TEXT.len()), number(3), vec![0x91, 200, 3]].concat();
    add(
        "b12",
        "a change that copies from behind its base",
        pack(&[whole_blob.clone(), against_name(blob, &change)]),
        nothing(),
    );
    let change = [number(TEXT.len()), number(9), vec![1, b'x']].concat();
    add(
        "b13",
        "a change that makes less than it says",
        pack(&[whole_blob.clone(), against_name(blob, &change)]),
        nothing(),
    );
    let change = [number(TEXT.len()), number(1), vec![0]].concat();
    add(
        "b14",
        "a change with the reserved instruction 0",
        pack(&[whole_blob.clone(), against_name(blob, &change)]),
        nothing(),
    );

    // the pack's name is taken
    let stored: fn(&Path, &[u8]) -> PathBuf = |repo, pack| {
        assert!(by_git(repo, pack).0);
        let name = pack[pack.len() - 20..].iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        repo.join("objects/pack").join(format!("pack-{name}"))
    };
    let replace = |path: PathBuf, bytes: &[u8]| {
        std::fs::remove_file(&path).unwrap();
        std::fs::write(path, bytes).unwrap();
    };
    let of = |change: fn(&Path)| -> Before {
        let good = good.clone();
        Box::new(move |repo| change(&stored(repo, &good)))
    };
    add("n01", "the same pack is there", good.clone(), of(|_| ()));
    add(
        "n02",
        "the .pack is there, the .idx is not",
        good.clone(),
        of(|name| std::fs::remove_file(name.with_extension("idx")).unwrap()),
    );
    add(
        "n03",
        "the .idx is there, the .pack is not",
        good.clone(),
        of(|name| std::fs::remove_file(name.with_extension("pack")).unwrap()),
    );
    let other = |name: &'static str| -> Before {
        let good = good.clone();
        Box::new(move |repo| replace(stored(repo, &good).with_extension(name), b"something else"))
    };
    add("n04", "a .pack of this name with other content", good.clone(), other("pack"));
    add("n05", "an .idx of this name with other content", good.clone(), other("idx"));
    add("n06", "a .rev of this name with other content", good.clone(), other("rev"));
    add("n07", "a .keep of this name", good.clone(), {
        let good = good.clone();
        Box::new(move |repo| std::fs::write(stored(repo, &good).with_extension("keep"), "kept\n").unwrap())
    });
    cases
}

fn by_git(repo: &Path, pack: &[u8]) -> (bool, String) {
    let mut child = command()
        .current_dir(repo)
        .args(["index-pack", "--stdin", "--fix-thin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // (it may stop before it has read all)
    let _ = child.stdin.take().unwrap().write_all(pack);
    let out = child.wait_with_output().unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stderr).trim().replace('\n', " / "))
}

/// As libgit2 stores what a fetch receives, in pieces of `piece` bytes.
fn store(repo: &Path, pack: &[u8], piece: usize) -> (bool, String) {
    let stored = || -> Result<(), Box<dyn std::error::Error>> {
        let repo = Repository::open(repo)?;
        let odb = repo.odb()?;
        let mut writer = odb.packwriter()?;
        for piece in pack.chunks(piece) {
            writer.write_all(piece)?;
        }
        writer.commit()?;
        Ok(())
    };
    match stored() {
        Ok(()) => (true, String::new()),
        Err(error) => (false, error.to_string()),
    }
}

/// The files of `objects/pack`: the name, with what differs from run to run left out, and the content.
fn files(repo: &Path) -> BTreeMap<String, Vec<u8>> {
    let folder = repo.join("objects/pack");
    std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            let name =
                if name.starts_with("tmp_") || name.contains("_git2_") { "a temporary file".to_string() } else { name };
            (name, std::fs::read(entry.path()).unwrap())
        })
        .collect()
}

/// Every object by name, type and size, and whether `git fsck` finds nothing wrong.
fn objects(repo: &Path) -> (bool, String) {
    let fsck = command().current_dir(repo).args(["fsck", "--full"]).output().unwrap();
    (fsck.status.success(), run(repo, &["cat-file", "--batch-all-objects", "--batch-check"]))
}

/// Where the engine ends in another way than Git, and what it leaves then. Each is described in the behaviour sheet.
const KNOWN: [(&str, bool, &str); 6] = [
    ("g09", false, "nothing"),
    ("t07", false, "nothing"),
    ("b07", false, "nothing"),
    ("n04", true, ".pack replaced"),
    ("n05", true, ".idx replaced"),
    ("n06", true, "nothing"),
];

/// What changed, in words: `.pack .idx` are files of the pack's name.
fn changes(before: &BTreeMap<String, Vec<u8>>, after: &BTreeMap<String, Vec<u8>>) -> String {
    let short = |name: &String| name.rsplit_once('.').map_or(name.clone(), |(_, end)| format!(".{end}"));
    let mut words = Vec::new();
    for (name, bytes) in after {
        match before.get(name) {
            None => words.push(format!("{} new", short(name))),
            Some(old) if old != bytes => words.push(format!("{} replaced", short(name))),
            Some(_) => {}
        }
    }
    words.extend(before.keys().filter(|name| !after.contains_key(*name)).map(|name| format!("{} gone", short(name))));
    if words.is_empty() { "nothing".into() } else { words.join(", ") }
}

struct Outcome {
    done: bool,
    said: String,
    changed: String,
    after: BTreeMap<String, Vec<u8>>,
    objects: Option<(bool, String)>,
}

fn outcome(sandbox: &Sandbox, case: &Case, name: &str, store: impl Fn(&Path, &[u8]) -> (bool, String)) -> Outcome {
    let repo = sandbox.path(&[&format!("{}-{name}", case.id)]);
    std::fs::create_dir_all(&repo).unwrap();
    run(&repo, &["init", "-q", "--bare", "."]);
    (case.before)(&repo);
    let before = files(&repo);
    let (done, said) = store(&repo, &case.pack);
    let after = files(&repo);
    // (Git appends the missing base compressed in another way, so that the pack has another checksum and another name.)
    let objects = case.id.starts_with('t').then(|| objects(&repo));
    Outcome { done, said, changed: changes(&before, &after), after, objects }
}

#[test]
fn a_pack_is_stored_or_refused_as_by_git() {
    let sandbox = Sandbox::new("indexer");
    let table = std::env::var_os("SGD_TABLE").is_some();
    let mut wrong = Vec::new();
    for case in cases() {
        let git = outcome(&sandbox, &case, "git", by_git);
        let ours = outcome(&sandbox, &case, "ours", |repo, pack| store(repo, pack, 65515));
        let bytewise = outcome(&sandbox, &case, "bytes", |repo, pack| store(repo, pack, 1));
        let word = |one: &Outcome| if one.done { "stored".to_string() } else { format!("refused: `{}`", one.said) };
        let same_index = |name: &&String| name.ends_with(".idx") && git.after.get(*name) == ours.after.get(*name);
        let index = match (git.done && ours.done, ours.after.keys().any(|name| same_index(&name))) {
            (false, _) => "",
            (true, true) => "same",
            (true, false) => "**differs**",
        };
        if table {
            println!(
                "| {} | {} | {} | {} | {} | {} | {index} |",
                case.id,
                case.what,
                word(&git),
                git.changed,
                word(&ours),
                ours.changed
            );
        }
        // (not even a temporary file)
        if !ours.done && ours.changed != "nothing" {
            wrong.push(format!("{}: refused, and it leaves {}", case.id, ours.changed));
        }
        if (bytewise.done, &bytewise.changed, &bytewise.after) != (ours.done, &ours.changed, &ours.after) {
            wrong.push(format!(
                "{}: byte by byte it ends in another way: {} {}",
                case.id,
                word(&bytewise),
                bytewise.changed
            ));
        }
        let as_known = KNOWN.iter().find(|known| known.0 == case.id);
        let as_expected = match as_known {
            Some((_, done, changed)) => {
                git.done != ours.done && (ours.done, ours.changed.as_str()) == (*done, *changed)
            }
            None if ours.done && git.done && ours.objects.is_some() => {
                ours.objects == git.objects && ours.objects.as_ref().unwrap().0
            }
            None => git.done == ours.done && index != "**differs**",
        };
        if !as_expected {
            wrong.push(format!("{}: {}: Git: {}, ours: {} {index}", case.id, case.what, word(&git), word(&ours)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
