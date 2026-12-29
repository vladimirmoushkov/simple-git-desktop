//! Names found whatever the capitals of A to Z in them, the way Git asks for a name with `core.ignorecase`. (No other letter
//! is folded: Git keeps `É` and `é` apart, and the Kelvin sign is no `k`.)
//!
//! A table has only the places of the names in the list that the caller has, 8 to 16 bytes for each name (1 MB for an index of
//! 100,000 files, 8 MB for one of a million). Copies of the names in small letters took twenty times as much, and longer to
//! make and to free than the rest of a status.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::OnceLock;

/// Places of names by their hash, in open slots. Of several spellings of a name it has the one that comes first by its bytes, as in
/// an index file, whatever the order they are put in. `name` gives the name at a place, always the same one.
pub(crate) struct FoldedNames {
    slots: Vec<u32>,
    count: usize,
    /// Each table has a key of its own: nobody can make names that all come to one slot.
    keys: RandomState,
}

/// (an index has room for fewer entries than a u32 counts)
const FREE: u32 = u32::MAX;

impl FoldedNames {
    /// A table for so many names. (It grows for more.)
    pub fn with_room_for(names: usize) -> FoldedNames {
        FoldedNames { slots: vec![FREE; (names * 2).next_power_of_two().max(2)], count: 0, keys: RandomState::new() }
    }

    fn first_slot(&self, name: &[u8]) -> usize {
        let mut hasher = self.keys.build_hasher();
        for part in name.chunks(8) {
            let mut word = [0; 8];
            word[..part.len()].copy_from_slice(part);
            word.make_ascii_lowercase();
            hasher.write_u64(u64::from_le_bytes(word));
        }
        hasher.write_usize(name.len());
        hasher.finish() as usize & (self.slots.len() - 1)
    }

    /// The slot of the name, or the free one it would come to. (Half of them are free: there is an end.)
    fn slot_of<'n>(&self, wanted: &[u8], name: impl Fn(u32) -> &'n [u8]) -> Result<usize, usize> {
        let mut slot = self.first_slot(wanted);
        loop {
            match self.slots[slot] {
                FREE => return Err(slot),
                place if name(place).eq_ignore_ascii_case(wanted) => return Ok(slot),
                _ => slot = (slot + 1) & (self.slots.len() - 1),
            }
        }
    }

    /// The place of the name, in whatever capitals.
    pub fn find<'n>(&self, wanted: &[u8], name: impl Fn(u32) -> &'n [u8]) -> Option<u32> {
        self.slot_of(wanted, name).ok().map(|slot| self.slots[slot])
    }

    /// Puts in the name at `place`. The place that had it before, in these capitals or others, if one did.
    pub fn put<'n>(&mut self, place: u32, name: impl Fn(u32) -> &'n [u8]) -> Option<u32> {
        if (self.count + 1) * 2 > self.slots.len() {
            let more = vec![FREE; self.slots.len() * 2];
            let before = std::mem::replace(&mut self.slots, more);
            for place in before.into_iter().filter(|place| *place != FREE) {
                let (Ok(slot) | Err(slot)) = self.slot_of(name(place), &name);
                self.slots[slot] = place;
            }
        }
        match self.slot_of(name(place), &name) {
            Ok(slot) => {
                let other = self.slots[slot];
                if name(place) < name(other) {
                    self.slots[slot] = place;
                }
                Some(other)
            }
            Err(slot) => {
                self.slots[slot] = place;
                self.count += 1;
                None
            }
        }
    }
}

/// The folders above the paths of a list.
pub(crate) struct Folders {
    names: FoldedNames,
    /// A path below the folder, and how much of it is the folder's name with its slash.
    all: Vec<(u32, u32)>,
}

