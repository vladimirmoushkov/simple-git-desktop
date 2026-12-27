//! Looking up a name in an index (libgit2, patch 102): in the sorted list of the entries at first, and in a map once many
//! names were asked for. Every lookup has to get the answer it got when the map was made with the reading. This is a program
//! of its own because it sets what counts for the whole process.

#[path = "common/allocator.rs"]
mod allocator;

use std::ffi::{CStr, CString, c_char, c_int};
use std::sync::Mutex;

struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Entry {
    times: [u32; 4],
    numbers: [u32; 6],
    kind: u8,
    id: [u8; 32],
    flags: u16,
    flags_extended: u16,
    path: *const c_char,
}

type Raw = *mut std::ffi::c_void;

unsafe extern "C" {
    /// After how many lookups the map is made: below zero by the number of entries, zero at the reading (`index.c`).
    static mut git_index__map_after: c_int;
    fn git_index__names_are_mapped(index: Raw) -> c_int;
    fn git_index_new(index: *mut Raw) -> c_int;
    fn git_index_free(index: Raw);
    fn git_index__read_buffer(index: Raw, bytes: *const c_char, length: usize) -> c_int;
    fn git_index_set_caps(index: Raw, caps: c_int) -> c_int;
    fn git_index_get_bypath(index: Raw, path: *const c_char, stage: c_int) -> *const Entry;
    fn git_index_get_byindex(index: Raw, at: usize) -> *const Entry;
    fn git_index_entrycount(index: Raw) -> usize;
    fn git_index_add(index: Raw, entry: *const Entry) -> c_int;
    fn git_index_remove(index: Raw, path: *const c_char, stage: c_int) -> c_int;
    fn git_index_iterator_new(iterator: *mut Raw, index: Raw) -> c_int;
    fn git_index_iterator_free(iterator: Raw);
}

/// (what counts for the process is set by one test at a time)
static ALONE: Mutex<()> = Mutex::new(());

struct Index(Raw);

impl Index {
    /// The index in `file`, with the map made after so many lookups; the setting comes after the reading, as in a
    /// repository. The error of a file that is refused.
    fn read(file: &[u8], map_after: c_int, ignore_case: bool) -> (Index, c_int) {
        git2::Oid::hash_object(git2::ObjectType::Blob, b"").unwrap(); // (libgit2 is set up)
        let mut raw = std::ptr::null_mut();
        let ended = [file, b"\0"].concat();
        // SAFETY: the pointers are to live values; the zero after the content is what the reading asks for
        unsafe {
            git_index__map_after = map_after;
            assert_eq!(git_index_new(&mut raw), 0);
            let read = git_index__read_buffer(raw, ended.as_ptr().cast(), file.len());
            assert_eq!(git_index_set_caps(raw, c_int::from(ignore_case)), 0);
            (Index(raw), read)
        }
    }

    fn is_mapped(&self) -> bool {
        // SAFETY: the index lives
        unsafe { git_index__names_are_mapped(self.0) != 0 }
    }

    fn ask(&self, name: &str, stage: c_int) -> Option<String> {
        let name = CString::new(name).unwrap();
        // SAFETY: as above; the entry is read before the index changes
        unsafe { git_index_get_bypath(self.0, name.as_ptr(), stage).as_ref().map(shown) }
    }

    fn all(&self) -> Vec<String> {
        // SAFETY: as above
        unsafe { (0..git_index_entrycount(self.0)).map(|at| shown(&*git_index_get_byindex(self.0, at))).collect() }
    }

    fn add(&self, name: &str, stage: u16, id: u8) -> c_int {
        let name = CString::new(name).unwrap();
        let numbers = [0, 0, 0o100644, 0, 0, 1];
        let entry = Entry {
            times: [1; 4],
            numbers,
            kind: 1,
            id: [id; 32],
            flags: stage << 12,
            flags_extended: 0,
            path: name.as_ptr(),
        };
        // SAFETY: as above
        unsafe { git_index_add(self.0, &entry) }
    }

    fn remove(&self, name: &str, stage: c_int) -> c_int {
        let name = CString::new(name).unwrap();
        // SAFETY: as above
        unsafe { git_index_remove(self.0, name.as_ptr(), stage) }
    }

    fn ignore_case(&self, on: bool) {
        // SAFETY: as above
        unsafe { assert_eq!(git_index_set_caps(self.0, c_int::from(on)), 0) };
    }
}

impl Drop for Index {
    fn drop(&mut self) {
        // SAFETY: nothing holds it any more
        unsafe { git_index_free(self.0) };
    }
}

