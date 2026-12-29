//! How an index spells a name that a write gives in whatever capitals. With `core.ignorecase` a file is staged under the name that
//! the index has for it, and below its folders as the index spells them: `src/a.txt` comes to `Src/A.txt`. Of several spellings
//! the one counts that comes first by its bytes, as in the file, whatever order the index has in memory.
//!
//! Nobody asks for a name that the index has as it is. For the others one pass over the entries is enough, without a copy of any;
//! only who asks for many gets a table. (It held copies of all names in small letters and was made for every write.)

use crate::folded_names::{FoldedNames, Folders};
use git2::{Error, Index};
use std::path::Path;

/// How many names are looked for by a pass each before the table is made. Measured with 100,000 entries: a pass takes 2.1 ms, the
/// table 14 ms.
const PASSES: u32 = 6;

/// What the index has for a path, whatever the capitals of it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Spelled {
    /// The file of this name. (One in conflict is none: it has its own spelling.)
    pub file: Option<Vec<u8>>,
    /// The deepest folder of the path that the index has an entry below, with its slash.
    folder: Option<Vec<u8>>,
}

impl Spelled {
    /// `path` below its folders as the index spells them.
    pub fn below_known_folders(&self, path: &[u8]) -> Vec<u8> {
        let folder = self.folder.as_deref().unwrap_or_default();
        [folder, &path[folder.len()..]].concat()
    }

    /// Whether the index has these spellings still.
    fn is_in(&self, index: &Index) -> bool {
        let text = |name: &Option<Vec<u8>>| name.as_ref().map(|name| String::from_utf8(name.clone()));
        let has_file = match text(&self.file) {
            Some(Ok(name)) => index.get_path(Path::new(&name), 0).is_some_and(|entry| entry.path == name.as_bytes()),
            other => other.is_none(),
        };
        let has_folder = match text(&self.folder) {
            Some(Ok(name)) => (index.find_prefix(name.as_str()).ok().and_then(|at| index.get(at)))
                .is_some_and(|entry| entry.path.starts_with(name.as_bytes())),
            other => other.is_none(),
        };
        has_file && has_folder
    }
}

/// The answers for one write. The table belongs to the index as it is: who edits it tells here, with the number of entries before.
/// An edit that nobody tells of is noticed by that number, and then the table is made again.
#[derive(Default)]
pub(super) struct Capitals {
    passes: u32,
    table: Option<Table>,
}

impl Capitals {
    /// How `index` spells `path` now.
    pub fn spelled(&mut self, index: &Index, path: &[u8]) -> Result<Spelled, Error> {
        if self.table.is_none() && self.passes < PASSES {
            self.passes += 1;
            return by_a_pass(index, path);
        }
        if let Some(table) = self.table.as_ref().filter(|table| table.entries == index.len()) {
            let spelled = table.spelled(path);
            if !table.has_lost_some || spelled.is_in(index) {
                return Ok(spelled);
            }
        }
        Ok(self.table.insert(Table::of(index)?).spelled(path))
    }

    /// `index` has the file `path` now, and had `before` entries.
    pub fn entered(&mut self, before: usize, index: &Index, path: &[u8]) {
        let Some(table) = self.table_of(before) else { return };
        let is_known = table.spelled(path).file.is_some_and(|file| file == path);
        if !(is_known && before == index.len()) {
            table.enter(path, true);
            // (a file can come in the place of a folder, and stage 0 in that of a conflict)
            table.has_lost_some |= index.len() != before + 1;
            table.entries = index.len();
        }
    }

    /// Entries were taken out of `index`, which had `before`.
    pub fn removed(&mut self, before: usize, index: &Index) {
        if let Some(table) = self.table_of(before) {
            table.has_lost_some = true;
            table.entries = index.len();
        }
    }

    /// The table, if it is that of an index with so many entries.
    fn table_of(&mut self, entries: usize) -> Option<&mut Table> {
        self.table = self.table.take().filter(|table| table.entries == entries);
        self.table.as_mut()
    }

    /// `index` was edited in some other way.
    pub fn forget(&mut self) {
        self.table = None;
    }
}

