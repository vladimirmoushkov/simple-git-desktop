//! What the indexer notes of a pack (`git2::PackOutside`) beside the walk that reads everything: packs that lack one object,
//! one after the other, stored the way a fetch stores them.

use super::*;
use crate::cancel::Cancel;
use flate2::{Compression, write::ZlibEncoder};
use git2::Odb;
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

struct Object {
    id: Oid,
    kind: ObjectType,
    text: Vec<u8>,
    /// It is stored as a difference to this one.
    base: Option<Oid>,
}

/// Commits on one line, with folders in folders; every object once.
#[derive(Default)]
struct History {
    objects: Vec<Object>,
    commits: Vec<Oid>,
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn repository() -> (Repository, Folder) {
    let root = std::env::temp_dir().join(format!("simplegit-connectivity-{}", crate::revisions::unique_name()));
    (Repository::init(&root).unwrap(), Folder(root))
}

fn named(kind: ObjectType, text: &[u8]) -> Oid {
    Oid::hash_object(kind, text).unwrap()
}

type Entries<'a> = Vec<(&'a str, String, Oid)>;

fn tree(entries: &Entries<'_>) -> Vec<u8> {
    let mut text = Vec::new();
    for (mode, name, id) in entries {
        text.extend(format!("{mode} {name}\0").into_bytes());
        text.extend(id.as_bytes());
    }
    text
}

impl History {
    fn add(&mut self, kind: ObjectType, text: Vec<u8>, base: Option<Oid>) -> Oid {
        let id = named(kind, &text);
        if !self.objects.iter().rev().take(50).any(|object| object.id == id) {
            self.objects.push(Object { id, kind, text, base });
        }
        id
    }

    fn commit(&mut self, tree: Oid, parent: Option<Oid>) -> Oid {
        let parent = parent.map_or(String::new(), |parent| format!("parent {parent}\n"));
        let number = self.commits.len();
        let who = format!("P <p@example.com> {} +0000", 1_000_000_000 + number);
        let text = format!("tree {tree}\n{parent}author {who}\ncommitter {who}\n\nnumber {number}\n");
        let id = self.add(ObjectType::Commit, text.into_bytes(), None);
        self.commits.push(id);
        id
    }

    /// `count` commits; each changes a file in `d<n>/e`. `s` is a submodule.
    fn new(count: usize) -> History {
        let mut history = History::default();
        let mut files: Vec<BTreeMap<String, Oid>> = vec![BTreeMap::new(); 5];
        let mut last: Vec<[Option<Oid>; 2]> = vec![[None; 2]; 5];
        let submodule = named(ObjectType::Commit, b"elsewhere");
        for (n, files) in files.iter_mut().enumerate() {
            for file in 0..12 {
                let id = history.add(ObjectType::Blob, format!("first {n} {file}\n").into_bytes(), None);
                files.insert(format!("f{file:02}"), id);
            }
        }
        for number in 0..count {
            let changed = number % 5;
            let id = history.add(ObjectType::Blob, format!("change {number}\n").into_bytes(), None);
            files[changed].insert(format!("f{:02}", number / 5 % 12), id);
            let mut root = Entries::new();
            for (n, files) in files.iter().enumerate() {
                if number == 0 || n == changed {
                    let inner: Entries<'_> = files.iter().map(|(name, id)| ("100644", name.clone(), *id)).collect();
                    // (two of three are differences, the way a server sends them)
                    let base = |before: Option<Oid>| before.filter(|_| number % 3 != 0);
                    let inner = history.add(ObjectType::Tree, tree(&inner), base(last[n][0]));
                    let outer = tree(&vec![("40000", "e".into(), inner)]);
                    let outer = history.add(ObjectType::Tree, outer, base(last[n][1]));
                    last[n] = [Some(inner), Some(outer)];
                }
                root.push(("40000", format!("d{n}"), last[n][1].unwrap()));
            }
            root.push(("160000", "s".into(), submodule));
            let root = history.add(ObjectType::Tree, tree(&root), None);
            let parent = history.commits.last().copied();
            history.commit(root, parent);
        }
        history
    }

    fn get(&self, id: Oid) -> &Object {
        self.objects.iter().find(|object| object.id == id).unwrap()
    }

    /// Where commit `number` begins.
    fn start(&self, number: usize) -> usize {
        let end = |n: usize| self.objects.iter().position(|object| object.id == self.commits[n]).unwrap();
        if number == 0 { 0 } else { end(number - 1) + 1 }
    }
}

/// The text of a commit with another folder.
fn with_folder(text: &str, folder: Oid) -> String {
    format!("tree {folder}\n{}", text.split_once('\n').unwrap().1)
}