/// `path` gives the paths by their places, here and for each question the same ones.
impl Folders {
    pub fn of<'n>(count: u32, path: impl Fn(u32) -> &'n [u8]) -> Folders {
        let mut folders = Folders { names: FoldedNames::with_room_for(0), all: Vec::new() };
        let mut last: &[u8] = b"";
        for place in 0..count {
            folders.add(place, last, &path);
            last = path(place);
        }
        folders
    }

    /// Those of the path at `place`. A list in order has the paths of a folder beside each other: the folders of `last`, the path
    /// before, are known.
    pub fn add<'n>(&mut self, place: u32, last: &[u8], path: impl Fn(u32) -> &'n [u8]) {
        let new = path(place);
        let known = new.iter().zip(last).take_while(|(one, other)| one == other).count();
        for at in (known..new.len()).filter(|at| new[*at] == b'/') {
            let number = self.all.len() as u32;
            self.all.push((place, at as u32 + 1));
            let all = &self.all;
            self.names.put(number, |at| name_in(all, at, &path));
        }
    }

    /// The folder of this name, which has the slash at its end.
    pub fn find<'n>(&self, folder: &[u8], path: impl Fn(u32) -> &'n [u8]) -> Option<&'n [u8]> {
        let name = |at| name_in(&self.all, at, &path);
        self.names.find(folder, name).map(name)
    }
}

fn name_in<'n>(all: &[(u32, u32)], at: u32, path: impl Fn(u32) -> &'n [u8]) -> &'n [u8] {
    let (place, end) = all[at as usize];
    &path(place)[..end as usize]
}

/// The names of a list of paths that stays as it is (an index that was read), and those of the folders above them.
pub(crate) struct FoldedPaths {
    files: FoldedNames,
    /// Two places of one name that are spelled in two ways; for each spelling there is such a pair.
    respelled: Vec<(u32, u32)>,
    folders: OnceLock<Folders>,
}