/// One pass over the entries, for one path.
fn by_a_pass(index: &Index, path: &[u8]) -> Result<Spelled, Error> {
    let ends: Vec<usize> = (1..=path.len()).filter(|end| path[end - 1] == b'/').collect();
    let mut found = Spelled::default();
    let is_first = |new: &[u8], known: &Option<Vec<u8>>| known.as_ref().is_none_or(|known| new < known.as_slice());
    for view in index.views()?.iter() {
        let name = view.path();
        let same = name.iter().zip(path).take_while(|(one, other)| one.eq_ignore_ascii_case(other)).count();
        if same == path.len() && same == name.len() && is_a_file(view.flags()) && is_first(name, &found.file) {
            found.file = Some(name.to_vec());
        }
        if let Some(end) = ends.iter().rev().find(|end| **end <= same) {
            let known = found.folder.as_ref().map_or(0, |folder| folder.len());
            if *end > known || *end == known && is_first(&name[..*end], &found.folder) {
                found.folder = Some(name[..*end].to_vec());
            }
        }
    }
    Ok(found)
}

/// Whether an entry with these flags has stage 0.
fn is_a_file(flags: u16) -> bool {
    (flags >> 12) & 3 == 0
}

/// The names of all entries, and those of their folders.
struct Table {
    /// The names one after the other, and where each ends.
    bytes: Vec<u8>,
    ends: Vec<usize>,
    files: FoldedNames,
    folders: Folders,
    /// How many entries the index had.
    entries: usize,
    /// A name of the table can be gone from the index: an answer is looked up there.
    has_lost_some: bool,
}

impl Table {
    fn of(index: &Index) -> Result<Table, Error> {
        let mut table = Table {
            bytes: Vec::new(),
            ends: Vec::with_capacity(index.len()),
            files: FoldedNames::with_room_for(index.len()),
            folders: Folders::of(0, |_| b""),
            entries: index.len(),
            has_lost_some: false,
        };
        for view in index.views()?.iter() {
            table.enter(view.path(), is_a_file(view.flags()));
        }
        Ok(table)
    }

    fn enter(&mut self, path: &[u8], is_file: bool) {
        self.bytes.extend_from_slice(path);
        self.ends.push(self.bytes.len());
        let (bytes, ends) = (&self.bytes, &self.ends);
        let name = |place| name_at(bytes, ends, place);
        let place = ends.len() as u32 - 1;
        if is_file {
            self.files.put(place, name);
        }
        self.folders.add(place, if place == 0 { b"" } else { name(place - 1) }, name);
    }

    fn name(&self, place: u32) -> &[u8] {
        name_at(&self.bytes, &self.ends, place)
    }

    fn spelled(&self, path: &[u8]) -> Spelled {
        let file = self.files.find(path, |place| self.name(place)).map(|place| self.name(place));
        Spelled { file: file.map(<[u8]>::to_vec), folder: self.folder_of(path).map(<[u8]>::to_vec) }
    }

    /// The deepest folder of the path that is there.
    fn folder_of(&self, path: &[u8]) -> Option<&[u8]> {
        let ends = (1..=path.len()).rev().filter(|end| path[end - 1] == b'/');
        ends.map(|end| &path[..end]).find_map(|folder| self.folders.find(folder, |place| self.name(place)))
    }
}