fn number(mut value: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    while value > 0x7f {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
    bytes
}

fn pack(objects: &[&Object], size_of: &dyn Fn(Oid) -> usize) -> Vec<u8> {
    let mut pack = b"PACK\0\0\0\x02".to_vec();
    pack.extend((objects.len() as u32).to_be_bytes());
    // commits, then folders, then files, as Git's packs have them
    let mut objects = objects.to_vec();
    objects.sort_by_key(|object| match object.kind {
        ObjectType::Commit => 0,
        ObjectType::Tag => 1,
        ObjectType::Tree => 2,
        _ => 3,
    });
    for object in objects {
        let (kind, text) = match object.base {
            Some(base) => {
                // (all of it is new text: what matters is that it is a difference)
                let mut text = [number(size_of(base)), number(object.text.len())].concat();
                for part in object.text.chunks(127) {
                    text.push(part.len() as u8);
                    text.extend(part);
                }
                (7, text)
            }
            None => match object.kind {
                ObjectType::Commit => (1, object.text.clone()),
                ObjectType::Tree => (2, object.text.clone()),
                ObjectType::Blob => (3, object.text.clone()),
                _ => (4, object.text.clone()),
            },
        };
        let rest = text.len() >> 4;
        let first = (kind << 4) as u8 | (text.len() & 0xf) as u8;
        if rest == 0 {
            pack.push(first);
        } else {
            pack.push(first | 0x80);
            pack.extend(number(rest));
        }
        if let Some(base) = object.base {
            pack.extend(base.as_bytes());
        }
        let mut packed = ZlibEncoder::new(&mut pack, Compression::fast());
        packed.write_all(&text).unwrap();
        packed.finish().unwrap();
    }
    let sum = Sha1::digest(&pack);
    pack.extend(sum.as_slice());
    pack
}

fn store(odb: &Odb<'_>, objects: &[&Object], history: &History) {
    let mut writer = odb.packwriter().unwrap();
    writer.write_all(&pack(objects, &|id| history.get(id).text.len())).unwrap();
    writer.commit().unwrap();
}

/// The answer with what the indexer noted, and by the walk alone. They have to be the same; returns it, and how many objects
/// the first one looked at.
fn answer(repo: &Repository, wanted: &[Oid], arrived: &PackOutside<'_>, tips: &[Oid]) -> (Option<Lost>, usize) {
    let tips: HashSet<Oid> = tips.iter().copied().collect();
    let all = || Ok(tips.clone());
    let none = HashSet::new();
    let before = STEPS.get();
    let folder = repo.path().join("objects").join("pack");
    let noted = lost(repo, wanted, Some((arrived, &folder)), &none, &all, &Cancel::new()).unwrap();
    let steps = STEPS.get() - before;
    let walked = lost(repo, wanted, None, &none, &all, &Cancel::new()).unwrap();
    assert_eq!(noted, walked);
    (noted, steps)
}

/// A repository with the first `here` commits, `refs/heads/main` at the last of them, and with the pack of the others
/// without what `keep` leaves out.
fn after(history: &History, here: usize, keep: &dyn Fn(&Object) -> bool) -> (Option<Lost>, usize) {
    let (repo, _folder) = repository();
    let start = history.start(here);
    let odb = repo.odb().unwrap();
    for object in &history.objects[..start] {
        odb.write(object.kind, &object.text).unwrap();
    }
    let arrived = repo.odb().unwrap().follow_packs().unwrap();
    let sent: Vec<&Object> = history.objects[start..].iter().filter(|object| keep(object)).collect();
    store(&odb, &sent, history);
    let tips = if here > 0 { vec![history.commits[here - 1]] } else { Vec::new() };
    answer(&repo, &[*history.commits.last().unwrap()], &arrived, &tips)
}

/// Objects that nothing is stored as a difference to, one of each kind, from the middle of what is new.
fn one_of_each(history: &History, from: usize) -> Vec<(&'static str, Oid)> {
    let start = history.start(from);
    let bases: HashSet<Oid> = history.objects.iter().filter_map(|object| object.base).collect();
    let new = &history.objects[start..];
    let middle = &new[new.len() / 2..];
    let find = |what: &dyn Fn(&&Object) -> bool| {
        middle.iter().find(|object| !bases.contains(&object.id) && what(object)).unwrap().id
    };
    vec![
        ("a commit", find(&|object| object.kind == ObjectType::Commit)),
        ("a folder", find(&|object| object.kind == ObjectType::Tree && object.text.starts_with(b"40000 d0"))),
        ("a folder in a folder", find(&|object| object.kind == ObjectType::Tree && object.text.starts_with(b"100644"))),
        ("a file", find(&|object| object.kind == ObjectType::Blob)),
        ("the last file", new.iter().rev().find(|object| object.kind == ObjectType::Blob).unwrap().id),
    ]
}

#[test]
fn a_first_pack_that_has_everything_is_not_read_again() {
    let history = History::new(300);
    assert_eq!(after(&history, 0, &|_| true), (None, 0));
    for (what, id) in one_of_each(&history, 0) {
        assert_eq!(after(&history, 0, &|object| object.id != id).0, Some(Lost::Missing(id)), "{what}");
    }
}

#[test]
fn what_a_later_pack_leaves_out_has_to_be_behind_a_reference() {
    let history = History::new(400);
    let (lost, steps) = after(&history, 100, &|_| true);
    assert_eq!(lost, None);
    // (what the old tip has: 11 folders, and not the 900 new ones)
    assert!(steps < 40, "{steps}");
    for (what, id) in one_of_each(&history, 100) {
        assert_eq!(after(&history, 100, &|object| object.id != id).0, Some(Lost::Missing(id)), "{what}");
    }
    // a few new commits
    assert_eq!(after(&history, 398, &|_| true).0, None);
    for (what, id) in one_of_each(&history, 396) {
        assert_eq!(after(&history, 396, &|object| object.id != id).0, Some(Lost::Missing(id)), "{what}");
    }
}

/// The commit that the new ones go on from is here, and no reference leads to it: it can lack something itself.
#[test]
fn a_commit_that_is_here_without_a_reference_is_looked_at() {
    let history = History::new(400);
    for lacks in [false, true] {
        let (repo, _folder) = repository();
        let odb = repo.odb().unwrap();
        let start = history.start(100);
        // (the first commit's own file: nothing after commit 100 has it)
        let gone = named(ObjectType::Blob, b"change 3\n");
        for object in history.objects[..start].iter().filter(|object| !lacks || object.id != gone) {
            odb.write(object.kind, &object.text).unwrap();
        }
        let arrived = repo.odb().unwrap().follow_packs().unwrap();
        store(&odb, &history.objects[start..].iter().collect::<Vec<_>>(), &history);
        let tip = *history.commits.last().unwrap();
        let (lost, _) = answer(&repo, &[tip], &arrived, &[history.commits[1]]);
        assert_eq!(lost, lacks.then_some(Lost::Missing(gone)));
    }
}

/// A new commit brings back a file and a folder that the old tip does not have any more: only the walk can tell.
#[test]
fn what_the_old_tip_does_not_have_is_looked_for() {
    for lacks in [false, true] {
        let mut history = History::new(400);
        let (old_file, old_text) = (named(ObjectType::Blob, b"long ago\n"), b"long ago\n".to_vec());
        let folder = history.add(ObjectType::Tree, tree(&vec![("100644", "old".into(), old_file)]), None);
        let tip = *history.commits.last().unwrap();
        let tip = history.commit(folder, Some(tip));
        let (repo, _folder) = repository();
        let odb = repo.odb().unwrap();
        let start = history.start(100);
        for object in &history.objects[..start] {
            odb.write(object.kind, &object.text).unwrap();
        }
        if !lacks {
            odb.write(ObjectType::Blob, &old_text).unwrap();
        }
        let arrived = repo.odb().unwrap().follow_packs().unwrap();
        store(&odb, &history.objects[start..].iter().collect::<Vec<_>>(), &history);
        let (lost, _) = answer(&repo, &[tip], &arrived, &[history.commits[99]]);
        assert_eq!(lost, lacks.then_some(Lost::Missing(old_file)));
    }
}

#[test]
fn a_tag_needs_what_it_names() {
    let mut history = History::new(300);
    let tip = *history.commits.last().unwrap();
    let text = |name: &str, id: Oid, kind: &str| {
        format!("object {id}\ntype {kind}\ntag {name}\ntagger P <p@example.com> 1000000000 +0000\n\nm\n").into_bytes()
    };
    let inner = history.add(ObjectType::Tag, text("inner", tip, "commit"), None);
    let outer = history.add(ObjectType::Tag, text("outer", inner, "tag"), None);
    for gone in [None, Some(inner), Some(tip)] {
        let (repo, _folder) = repository();
        let odb = repo.odb().unwrap();
        let arrived = repo.odb().unwrap().follow_packs().unwrap();
        let sent: Vec<&Object> = history.objects.iter().filter(|object| Some(object.id) != gone).collect();
        store(&odb, &sent, &history);
        assert_eq!(answer(&repo, &[outer], &arrived, &[]).0, gone.map(Lost::Missing));
    }
}

/// Two packs, as when the tags are asked for on their own. What the first lacks, the second can have.
#[test]
fn several_packs_count_together() {
    let history = History::new(300);
    let tip = *history.commits.last().unwrap();
    let left_out: Vec<Oid> = one_of_each(&history, 0).into_iter().map(|(_, id)| id).collect();
    for missing in [None, Some(left_out[0]), Some(left_out[3])] {
        let (repo, _folder) = repository();
        let odb = repo.odb().unwrap();
        let arrived = repo.odb().unwrap().follow_packs().unwrap();
        let (second, first): (Vec<&Object>, Vec<&Object>) =
            history.objects.iter().partition(|object| left_out.contains(&object.id));
        store(&odb, &first, &history);
        let second: Vec<&Object> = second.into_iter().filter(|object| Some(object.id) != missing).collect();
        store(&odb, &second, &history);
        let (lost, steps) = answer(&repo, &[tip], &arrived, &[]);
        assert_eq!(lost, missing.map(Lost::Missing));
        assert!(missing.is_some() || steps == 0, "{steps}");
    }
}

/// A commit that names a file as its folder: both are in the pack.
#[test]
fn an_object_of_another_kind_than_it_is_named_for_is_no_match() {
    for (nested, first) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut history = History::new(300);
        let parent = *history.commits.last().unwrap();
        let file = named(ObjectType::Blob, b"no folder\n");
        if first {
            history.add(ObjectType::Blob, b"no folder\n".to_vec(), None);
        }
        let root = if nested {
            // (a difference is unpacked after all that is whole)
            let base = history.objects.iter().find(|object| object.kind == ObjectType::Tree).unwrap().id;
            history.add(ObjectType::Tree, tree(&vec![("40000", "d".into(), file)]), Some(base))
        } else {
            file
        };
        let tip = history.commit(root, Some(parent));
        if !first {
            history.add(ObjectType::Blob, b"no folder\n".to_vec(), None);
        }
        let (repo, _folder) = repository();
        let odb = repo.odb().unwrap();
        let arrived = repo.odb().unwrap().follow_packs().unwrap();
        store(&odb, &history.objects.iter().collect::<Vec<_>>(), &history);
        let (lost, _) = answer(&repo, &[tip], &arrived, &[]);
        assert!(matches!(lost, Some(Lost::Damaged(id, _)) if id == file), "{lost:?}");
    }
}