fn shown(entry: &Entry) -> String {
    // SAFETY: an entry of an index has a name
    let name = unsafe { CStr::from_ptr(entry.path) }.to_str().unwrap();
    format!("{name} {} {:02x}", entry.flags >> 12 & 3, entry.id[0])
}

/// An index file with these entries (name, stage, a byte for the id), in this order.
fn file(entries: &[(String, u16, u8)]) -> Vec<u8> {
    use sha1::Digest;
    let mut out = [b"DIRC".as_slice(), &2u32.to_be_bytes(), &(entries.len() as u32).to_be_bytes()].concat();
    for (name, stage, id) in entries {
        let begun = out.len();
        for word in [1, 2, 3, 4, 5, 6, 0o100644, 7, 8, 9u32] {
            out.extend(word.to_be_bytes());
        }
        out.extend([*id; 20]);
        out.extend((stage << 12 | name.len() as u16).to_be_bytes());
        out.extend(name.as_bytes());
        out.resize(begun + (out.len() - begun) / 8 * 8 + 8, 0);
    }
    out.extend(sha1::Sha1::digest(&out));
    out
}

fn name(random: &mut Random) -> String {
    let parts = ["a", "A", "b", "a.txt", "A.TXT", "a-b", "ab", "aB", "z", "Z0"];
    let depth = 1 + random.below(3);
    (0..depth).map(|_| parts[random.below(parts.len())]).collect::<Vec<_>>().join("/")
}

/// Random indexes, also with conflicts, and where capitals count also out of order, read in three ways: with the map at once,
/// never, and after a few lookups. Lookups, adds and removes in the same order get the same answers. Under
/// `core.ignoreCase` the setting is also turned off and on again, as it is for writing a tree.
#[test]
fn every_lookup_gets_the_answer_of_an_index_with_the_map() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (mut in_list, mut mapped_later, mut found, mut odd) = (0, 0, 0, 0);
    for seed in 0..6_000u64 {
        let mut random = Random(seed * 7919 + 1);
        let mut entries: Vec<(String, u16, u8)> = (0..random.below(40))
            .map(|_| {
                (
                    name(&mut random),
                    if random.below(4) == 0 { 1 + random.below(3) as u16 } else { 0 },
                    random.below(256) as u8,
                )
            })
            .collect();
        let ignore_case = random.below(2) == 0;
        // (a disk that ignores capitals holds each name once)
        if ignore_case {
            let mut there = std::collections::HashSet::new();
            entries.retain(|(name, stage, _)| there.insert((name.to_ascii_lowercase(), *stage)));
        }
        let shape = if ignore_case { 2 } else { random.below(8) };
        // (0: as it comes, 1: sorted with doubled names, the others: as Git writes it)
        if shape > 0 {
            entries.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
        }
        if shape > 1 {
            entries.dedup_by(|a, b| (&a.0, a.1) == (&b.0, b.1));
        }
        odd += usize::from(shape < 2);
        let bytes = file(&entries);
        let ways = [0, c_int::MAX, 1 + random.below(12) as c_int]
            .map(|after| (after, Index::read(&bytes, after, ignore_case)));
        let mut said: Vec<Vec<String>> = Vec::new();
        for (after, (index, read)) in &ways {
            // SAFETY: the tests take turns
            unsafe { git_index__map_after = *after };
            let begun_in_list = !index.is_mapped();
            assert!(*after != 0 || !begun_in_list);
            let mut random = Random(seed * 31 + 5);
            let mut answers = vec![read.to_string(), index.all().join("|")];
            for _ in 0..40 {
                let (name, stage) = (name(&mut random), random.below(4));
                answers.push(match random.below(12) {
                    0 => format!("add {}", index.add(&name, stage as u16, random.below(256) as u8)),
                    1 => format!("remove {}", index.remove(&name, stage as c_int)),
                    2 if ignore_case && random.below(4) == 0 => {
                        index.ignore_case(false);
                        index.ignore_case(true);
                        "off and on".to_string()
                    }
                    _ => format!("{name} {stage}: {:?}", index.ask(&name, stage as c_int)),
                });
            }
            answers.push(index.all().join("|"));
            in_list += usize::from(begun_in_list && !index.is_mapped());
            mapped_later += usize::from(begun_in_list && index.is_mapped());
            found += answers.iter().filter(|answer| answer.contains("Some")).count();
            said.push(answers);
        }
        for other in &said[1..] {
            let differs = said[0].iter().zip(other).position(|(a, b)| a != b);
            let at = differs.map(|at| (at, &said[0][at], &other[at]));
            assert_eq!(at, None, "seed {seed}, shape {shape}, ignore case {ignore_case}: {entries:?}");
        }
    }
    println!("{in_list} stayed in the list, {mapped_later} got the map later, {found} names found, {odd} odd files");
    assert!(in_list > 1_000 && mapped_later > 1_000 && found > 10_000 && odd > 500);
}