fn name_at<'t>(bytes: &'t [u8], ends: &[usize], place: u32) -> &'t [u8] {
    let place = place as usize;
    &bytes[place.checked_sub(1).map_or(0, |before| ends[before])..ends[place]]
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::{IndexEntry, IndexTime, Repository};

    fn entry(path: &[u8], stage: u16) -> IndexEntry {
        let time = IndexTime::new(0, 0);
        IndexEntry {
            ctime: time,
            mtime: time,
            dev: 0,
            ino: 0,
            mode: 0o100644,
            uid: 0,
            gid: 0,
            file_size: 0,
            id: git2::Oid::from_str("1111111111111111111111111111111111111111").unwrap(),
            flags: stage << 12,
            flags_extended: 0,
            path: path.to_vec(),
        }
    }

    /// What the index has, looked for name by name.
    fn model(index: &Index, path: &[u8]) -> Spelled {
        let entries: Vec<IndexEntry> = index.iter().collect();
        let same = |one: &[u8], other: &[u8]| one.eq_ignore_ascii_case(other);
        // (the two bits of the stage, read here by themselves)
        let files = entries.iter().filter(|entry| entry.flags & 0x3000 == 0 && same(&entry.path, path));
        let ends = (1..=path.len()).rev().filter(|end| path[end - 1] == b'/');
        let spellings = |end: usize| {
            let below = entries.iter().filter(move |entry| entry.path.len() >= end);
            below.map(move |entry| &entry.path[..end]).filter(|folder| same(folder, &path[..end])).min()
        };
        Spelled {
            file: files.map(|entry| entry.path.clone()).min(),
            folder: ends.map(spellings).find_map(|folder| folder.map(<[u8]>::to_vec)),
        }
    }

    /// Numbers that look like chance and are the same in every run.
    struct Dice(u64);
    impl Dice {
        fn below(&mut self, end: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % end
        }

        /// (what stands beside A and Z, and letters that only Unicode folds)
        fn path(&mut self) -> Vec<u8> {
            const LETTERS: [&str; 10] = ["a", "A", "b", "B", "Z", "[", "`", "é", "É", "\u{212a}"];
            let parts = 1 + self.below(3);
            let parts: Vec<&str> = (0..parts).map(|_| LETTERS[self.below(LETTERS.len())]).collect();
            parts.join("/").into_bytes()
        }
    }

    /// The pass, a new table and one that is kept beside the edits of the index each say what the index has; also for the index of
    /// a repository that ignores capitals, whose entries are in another order in memory.
    #[test]
    fn a_pass_and_a_table_say_how_the_index_spells_a_name() {
        let top = std::env::temp_dir().join(format!("sgd-capitals-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let repo = Repository::init(&top).unwrap();
        repo.config().unwrap().set_bool("core.ignorecase", true).unwrap();
        let (mut dice, mut respelled, mut orders, mut remade) = (Dice(11), 0, 0, 0);
        for round in 0..150 {
            let file = top.join(".git/index");
            let _ = std::fs::remove_file(&file);
            let mut index = crate::object_id::Format::Sha1.open_index(&file).unwrap();
            for _ in 0..round % 40 {
                // (a file and a folder of one name push each other out)
                index.add(&entry(&dice.path(), [0, 0, 0, 1, 2, 3][dice.below(6)] as u16)).unwrap();
            }
            index.write().unwrap();
            let other = Repository::open(&top).unwrap().index().unwrap();
            let paths = |index: &Index| index.iter().map(|entry| (entry.path, entry.flags >> 12)).collect::<Vec<_>>();
            orders += usize::from(paths(&index) != paths(&other));
            let mut kept = Capitals { passes: PASSES, table: None };
            for step in 0..30 {
                let wanted = dice.path();
                let expected = model(&index, &wanted);
                let shown = String::from_utf8_lossy(&wanted).into_owned();
                let said = |spelled: Result<Spelled, Error>| spelled.unwrap();
                assert_eq!(said(by_a_pass(&index, &wanted)), expected, "round {round}, a pass for {shown}");
                assert_eq!(Table::of(&index).unwrap().spelled(&wanted), expected, "round {round}, a table for {shown}");
                if step == 0 || dice.below(3) > 0 {
                    let had = kept.table.is_some();
                    assert_eq!(
                        said(kept.spelled(&index, &wanted)),
                        expected,
                        "round {round}, step {step}, kept, {shown}"
                    );
                    remade += usize::from(had && kept.table.as_ref().is_some_and(|table| !table.has_lost_some));
                }
                if step == 0 {
                    assert_eq!(said(by_a_pass(&other, &wanted)), expected, "round {round}, the other order, {shown}");
                    assert_eq!(Table::of(&other).unwrap().spelled(&wanted), expected, "the other order, {shown}");
                }
                respelled += usize::from(expected.file.as_ref().is_some_and(|file| *file != wanted));
                respelled += usize::from(expected.below_known_folders(&wanted) != wanted);
                let text = String::from_utf8(wanted.clone()).unwrap();
                let before = index.len();
                match dice.below(4) {
                    0 => {
                        index.add(&entry(&wanted, 0)).unwrap();
                        kept.entered(before, &index, &wanted);
                    }
                    1 => {
                        // (what the write itself does: the entry goes under the name that the index has)
                        let name = expected.file.map_or(text, |file| String::from_utf8(file).unwrap());
                        index.remove_path(Path::new(&name)).unwrap();
                        kept.removed(before, &index);
                    }
                    2 if dice.below(4) == 0 => {
                        index.add(&entry(&dice.path(), 0)).unwrap();
                        // (an edit that nobody tells of is noticed by the number of entries)
                        if index.len() == before {
                            kept.forget();
                        }
                    }
                    _ => {}
                }
            }
        }
        assert!(
            respelled > 500 && orders > 50 && remade > 100,
            "{respelled} respelled, {orders} orders, {remade} kept"
        );
        std::fs::remove_dir_all(&top).unwrap();
    }
}