/// A folder is sent as a difference to one that is only here. The pack gets that one, too, so what it names counts, also
/// where the new folder names the same.
#[test]
fn a_base_that_is_added_to_the_pack_is_looked_at() {
    for (lacks, shared) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut history = History::new(300);
        let parent = *history.commits.last().unwrap();
        let old_file =
            Object { id: named(ObjectType::Blob, b"o\n"), kind: ObjectType::Blob, text: b"o\n".to_vec(), base: None };
        let old_text = tree(&vec![("100644", "o".into(), old_file.id)]);
        let old = named(ObjectType::Tree, &old_text);
        let new_file = history.add(ObjectType::Blob, b"n\n".to_vec(), None);
        let mut entries = vec![("100644", "n".into(), new_file)];
        if shared {
            entries.push(("100644", "o".into(), old_file.id));
        }
        let new = history.add(ObjectType::Tree, tree(&entries), Some(old));
        // (only the new folder leads to the file where both have it)
        let mut folders = vec![("40000", "b".into(), new)];
        if !shared {
            folders.insert(0, ("40000", "a".into(), old));
        }
        let root = tree(&folders);
        let root = history.add(ObjectType::Tree, root, None);
        let tip = history.commit(root, Some(parent));
        let (repo, _folder) = repository();
        let odb = repo.odb().unwrap();
        odb.write(ObjectType::Tree, &old_text).unwrap();
        if !lacks {
            odb.write(ObjectType::Blob, &old_file.text).unwrap();
        }
        let arrived = repo.odb().unwrap().follow_packs().unwrap();
        let mut writer = odb.packwriter().unwrap();
        let size = |id: Oid| if id == old { old_text.len() } else { history.get(id).text.len() };
        writer.write_all(&pack(&history.objects.iter().collect::<Vec<_>>(), &size)).unwrap();
        writer.commit().unwrap();
        let (lost, _) = answer(&repo, &[tip], &arrived, &[]);
        assert_eq!(lost, lacks.then_some(Lost::Missing(old_file.id)));
    }
}