/// `path` as above.
impl FoldedPaths {
    pub fn of<'n>(count: u32, path: impl Fn(u32) -> &'n [u8]) -> FoldedPaths {
        let mut files = FoldedNames::with_room_for(count as usize);
        let mut respelled = Vec::new();
        for place in 0..count {
            if let Some(other) = files.put(place, &path)
                && path(other) != path(place)
            {
                respelled.push((other, place));
            }
        }
        FoldedPaths { files, respelled, folders: OnceLock::new() }
    }

    /// The place of the path with this name: the first one of the spelling that comes first by its bytes.
    pub fn file<'n>(&self, wanted: &[u8], path: impl Fn(u32) -> &'n [u8]) -> Option<u32> {
        self.files.find(wanted, path)
    }

    /// The paths of which there is another spelling, in the order of the list.
    pub fn with_other_spellings(&self) -> impl Iterator<Item = u32> {
        let places: std::collections::BTreeSet<u32> =
            self.respelled.iter().flat_map(|(one, other)| [*one, *other]).collect();
        places.into_iter()
    }

    /// Whether a path is below the folder of this name (without a slash at its end).
    pub fn is_below<'n>(&self, folder: &[u8], count: u32, path: impl Fn(u32) -> &'n [u8]) -> bool {
        let folders = self.folders.get_or_init(|| Folders::of(count, &path));
        folders.find(&[folder, b"/"].concat(), path).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeSet, HashMap};

    /// What tables of names in small letters answered: each with the place of its first spelling, in the order of an index file.
    struct Model {
        files: HashMap<Vec<u8>, u32>,
        respelled: BTreeSet<u32>,
    }

    impl Model {
        fn of(paths: &[Vec<u8>]) -> Model {
            let mut files = HashMap::new();
            let mut spellings: HashMap<Vec<u8>, BTreeSet<&[u8]>> = HashMap::new();
            let mut in_order: Vec<(&Vec<u8>, u32)> = paths.iter().zip(0..).collect();
            in_order.sort();
            for (path, place) in in_order {
                files.entry(path.to_ascii_lowercase()).or_insert(place);
                spellings.entry(path.to_ascii_lowercase()).or_default().insert(path);
            }
            let first_of = |spelling: &[u8]| paths.iter().position(|path| path == spelling).unwrap() as u32;
            let several = spellings.values().filter(|spellings| spellings.len() > 1);
            Model { files, respelled: several.flatten().map(|spelling| first_of(spelling)).collect() }
        }

        fn is_below(&self, folder: &[u8]) -> bool {
            let folder = [folder, b"/"].concat().to_ascii_lowercase();
            self.files.keys().any(|path| path.starts_with(&folder))
        }
    }

    /// Numbers that look like chance and are the same in every run.
    struct Dice(u64);
    impl Dice {
        fn below(&mut self, end: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % end
        }
    }

    fn compare(paths: &[Vec<u8>], questions: &[Vec<u8>], count: &mut (usize, usize, usize)) {
        let path = |place: u32| paths[place as usize].as_slice();
        let (table, model) = (FoldedPaths::of(paths.len() as u32, path), Model::of(paths));
        let shown = |path: &[u8]| String::from_utf8_lossy(path).into_owned();
        for wanted in paths.iter().chain(questions) {
            let (found, below) = (table.file(wanted, path), table.is_below(wanted, paths.len() as u32, path));
            assert_eq!(found, model.files.get(&wanted.to_ascii_lowercase()).copied(), "{}", shown(wanted));
            assert_eq!(below, model.is_below(wanted), "below {}", shown(wanted));
            count.0 += usize::from(found.is_some_and(|place| path(place) != wanted));
            count.1 += usize::from(below);
        }
        // (a path that is there several times over, as in a conflict, is named by each of its places)
        let named: BTreeSet<&[u8]> = table.with_other_spellings().map(path).collect();
        assert_eq!(named, model.respelled.iter().map(|place| path(*place)).collect());
        count.2 += named.len();
    }

    /// Short names of few letters, in many folders: most lists have names and folders in several spellings, files and folders of
    /// one name, and names that are there twice, as the stages of a conflict are.
    #[test]
    fn the_table_answers_as_names_in_small_letters_do() {
        // (what stands beside A and Z, letters that only Unicode folds, and bytes that are no text)
        let letters: [&[u8]; 14] = [
            b"a",
            b"A",
            b"b",
            b"B",
            b"z",
            b"Z",
            b"@",
            b"[",
            b"`",
            b"{",
            "é".as_bytes(),
            "É".as_bytes(),
            "\u{212a}".as_bytes(),
            b"\xc1",
        ];
        let mut dice = Dice(7);
        let mut path = |parts: usize| -> Vec<u8> {
            let mut part =
                || (0..1 + dice.below(2)).flat_map(|_| letters[dice.below(letters.len())]).copied().collect();
            (0..parts).map(|_| part()).collect::<Vec<Vec<u8>>>().join(&b'/')
        };
        let mut count = (0, 0, 0);
        for round in 0..1600 {
            let mut paths: Vec<Vec<u8>> = (0..round % 60).map(|at| path(1 + at % 3)).collect();
            if round % 3 != 0 {
                paths.sort();
            }
            if round % 2 == 0 {
                paths = paths.iter().flat_map(|path| vec![path.clone(); 1 + path.len() % 3]).collect();
            }
            let questions: Vec<Vec<u8>> = (0..60).map(|at| path(1 + at % 3)).collect();
            compare(&paths, &questions, &mut count);
        }
        assert!(count.0 > 1000 && count.1 > 1000 && count.2 > 1000, "too few cases: {count:?}");
    }

    /// Longer than a word of the hash, and different at each place of it.
    #[test]
    fn a_long_name_is_found_by_every_letter_of_it() {
        let name = b"some/folder/with a long name.txt".to_vec();
        for at in 0..name.len() {
            let (mut other, mut capital) = (name.clone(), name.clone());
            other[at] = b'#';
            capital[at] = capital[at].to_ascii_uppercase();
            compare(std::slice::from_ref(&name), &[other, capital, name[..at].to_vec()], &mut (0, 0, 0));
        }
        compare(&[], &[name, Vec::new()], &mut (0, 0, 0));
    }

    /// As many names as the table was made for, all with the same letters but for one.
    #[test]
    fn a_full_table_finds_its_last_name() {
        let paths: Vec<Vec<u8>> = (0..4096).map(|at| format!("Folder/{at:04}").into_bytes()).collect();
        let questions = [b"folder/4095".to_vec(), b"folder/4096".to_vec(), b"FOLDER".to_vec()];
        compare(&paths, &questions, &mut (0, 0, 0));
    }
}