/// Several threads ask one index that nobody changes, while one of them makes the map.
#[test]
fn many_threads_ask_while_the_map_is_made() {
    struct Shared(Index);
    // SAFETY: the threads only look names up, which is what this test is about
    unsafe impl Sync for Shared {}
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let entries: Vec<_> = (0..4_000).map(|n| (format!("d{:02}/f{n:05}", n / 100), 0, (n % 251) as u8)).collect();
    let bytes = file(&entries);
    for round in 0..200 {
        let (index, read) = Index::read(&bytes, 1 + round * 13, round % 2 == 1);
        assert_eq!(read, 0);
        assert!(!index.is_mapped());
        let shared = &Shared(index);
        let entries = &entries;
        std::thread::scope(|scope| {
            for thread in 0..8usize {
                scope.spawn(move || {
                    for turn in 0..1_000 {
                        let (name, _, id) = &entries[(turn * 37 + thread * 501) % entries.len()];
                        assert_eq!(shared.0.ask(name, 0), Some(format!("{name} 0 {id:02x}")));
                        assert_eq!(shared.0.ask(name, 2), None);
                    }
                });
            }
        });
        assert!(shared.0.is_mapped(), "round {round}");
    }
}

/// By itself the map comes with the number of lookups, and never for an index that is asked for few names.
#[test]
fn the_map_is_made_when_many_names_are_looked_up() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let entries: Vec<_> = (0..4_000).map(|n| (format!("f{n:05}"), 0, 1)).collect();
    let (index, _) = Index::read(&file(&entries), -1, false);
    for (name, ..) in &entries[..100] {
        assert!(index.ask(name, 0).is_some());
    }
    assert!(!index.is_mapped());
    for (name, ..) in &entries {
        assert!(index.ask(name, 0).is_some());
    }
    assert!(index.is_mapped());
}

/// When memory runs out, an add leaves the index as it was (patch 111): with every piece of memory refused in turn, for lists of
/// many lengths, in the list and in the map, also where the new name takes the place of a file or of a folder, and while somebody
/// goes through the entries.
#[test]
fn without_memory_an_add_leaves_the_index_as_it_was() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let first = ["both", "file", "folder/a", "folder/b/c", "folder/d"];
    let adds = [("zz", 0), ("file/under/it", 1), ("folder", 3), ("both", 0)];
    let (mut refused, mut added) = (0, 0);
    let ways = (0..adds.len() * 4).map(|way| (adds[way / 4], way & 1 == 1, way & 2 == 2));
    for ((new, pushed_out), is_mapped, is_read) in ways {
        for more in 0..40 {
            let names = first.iter().map(|name| name.to_string()).chain((0..more).map(|n| format!("n{n:04}")));
            let bytes = file(&names.clone().map(|name| (name, 0, 1)).collect::<Vec<_>>());
            for piece in 1.. {
                let (index, error) = Index::read(&bytes, if is_mapped { 0 } else { c_int::MAX }, false);
                assert_eq!(error, 0);
                let mut reader = std::ptr::null_mut();
                if is_read {
                    // SAFETY: the index lives longer than what goes through its entries
                    assert_eq!(unsafe { git_index_iterator_new(&mut reader, index.0) }, 0);
                }
                let before = index.all();
                let (error, refusal) = allocator::without_piece(piece, None, || true, || index.add(new, 0, 2));
                let what = format!("{new}, {more} more, map {is_mapped}, reader {is_read}, piece {piece}");
                let after = index.all();
                if error < 0 {
                    assert!(refusal.is_some(), "{what}");
                    assert_eq!(after, before, "{what}");
                } else {
                    let is_new = usize::from(!before.iter().any(|entry| entry.starts_with(&format!("{new} "))));
                    assert_eq!(after.len(), before.len() + is_new - pushed_out, "{what}");
                    assert!(after.contains(&format!("{new} 0 02")), "{what}");
                }
                for entry in &after {
                    let (name, _) = entry.split_once(' ').unwrap();
                    assert_eq!(index.ask(name, 0).as_ref(), Some(entry), "{what}");
                }
                if !reader.is_null() {
                    // SAFETY: as above
                    unsafe { git_index_iterator_free(reader) };
                }
                if refusal.is_none() {
                    added += 1;
                    break;
                }
                refused += 1;
            }
        }
    }
    println!("EVIDENCE|{added} adds, {refused} pieces of memory refused, one at a time");
    assert!(refused > added);
}