/// A pack that did not come to its end takes nothing out of what is missing.
#[test]
fn a_pack_that_stopped_does_not_count() {
    let history = History::new(300);
    let gone = one_of_each(&history, 0)[3].1;
    let (repo, _folder) = repository();
    let odb = repo.odb().unwrap();
    let arrived = repo.odb().unwrap().follow_packs().unwrap();
    store(&odb, &history.objects.iter().filter(|object| object.id != gone).collect::<Vec<_>>(), &history);
    let whole = pack(&[history.get(gone), &history.objects[0]], &|_| 0);
    let mut writer = odb.packwriter().unwrap();
    writer.write_all(&whole[..whole.len() - 21]).unwrap();
    assert!(writer.commit().is_err());
    let tip = *history.commits.last().unwrap();
    assert_eq!(answer(&repo, &[tip], &arrived, &[]).0, Some(Lost::Missing(gone)));
}

/// `shallow` cuts parents off, which no pack has then; `info/grafts` can add some, which no pack names.
#[test]
fn grafts_are_followed_beside_a_pack() {
    let history = History::new(300);
    let tip = *history.commits.last().unwrap();
    let (repo, folder) = repository();
    let odb = repo.odb().unwrap();
    let arrived = repo.odb().unwrap().follow_packs().unwrap();
    store(&odb, &history.objects.iter().collect::<Vec<_>>(), &history);
    assert_eq!(answer(&repo, &[tip], &arrived, &[]).0, None);
    let missing = named(ObjectType::Commit, b"nowhere");
    std::fs::create_dir_all(folder.0.join(".git/info")).unwrap();
    std::fs::write(folder.0.join(".git/info/grafts"), format!("{} {missing}\n", history.commits[150])).unwrap();
    assert_eq!(answer(&repo, &[tip], &arrived, &[]).0, Some(Lost::Missing(missing)));
}

/// The remote offered two references and its pack has only what the first one needs.
#[test]
fn a_reference_whose_object_did_not_come_is_looked_at() {
    let history = History::new(300);
    let tip = *history.commits.last().unwrap();
    let (repo, _folder) = repository();
    let odb = repo.odb().unwrap();
    // (this one was here before, without its folder)
    let folder = named(ObjectType::Tree, b"nowhere");
    let text = String::from_utf8(history.get(tip).text.clone()).unwrap();
    let text = with_folder(&text, folder);
    let other = odb.write(ObjectType::Commit, text.as_bytes()).unwrap();
    let nowhere = named(ObjectType::Commit, b"nowhere");
    let arrived = repo.odb().unwrap().follow_packs().unwrap();
    store(&odb, &history.objects.iter().collect::<Vec<_>>(), &history);
    assert_eq!(answer(&repo, &[tip], &arrived, &[]), (None, 0));
    assert_eq!(answer(&repo, &[tip, other], &arrived, &[]).0, Some(Lost::Missing(folder)));
    assert_eq!(answer(&repo, &[tip, nowhere], &arrived, &[]).0, Some(Lost::Missing(nowhere)));
}

/// `refs/replace` puts another commit in the place of one in the pack.
#[test]
fn what_a_replacement_names_is_looked_at() {
    let history = History::new(300);
    let tip = *history.commits.last().unwrap();
    let (repo, _folder) = repository();
    let odb = repo.odb().unwrap();
    let arrived = repo.odb().unwrap().follow_packs().unwrap();
    store(&odb, &history.objects.iter().collect::<Vec<_>>(), &history);
    let replaced = history.commits[150];
    let folder = named(ObjectType::Tree, b"nowhere");
    let text = String::from_utf8(history.get(replaced).text.clone()).unwrap();
    let text = with_folder(&text, folder);
    let instead = odb.write(ObjectType::Commit, text.as_bytes()).unwrap();
    repo.reference(&format!("refs/replace/{replaced}"), instead, false, "").unwrap();
    assert_eq!(answer(&repo, &[tip], &arrived, &[]).0, Some(Lost::Missing(folder)));
}

/// The same where the object was here before: what the old commit has as a file is no folder, and a file is no parent.
#[test]
fn an_old_object_of_another_kind_than_it_is_named_for_is_no_match() {
    for as_parent in [false, true] {
        let mut history = History::new(400);
        let parent = *history.commits.last().unwrap();
        // (the last file of the first 100 commits: the old commit still has it)
        let file = named(ObjectType::Blob, b"change 99\n");
        let root = if as_parent {
            history.objects.iter().rev().find(|object| object.kind == ObjectType::Tree).unwrap().id
        } else {
            history.add(ObjectType::Tree, tree(&vec![("40000", "d".into(), file)]), None)
        };
        let tip = history.commit(root, Some(if as_parent { file } else { parent }));
        let (repo, _folder) = repository();
        let odb = repo.odb().unwrap();
        let start = history.start(100);
        for object in &history.objects[..start] {
            odb.write(object.kind, &object.text).unwrap();
        }
        let arrived = repo.odb().unwrap().follow_packs().unwrap();
        store(&odb, &history.objects[start..].iter().collect::<Vec<_>>(), &history);
        let (lost, _) = answer(&repo, &[tip, parent], &arrived, &[history.commits[99]]);
        assert!(matches!(lost, Some(Lost::Damaged(id, _)) if id == file), "{as_parent}: {lost:?}");
    }
}

/// The parents of a commit in `shallow` do not come. Where another new commit has the same parent, or a tag names it, it is
/// missing.
#[test]
fn what_a_shallow_history_leaves_out_is_not_looked_for() {
    for case in ["cut", "another commit", "a tag"] {
        let mut history = History::new(500);
        let (tip, cut, behind) = (history.commits[499], history.commits[100], history.commits[99]);
        let mut wanted = vec![tip];
        if case == "another commit" {
            let root = history.objects.iter().rev().find(|object| object.kind == ObjectType::Tree).unwrap().id;
            wanted.push(history.commit(root, Some(behind)));
        } else if case == "a tag" {
            let text = format!("object {behind}\ntype commit\ntag t\ntagger P <p@example.com> 1000000000 +0000\n\nm\n");
            wanted.push(history.add(ObjectType::Tag, text.into_bytes(), None));
        }
        let (repo, folder) = repository();
        let odb = repo.odb().unwrap();
        std::fs::write(folder.0.join(".git/shallow"), format!("{cut}\n")).unwrap();
        let arrived = repo.odb().unwrap().follow_packs().unwrap();
        let sent: Vec<&Object> =
            history.objects.iter().filter(|object| !history.commits[..100].contains(&object.id)).collect();
        store(&odb, &sent, &history);
        let (lost, steps) = answer(&repo, &wanted, &arrived, &[]);
        if case == "cut" {
            assert_eq!((lost, steps), (None, 0));
        } else {
            assert_eq!(lost, Some(Lost::Missing(behind)), "{case}");
        }
    }
}

struct Numbers(u64);

impl Numbers {
    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % most
    }
}

/// A small history of any shape: forks, merges, several beginnings; commits that are older than the ones before them; files
/// that come back; a shallow list. One object is missing.
struct Shape {
    repo: Repository,
    _folder: Folder,
    gone_behind_a_tip: bool,
    tips: HashSet<Oid>,
    near: HashSet<Oid>,
    wanted: Vec<Oid>,
    what: String,
}

fn stored(odb: &Odb<'_>, files: &BTreeMap<String, usize>, all: &mut Vec<Oid>) -> Oid {
    let (mut entries, mut folders) = (Entries::new(), BTreeMap::<String, BTreeMap<String, usize>>::new());
    for (name, content) in files {
        match name.split_once('/') {
            Some((folder, rest)) => drop(folders.entry(folder.into()).or_default().insert(rest.into(), *content)),
            None => {
                let id = odb.write(ObjectType::Blob, format!("content {content}\n").as_bytes()).unwrap();
                all.push(id);
                entries.push(("100644", name.clone(), id));
            }
        }
    }
    for (name, files) in folders {
        entries.push(("40000", name, stored(odb, &files, all)));
    }
    // (no name here is the beginning of another)
    entries.sort_by(|one, other| one.1.cmp(&other.1));
    let id = odb.write(ObjectType::Tree, &tree(&entries)).unwrap();
    all.push(id);
    id
}

impl Shape {
    fn new(seed: u64) -> Shape {
        let mut numbers = Numbers(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        for _ in 0..5 {
            numbers.below(2);
        }
        let (repo, folder) = repository();
        let (mut commits, mut all) = (Vec::<Oid>::new(), Vec::new());
        let mut files: Vec<BTreeMap<String, usize>> = Vec::new();
        let (dates, count) = (numbers.below(3), 2 + numbers.below(9));
        let mut parents_of = Vec::new();
        for number in 0..count {
            let mut parents = Vec::new();
            for _ in 0..[0, 1, 1, 1, 1, 2, 2, 2][numbers.below(8)] {
                let parent = number.saturating_sub(1 + numbers.below(4));
                if number > 0 && !parents.contains(&parent) {
                    parents.push(parent);
                }
            }
            let mut own = parents.first().map(|parent: &usize| files[*parent].clone()).unwrap_or_default();
            for _ in 0..=numbers.below(3) {
                let name = ["a", "b", "d/c", "d/e/f", "d/e/g", "h/i"][numbers.below(6)];
                own.insert(name.into(), numbers.below(12));
            }
            let root = stored(&repo.odb().unwrap(), &own, &mut all);
            let date = 1_000_000_000 + [number, numbers.below(20), 0][dates];
            let who = format!("P <p@example.com> {date} +0000");
            let lines: String = parents.iter().map(|parent| format!("parent {}\n", commits[*parent])).collect();
            let text = format!("tree {root}\n{lines}author {who}\ncommitter {who}\n\nnumber {number}\n");
            let id = repo.odb().unwrap().write(ObjectType::Commit, text.as_bytes()).unwrap();
            files.push(own);
            commits.push(id);
            all.push(id);
            parents_of.push(parents);
        }
        let tips: HashSet<Oid> = (0..=numbers.below(3)).map(|_| commits[numbers.below(count)]).collect();
        for (number, tip) in tips.iter().enumerate() {
            repo.reference(&format!("refs/heads/r{number}"), *tip, true, "").unwrap();
        }
        let mut near: Vec<Oid> = tips.iter().copied().collect();
        near.sort_unstable();
        near.truncate(numbers.below(near.len() + 1));
        let wanted: Vec<Oid> =
            (0..=numbers.below(2)).map(|_| commits[count - 1 - numbers.below(count.min(3))]).collect();
        let cut = (numbers.below(4) == 0).then(|| numbers.below(count));
        if let Some(cut) = cut {
            std::fs::write(repo.path().join("shallow"), format!("{}\n", commits[cut])).unwrap();
        }
        let gone = (numbers.below(6) > 0).then(|| all[numbers.below(all.len())]);
        // (what a reference is at is always there)
        let gone = gone.filter(|id| !tips.contains(id) && !wanted.contains(id));
        let kind = gone.map(|id| repo.odb().unwrap().read_header(id).unwrap().1);
        if let Some(id) = gone {
            let name = id.to_string();
            std::fs::remove_file(repo.path().join("objects").join(&name[..2]).join(&name[2..])).unwrap();
        }
        let mut reached: Vec<usize> = (0..count).filter(|number| tips.contains(&commits[*number])).collect();
        let mut next = 0;
        while let Some(number) = reached.get(next).copied() {
            reached.extend(&parents_of[number]);
            next += 1;
        }
        let gone_behind_a_tip = reached.iter().any(|number| gone == Some(commits[*number]));
        let at = |id: &Oid| commits.iter().position(|commit| commit == id).unwrap();
        let what = format!(
            "seed {seed}: parents {parents_of:?}, dates {dates}, tips {:?}, near {:?}, wanted {:?}, cut {cut:?}, gone {kind:?} {}",
            tips.iter().map(at).collect::<Vec<_>>(),
            near.iter().map(at).collect::<Vec<_>>(),
            wanted.iter().map(at).collect::<Vec<_>>(),
            gone.map_or(String::new(), |id| commits
                .iter()
                .position(|commit| *commit == id)
                .map_or(id.to_string()[..7].to_string(), |at| at.to_string())),
        );
        let repo = Repository::open(repo.path()).unwrap();
        Shape { repo, _folder: folder, gone_behind_a_tip, tips, near: near.into_iter().collect(), wanted, what }
    }

    fn lost(&self) -> Option<Lost> {
        lost(&self.repo, &self.wanted, None, &self.near, &|| Ok(self.tips.clone()), &Cancel::new()).unwrap()
    }

    /// What a push or a fetch of Git asks (`GIT_TRACE` shows it).
    fn by_git(&self) -> (bool, String) {
        let git = std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT").unwrap_or_else(|| "git".into());
        let mut git = std::process::Command::new(git)
            .arg("-C")
            .arg(self.repo.path())
            .args(["rev-list", "--objects", "--stdin", "--not", "--all", "--quiet"])
            .stdin(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let names: String = self.wanted.iter().map(|id| format!("{id}\n")).collect();
        git.stdin.take().unwrap().write_all(names.as_bytes()).unwrap();
        let done = git.wait_with_output().unwrap();
        (done.status.success(), String::from_utf8_lossy(&done.stderr).into_owned())
    }
}

/// `SGD_WALK_SEEDS`: how many histories.
#[test]
fn a_history_of_any_shape_is_whole_when_git_says_so() {
    let seeds = std::env::var("SGD_WALK_SEEDS").ok().and_then(|text| text.parse().ok()).unwrap_or(500);
    let (mut wrong, mut good, mut bad, mut behind) = (Vec::new(), 0, 0, 0);
    for seed in 1..=seeds {
        let shape = Shape::new(seed);
        let ours = shape.lost();
        let (git, said) = shape.by_git();
        match (git, ours.is_none()) {
            (true, true) => good += 1,
            (false, false) => bad += 1,
            // (a commit that a reference reaches is gone: Git stops there or not, depending on what it reads first)
            (false, true) if shape.gone_behind_a_tip => behind += 1,
            _ => wrong.push(format!("{}\n  Git: {git} {}\n  ours: {ours:?}", shape.what, said.trim())),
        }
    }
    println!("{good} whole, {bad} not, {behind} where Git reads a commit that is missing behind a reference");
    assert!(wrong.is_empty(), "{} of {seeds}:\n{}", wrong.len(), wrong.join("\n"));
    assert!(good > seeds / 2 && bad > seeds / 20 && behind <= seeds / 50, "{good} {bad} {behind}");
}

/// Branches that began behind the tip are merged: of what was there before, nothing is looked at but what the new
/// folders are compared with. `other`: only a reference that stays where it is reaches where they began.
#[test]
fn merges_of_older_branches_cost_what_is_new() {
    for other in [false, true] {
        let (repo, _folder) = repository();
        let odb = repo.odb().unwrap();
        let mut commits = Vec::new();
        let mut commit = |files: &BTreeMap<String, usize>, parents: &[Oid]| {
            let root = stored(&odb, files, &mut Vec::new());
            let who = format!("P <p@example.com> {} +0000", 1_000_000_000 + commits.len());
            let lines: String = parents.iter().map(|parent| format!("parent {parent}\n")).collect();
            let text = format!("tree {root}\n{lines}author {who}\ncommitter {who}\n\nm\n");
            commits.push(odb.write(ObjectType::Commit, text.as_bytes()).unwrap());
            *commits.last().unwrap()
        };
        let mut files: BTreeMap<String, usize> = (0..2_000).map(|n| (format!("d{:02}/f{n}", n % 40), n)).collect();
        let first = commit(&files, &[]);
        let base = files.clone();
        files.insert("d00/f0".into(), 5_000);
        let tip = commit(&files, &[first]);
        let mut last = tip;
        for number in 0..20 {
            let (name, mut side) = (format!("d{number:02}/new"), base.clone());
            side.insert(name.clone(), 6_000 + number);
            let side = commit(&side, &[first]);
            files.insert(name, 6_000 + number);
            last = commit(&files, &[last, side]);
        }
        let none = commit(&BTreeMap::new(), &[]);
        let near = HashSet::from([if other { none } else { tip }]);
        let before = STEPS.get();
        let found = lost(&repo, &[last], None, &near, &|| Ok(HashSet::from([tip, none])), &Cancel::new()).unwrap();
        let steps = STEPS.get() - before;
        println!("{steps} steps");
        assert_eq!(found, None);
        // (40 commits, 80 folders, 20 files, and some again for each way that does not tell)
        assert!(steps < 400, "{steps}");
    }
}

struct After(Cell<usize>);

impl Stop for After {
    fn is_stopped(&self) -> bool {
        self.0.set(self.0.get().saturating_sub(1));
        self.0.get() == 0
    }
}

/// Before something is called lost, all that the references reach is read. That can be long, and ends when it is told to.
#[test]
fn the_last_look_can_be_cancelled() {
    let history = History::new(3_000);
    let (repo, _folder) = repository();
    let odb = repo.odb().unwrap();
    store(&odb, &history.objects.iter().collect::<Vec<_>>(), &history);
    let gone = named(ObjectType::Blob, b"not here\n");
    let root = odb.write(ObjectType::Tree, &tree(&vec![("100644", "new".into(), gone)])).unwrap();
    let tip = *history.commits.last().unwrap();
    let who = "P <p@example.com> 1100000000 +0000";
    let text = format!("tree {root}\nparent {tip}\nauthor {who}\ncommitter {who}\n\nm\n");
    let new = odb.write(ObjectType::Commit, text.as_bytes()).unwrap();
    let near = HashSet::from([tip]);
    let look = |stop: &dyn Stop| lost(&repo, &[new], None, &near, &|| Ok(near.clone()), stop);
    let before = STEPS.get();
    assert_eq!(look(&Cancel::new()).unwrap(), Some(Lost::Missing(gone)));
    let all = STEPS.get() - before;
    assert!(all > 3_000, "{all}");
    let before = STEPS.get();
    let error = look(&After(Cell::new(4))).unwrap_err();
    assert!(error.is::<Cancelled>(), "{error:#}");
    let steps = STEPS.get() - before;
    assert!(steps <= 4 * 256, "{steps}");
}

/// `SGD_WALK_AT`: a repository, `SGD_WALK_NEW`: a commit in it. How long the answer takes; `main` is where the push goes.
#[test]
#[ignore = "a measurement"]
fn how_long_the_answer_takes() {
    let repo = Repository::open(std::env::var("SGD_WALK_AT").unwrap()).unwrap();
    let new = std::env::var("SGD_WALK_NEW").unwrap().parse().unwrap();
    let near = HashSet::from([repo.refname_to_id("refs/heads/main").unwrap()]);
    let tips = || Ok(repo.references().unwrap().filter_map(|found| found.unwrap().target()).collect());
    let (start, before) = (std::time::Instant::now(), STEPS.get());
    let found = lost(&repo, &[new], None, &near, &tips, &Cancel::new()).unwrap();
    println!("ANSWER {:.3} s, {} steps, {found:?}", start.elapsed().as_secs_f64(), STEPS.get() - before);
}

/// A new folder is looked at as deep as Git reads one; what is deeper is named, before a reference is made.
#[test]
fn a_new_folder_is_followed_as_deep_as_git_reads_one() {
    for (depth, is_refused) in [(crate::native::MAX_TREE_DEPTH, false), (crate::native::MAX_TREE_DEPTH + 1, true)] {
        let (repo, _folder) = repository();
        let odb = repo.odb().unwrap();
        let arrived = repo.odb().unwrap().follow_packs().unwrap();
        let blob = odb.write(ObjectType::Blob, b"x\n").unwrap();
        let mut folder = odb.write(ObjectType::Tree, &tree(&vec![("100644", "f".to_string(), blob)])).unwrap();
        for _ in 0..depth {
            folder = odb.write(ObjectType::Tree, &tree(&vec![("40000", "d".to_string(), folder)])).unwrap();
        }
        let text = format!(
            "tree {folder}\nauthor P <p@example.com> 1000000000 +0000\ncommitter P <p@example.com> 1000000000 +0000\n\nm\n"
        );
        let commit = odb.write(ObjectType::Commit, text.as_bytes()).unwrap();
        let (lost, _) = answer(&repo, &[commit], &arrived, &[]);
        assert_eq!(matches!(lost, Some(Lost::TooDeep(..))), is_refused, "{depth}: {lost:?}");
        assert!(is_refused || lost.is_none(), "{lost:?}");
    }
}
