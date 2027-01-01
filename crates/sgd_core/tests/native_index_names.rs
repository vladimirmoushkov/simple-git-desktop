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
    /// With the number of the format of `git_oid_t`.
    fn git_index_new_ext(index: *mut Raw, options: *const [c_int; 2]) -> c_int;
    fn git_index_free(index: Raw);
    fn git_index__read_buffer(index: Raw, bytes: *const c_char, length: usize) -> c_int;
    fn git_index_set_caps(index: Raw, caps: c_int) -> c_int;
    fn git_index_get_bypath(index: Raw, path: *const c_char, stage: c_int) -> *const Entry;
    fn git_index_get_byindex(index: Raw, at: usize) -> *const Entry;
    fn git_index_entrycount(index: Raw) -> usize;
    fn git_index_add(index: Raw, entry: *const Entry) -> c_int;
    fn git_index_remove(index: Raw, path: *const c_char, stage: c_int) -> c_int;
    fn git_index_conflict_remove(index: Raw, path: *const c_char) -> c_int;
    fn git_index__edit(
        index: Raw,
        gone: *const *const c_char,
        gone_length: usize,
        come: *const *const Entry,
        come_length: usize,
    ) -> c_int;
    fn git_index_write(index: Raw) -> c_int;
    fn git_index_iterator_new(iterator: *mut Raw, index: Raw) -> c_int;
    fn git_index_iterator_free(iterator: Raw);
    /// How many threads can be started for the number at the end of an index file.
    static mut git_index__checksum_threads_to_be_had: c_int;
    fn git_index__set_path(index: Raw, path: *const c_char, moved: c_int) -> c_int;
    fn git_index__write_into(
        index: Raw,
        room: Option<extern "C" fn(usize, *mut std::ffi::c_void) -> *mut std::ffi::c_void>,
        payload: *mut std::ffi::c_void,
        written: *mut usize,
    ) -> c_int;
}

/// (what counts for the process is set by one test at a time)
static ALONE: Mutex<()> = Mutex::new(());

struct Index(Raw);

impl Index {
    /// The index in `file`, with the map made after so many lookups; the setting comes after the reading, as in a
    /// repository. The error of a file that is refused.
    fn read(file: &[u8], map_after: c_int, ignore_case: bool) -> (Index, c_int) {
        Index::read_as(git2::ObjectFormat::Sha1, file, map_after, ignore_case)
    }

    fn read_as(format: git2::ObjectFormat, file: &[u8], map_after: c_int, ignore_case: bool) -> (Index, c_int) {
        git2::Oid::hash_object(git2::ObjectType::Blob, b"").unwrap(); // (libgit2 is set up)
        let mut raw = std::ptr::null_mut();
        let ended = [file, b"\0"].concat();
        let options = [1, if format == git2::ObjectFormat::Sha1 { 1 } else { 2 }];
        // SAFETY: the pointers are to live values; the zero after the content is what the reading asks for
        unsafe {
            git_index__map_after = map_after;
            assert_eq!(git_index_new_ext(&mut raw, &options), 0);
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

/// Names that differ in capitals only: after every removal, by the name in any spelling and in any order, each entry that
/// stays is found, and nothing else.
#[test]
fn names_that_count_as_equal_stay_found_when_one_of_them_goes() {
    let _alone = ALONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let spellings = ["dir/AB", "dir/Ab", "dir/aB", "dir/ab"];
    let entries: Vec<_> = std::iter::once("dir/0")
        .chain(spellings)
        .chain(["dir/zz"])
        .enumerate()
        .map(|(at, name)| (name.to_string(), 0, at as u8 + 1))
        .collect();
    let bytes = file(&entries);
    for map_after in [0, 2, c_int::MAX] {
        for order in 0..256usize {
            let (index, read) = Index::read(&bytes, map_after, true);
            assert_eq!(read, 0);
            for turn in 0..4 {
                let asked = spellings[order >> (2 * turn) & 3];
                assert_eq!(index.remove(asked, 0), 0, "map after {map_after}, order {order}, turn {turn}");
                let stays = index.all();
                assert_eq!(stays.len(), 5 - turn);
                for name in spellings.into_iter().chain(["dir/0", "dir/zz"]) {
                    let found = index.ask(name, 0);
                    let there = stays.iter().any(|entry| entry.split(' ').next().unwrap().eq_ignore_ascii_case(name));
                    assert_eq!(found.is_some(), there, "{name}: map after {map_after}, order {order}, turn {turn}");
                    assert!(found.is_none_or(|found| stays.contains(&found)), "{name} is found and is not in the list");
                }
            }
            assert_eq!(index.add("dir/aB", 0, 9), 0);
            assert_eq!(index.ask("dir/AB", 0).as_deref(), Some("dir/aB 0 09"));
        }
    }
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

/// An index file of either format with these entries (name, stage, a byte for the id, the extended flags), in this order, and what
/// comes after them.
fn file_with(format: git2::ObjectFormat, entries: &[(String, u16, u8, u16)], after: &[u8]) -> Vec<u8> {
    use sha1::Digest;
    let is_sha1 = format == git2::ObjectFormat::Sha1;
    let version = if entries.iter().any(|entry| entry.3 != 0) { 3u32 } else { 2 };
    let mut out = [b"DIRC".as_slice(), &version.to_be_bytes(), &(entries.len() as u32).to_be_bytes()].concat();
    for (name, stage, id, extended) in entries {
        let begun = out.len();
        for word in [1, 2, 3, 4, 5, 6, 0o100644, 7, 8, u32::from(*id)] {
            out.extend(word.to_be_bytes());
        }
        out.extend(vec![*id; if is_sha1 { 20 } else { 32 }]);
        let is_extended = if *extended != 0 { 0x4000 } else { 0 };
        out.extend((stage << 12 | is_extended | name.len().min(0xfff) as u16).to_be_bytes());
        if *extended != 0 {
            out.extend(extended.to_be_bytes());
        }
        out.extend(name.as_bytes());
        out.resize(begun + (out.len() - begun) / 8 * 8 + 8, 0);
    }
    out.extend(after);
    let number = if is_sha1 { sha1::Sha1::digest(&out).to_vec() } else { sha2::Sha256::digest(&out).to_vec() };
    out.extend(number);
    out
}

fn extension(name: &[u8; 4], content: &[u8]) -> Vec<u8> {
    [name.as_slice(), &(content.len() as u32).to_be_bytes(), content].concat()
}

/// The file that is made in memory first (patch 119) is, byte for byte, the one that is written piece by piece, and its bytes are
/// those that the caller gets: random indexes of both formats and of versions 2, 3 and 4, with long paths, conflicts, extended flags
/// and each extension that is written back, small ones and some that have a thread for the number at the end, or would if there was one.
#[test]
fn an_index_made_in_memory_first_is_the_file_that_was_always_written() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let folder = common_folder("index_in_memory");
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let (mut versions, mut started) = ([0; 5], 0);
    for round in 0..240 {
        let format = [git2::ObjectFormat::Sha1, git2::ObjectFormat::Sha256][round % 2];
        let count = [0, 1, 2, 40, 700, 6000][round / 2 % 6];
        let mut entries: Vec<(String, u16, u8, u16)> = Vec::new();
        for at in 0..count {
            let long = if random.below(300) == 0 { "l".repeat(random.below(5000)) } else { String::new() };
            let name = format!("{}/{at:05}é{long}", name(&mut random));
            let (id, extended) = (random.below(255) as u8 + 1, [0, 0, 0x4000, 0x2000][random.below(4)]);
            match random.below(20) {
                0 => entries.extend((1..=3).map(|stage| (name.clone(), stage, id, 0))),
                _ => entries.push((name, 0, id, if round % 3 == 0 { extended } else { 0 })),
            }
        }
        entries.sort();
        let id = vec![7u8; if round % 2 == 0 { 20 } else { 32 }];
        let mut after = Vec::new();
        if round % 5 < 2 {
            after.extend(extension(b"TREE", &[format!("\0{} 0\n", entries.len()).as_bytes(), &id].concat()));
        }
        if round % 7 < 2 {
            after.extend(extension(b"NAME", b"old name\0one\0\0"));
        }
        if round % 4 == 1 {
            let undone = [b"undone\x00100644\x00100755\x00120000\x00".as_slice(), &id, &id, &id].concat();
            after.extend(extension(b"REUC", &undone.repeat(1 + random.below(300))));
        }
        if round % 11 == 3 {
            after.extend(extension(b"UNTR", b"of another program"));
        }
        let bytes = file_with(format, &entries, &after);
        let version_4 = round % 8 >= 5;
        let threads = [0, 9][random.below(2)];
        let written = |to: &str, in_memory: bool, threads: c_int| {
            let path = folder.join(to);
            std::fs::write(&path, b"the old one").unwrap();
            let mut index = git2::Index::new_ext(format).unwrap();
            index.read_from(&mut bytes.clone()).unwrap();
            index.set_path(&path, true).unwrap();
            if version_4 {
                index.set_version(4).unwrap();
            }
            let mut made = b"not empty".to_vec();
            // (counted from here on: the reading has a thread too)
            // SAFETY: the tests of this program that write an index have the lock
            unsafe { git_index__checksum_threads_to_be_had = threads };
            if in_memory {
                assert!(index.write_into(&mut made).unwrap(), "round {round}");
            } else {
                index.write().unwrap();
            }
            assert!(!folder.join(format!("{to}.lock")).exists());
            let had = threads - unsafe { git_index__checksum_threads_to_be_had };
            unsafe { git_index__checksum_threads_to_be_had = c_int::MAX };
            (std::fs::read(&path).unwrap(), made, had)
        };
        let (as_always, ..) = written("one", false, 9);
        let (file, made, had) = written("two", true, threads);
        assert!(file == as_always, "round {round}: another file");
        assert!(made == file, "round {round}: other bytes than the file");
        versions[as_always[7] as usize] += 1;
        started += had;
        assert!(had <= 1 && (had == 0 || file.len() > 200 * 1024), "round {round}: {had} for {}", file.len());
    }
    println!("EVIDENCE|versions 2, 3, 4: {:?}, with a thread: {started}", &versions[2..]);
    assert!(versions[2..].iter().all(|count| *count > 20) && started > 10, "{versions:?}, {started}");
    std::fs::remove_dir_all(&folder).unwrap();
}

/// Each piece of memory that the writing asks for is refused in turn, and the block for the file too: the old file stays and no
/// lock, or the new one is there, whole. Also where the entries are kept in the order of `core.ignoreCase`.
#[test]
fn without_memory_the_index_is_the_old_file_or_the_new_one() {
    extern "C" fn room(size: usize, payload: *mut std::ffi::c_void) -> *mut std::ffi::c_void {
        // SAFETY: the payload is the block below, which outlives the call
        let block = unsafe { &mut *payload.cast::<Option<Vec<u8>>>() };
        block.as_mut().map_or(std::ptr::null_mut(), |block| {
            block.reserve_exact(size);
            block.as_mut_ptr().cast()
        })
    }
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let folder = common_folder("index_without_memory");
    let path = folder.join("index");
    let c_path = CString::new(path.to_str().unwrap()).unwrap();
    let (mut refused, mut written) = (0, 0);
    for (count, ignore_case, has_room) in
        [30, 6000].into_iter().flat_map(|count| [(count, false, true), (count, true, true), (count, false, false)])
    {
        let mut names: Vec<String> = (0..count).map(|at| format!("{}/n{at:05}", ["a", "B", "c"][at % 3])).collect();
        names.sort();
        let new = file(&names.iter().map(|name| (name.clone(), 0, 1)).collect::<Vec<_>>());
        for piece in 1.. {
            std::fs::write(&path, b"the old one").unwrap();
            let (index, error) = Index::read(&new, c_int::MAX, ignore_case);
            assert_eq!(error, 0);
            // SAFETY: the pointers are to live values
            assert_eq!(unsafe { git_index__set_path(index.0, c_path.as_ptr(), 1) }, 0);
            let mut block = has_room.then(Vec::<u8>::new);
            let mut used = 0;
            let payload = (&raw mut block).cast();
            let write = || unsafe { git_index__write_into(index.0, Some(room), payload, &mut used) };
            let (error, refusal) = allocator::without_piece(piece, None, || true, write);
            let what = format!("{count} entries, capitals {ignore_case}, a block {has_room}, piece {piece}");
            let left = std::fs::read(&path).unwrap();
            assert!(!folder.join("index.lock").exists(), "{what}");
            if error < 0 {
                assert!(refusal.is_some(), "{what}");
                assert!(left == b"the old one", "{what}");
            } else {
                assert!(left == new, "{what}");
                assert!(used == 0 || used == new.len(), "{what}: {used}");
                assert!(has_room || used == 0, "{what}");
                assert!(refusal.is_some() || !has_room || used == new.len(), "{what}");
            }
            if refusal.is_none() {
                written += 1;
                break;
            }
            refused += 1;
        }
    }
    println!("EVIDENCE|{written} written, {refused} pieces of memory refused, one at a time");
    assert!(refused > written);
    std::fs::remove_dir_all(&folder).unwrap();
}

/// A list is sorted all the same when memory runs out: with each piece refused in turn and with all of them, the order is that of a
/// list that had memory, equal ones stay in the order they had, and no error is left behind.
#[test]
fn a_list_is_sorted_all_the_same_when_memory_runs_out() {
    #[repr(C)]
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct Item {
        key: u32,
        place: u32,
    }
    extern "C" fn compare(a: *const Item, b: *const Item, _: Raw) -> c_int {
        // SAFETY: the list holds pointers to the items below, which outlive the sort
        unsafe { (*a).key.cmp(&(*b).key) as c_int }
    }
    unsafe extern "C" {
        fn git__tsort_r(
            list: *mut *const Item,
            length: usize,
            compare: extern "C" fn(*const Item, *const Item, Raw) -> c_int,
            payload: Raw,
        );
        fn git_error_exists() -> bool;
        fn git_error_clear();
    }
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    git2::Oid::hash_object(git2::ObjectType::Blob, b"").unwrap(); // (libgit2 is set up)
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let (mut sorted, mut refused) = (0, 0);
    for length in [0, 1, 2, 63, 64, 65, 600, 3000, 40_000_u32] {
        let mut any = |below: u32| (0..length).map(|_| random.below(below as usize) as u32).collect::<Vec<_>>();
        let kinds = [
            ("sorted", (0..length).collect()),
            ("reversed", (0..length).rev().collect()),
            ("random", any(length * 4 + 1)),
            ("many equal ones", any(5)),
            ("three sorted parts", (0..length).map(|at| at % (length / 3 + 1)).collect()),
        ];
        for (kind, keys) in kinds {
            let items: Vec<Item> = keys.into_iter().zip(0..).map(|(key, place)| Item { key, place }).collect();
            let mut expected = items.clone();
            expected.sort();
            // (piece 0: every one is refused)
            for piece in 0.. {
                let mut list: Vec<*const Item> = items.iter().map(std::ptr::from_ref).collect();
                // SAFETY: no conditions (it also makes this thread's place for errors, while there is memory)
                unsafe { git_error_clear() };
                // SAFETY: the list has this length, and its items are alive
                let sort = || unsafe {
                    git__tsort_r(list.as_mut_ptr(), list.len(), compare, std::ptr::null_mut());
                    git_error_exists()
                };
                let (has_error, refusal) = match piece {
                    0 => allocator::without_any(sort),
                    _ => allocator::without_piece(piece, None, || true, sort),
                };
                // SAFETY: as above
                let order: Vec<Item> = list.iter().map(|item| unsafe { **item }).collect();
                assert!(order == expected, "{length}, {kind}, piece {piece}");
                assert!(!has_error, "{length}, {kind}, piece {piece}");
                // (a list of 64 is the shortest that is sorted in parts)
                assert!(piece > 0 || length < 64 || refusal.is_some(), "{length}, {kind}: no memory was asked for");
                sorted += 1;
                refused += usize::from(refusal.is_some());
                if piece > 0 && refusal.is_none() {
                    break;
                }
            }
        }
    }
    println!("EVIDENCE|{sorted} lists sorted, {refused} without some of the memory");
}

/// A new folder for a test of this program.
fn common_folder(name: &str) -> std::path::PathBuf {
    let folder = std::env::temp_dir().join(format!("sgd-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// A list of edits: the paths that go, and what comes (name, stage, a byte for the id, the mode).
type Come = (String, u16, u8, u32);

impl Index {
    /// What comes, each with its name; the entries point to the names.
    fn raw_entries(come: &[Come]) -> (Vec<CString>, Vec<Entry>) {
        let names: Vec<CString> = come.iter().map(|(name, ..)| CString::new(name.as_str()).unwrap()).collect();
        let entry = |(name, (_, stage, id, mode)): (&CString, &Come)| {
            let id = [*id; 32];
            let numbers = [3, 4, *mode, 5, 6, u32::from(id[0])];
            Entry {
                times: [9, 8, 7, 6],
                numbers,
                kind: 1,
                id,
                flags: stage << 12,
                flags_extended: 0,
                path: name.as_ptr(),
            }
        };
        let entries = names.iter().zip(come).map(entry).collect();
        (names, entries)
    }

    /// The edits in one pass.
    fn edit(&self, gone: &[String], come: &[Come]) -> c_int {
        let gone: Vec<CString> = gone.iter().map(|path| CString::new(path.as_str()).unwrap()).collect();
        let gone: Vec<*const c_char> = gone.iter().map(|path| path.as_ptr()).collect();
        let (_names, entries) = Index::raw_entries(come);
        let come: Vec<*const Entry> = entries.iter().map(std::ptr::from_ref).collect();
        // SAFETY: the lists have these lengths, and what they point to outlives the call
        unsafe { git_index__edit(self.0, gone.as_ptr(), gone.len(), come.as_ptr(), come.len()) }
    }

    /// The same edits one by one: all that goes first, or path by path.
    fn edit_singly(&self, gone: &[String], come: &[Come], path_by_path: bool, order: impl Fn(&str) -> String) {
        let take_out = |path: &String| {
            let path = CString::new(path.as_str()).unwrap();
            // SAFETY: the index and the name live
            unsafe {
                git_index_conflict_remove(self.0, path.as_ptr());
                git_index_remove(self.0, path.as_ptr(), 0);
            }
        };
        let (_names, entries) = Index::raw_entries(come);
        // (the pass forgets the trees of both spellings of a name: an entry that is there in another one goes before the add)
        // SAFETY: as above
        let enter = |entry: &Entry| unsafe {
            let stage = c_int::from(entry.flags >> 12 & 3);
            let there = git_index_get_bypath(self.0, entry.path, stage);
            if !there.is_null() && CStr::from_ptr((*there).path) != CStr::from_ptr(entry.path) {
                assert_eq!(git_index_remove(self.0, entry.path, stage), 0);
            }
            assert_eq!(git_index_add(self.0, entry), 0);
        };
        if !path_by_path {
            gone.iter().for_each(take_out);
            entries.iter().for_each(enter);
            return;
        }
        let mut paths: Vec<String> = gone.iter().chain(come.iter().map(|one| &one.0)).map(|path| order(path)).collect();
        paths.sort();
        paths.dedup();
        for path in paths {
            gone.iter().filter(|gone| order(gone) == path).for_each(take_out);
            entries.iter().zip(come).filter(|(_, one)| order(&one.0) == path).for_each(|(entry, _)| enter(entry));
        }
    }

    /// Where each entry is, and its name and stage.
    fn places(&self) -> Vec<(*const Entry, String)> {
        // SAFETY: as above
        let at = |at| unsafe { git_index_get_byindex(self.0, at) };
        let named = |entry: *const Entry| (entry, shown(unsafe { &*entry }).rsplit_once(' ').unwrap().0.to_string());
        (0..unsafe { git_index_entrycount(self.0) }).map(|n| named(at(n))).collect()
    }

    /// The file that is written.
    fn written(&self, folder: &std::path::Path) -> Vec<u8> {
        let path = folder.join("written");
        let name = CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: as above
        unsafe {
            assert_eq!(git_index__set_path(self.0, name.as_ptr(), 1), 0);
            assert_eq!(git_index_write(self.0), 0);
        }
        std::fs::read(&path).unwrap()
    }
}

/// Whether one of the names is a folder of the other.
fn is_folder_of(a: &str, b: &str) -> bool {
    b.strip_prefix(a).is_some_and(|rest| rest.starts_with('/'))
        || a.strip_prefix(b).is_some_and(|rest| rest.starts_with('/'))
}

/// What an index remembers of its trees, for the entries in `folder`: some of the trees, and none that holds a conflict.
fn remembered(
    entries: &[(String, u16, u8, u16)],
    folder: &str,
    id_length: usize,
    random: &mut Random,
) -> (Vec<u8>, bool) {
    let inside: Vec<_> = entries.iter().filter_map(|entry| Some((entry.0.strip_prefix(folder)?, entry.1))).collect();
    let mut folders: Vec<&str> = inside.iter().filter_map(|(name, _)| Some(name.split_once('/')?.0)).collect();
    folders.sort_by_key(|name| (name.len(), name.to_string()));
    folders.dedup();
    let mut is_known = inside.iter().all(|(_, stage)| *stage == 0) && random.below(5) > 0;
    let mut below = Vec::new();
    for name in &folders {
        let (bytes, known) = remembered(entries, &format!("{folder}{name}/"), id_length, random);
        below.extend(bytes);
        is_known &= known;
    }
    let count = if is_known { inside.len().to_string() } else { "-1".to_string() };
    let name = folder.trim_end_matches('/').rsplit('/').next().unwrap();
    let mut bytes = format!("{name}\0{count} {}\n", folders.len()).into_bytes();
    if is_known {
        bytes.extend(vec![random.below(255) as u8 + 1; id_length]);
    }
    bytes.extend(below);
    (bytes, is_known)
}

/// Many edits in one pass (patch 156) leave the file that the same edits leave one by one, byte for byte, and each lookup gets the
/// same answer: random indexes of both formats, with conflicts, with names that are the beginning of others, with what is
/// remembered of the trees and the other extensions, where capitals count and where they don't. An entry that stays is the same
/// one. Where the pass refuses there is a reason for it, and the index is as it was.
#[test]
fn edits_in_one_pass_leave_the_file_that_single_edits_leave() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let folder = common_folder("index_edits");
    let (mut done, mut refused, mut trees, mut entered, mut passed_by) = ([0; 4], 0, 0, 0, 0);
    for seed in 0..1_600u64 {
        let mut random = Random(seed * 104_729 + 11);
        let format = [git2::ObjectFormat::Sha1, git2::ObjectFormat::Sha256][seed as usize % 2];
        let ignore_case = seed / 2 % 2 == 1;
        let order = |name: &str| if ignore_case { name.to_ascii_lowercase() } else { name.to_string() };
        let is_odd = random.below(6) == 0;
        let mut entries: Vec<(String, u16, u8, u16)> = Vec::new();
        for _ in 0..random.below(60) {
            let (name, id) = (name(&mut random), random.below(255) as u8 + 1);
            // (as in an index that Git wrote: a name once, and no file where there is a folder)
            if !is_odd
                && entries
                    .iter()
                    .any(|one| order(&one.0) == order(&name) || is_folder_of(&order(&one.0), &order(&name)))
            {
                continue;
            }
            match random.below(4) {
                0 => {
                    let stages = 1 + random.below(7) as u16;
                    entries.extend(
                        (1..=3).filter(|stage| stages >> (stage - 1) & 1 == 1).map(|at| (name.clone(), at, id, 0)),
                    );
                }
                _ => entries.push((name, 0, id, [0, 0, 0x4000, 0x2000][random.below(4)])),
            }
        }
        // (between the place of the name's stage 1 and the file below it stand its other stages)
        let behind = (is_odd && random.below(2) == 0).then(|| name(&mut random));
        if let Some(name) = &behind {
            entries.retain(|one| order(&one.0) != order(name));
            entries.extend([(name.clone(), 2, 7, 0), (name.clone(), 3, 7, 0), (format!("{name}/x"), 1, 7, 0)]);
        }
        entries.sort();
        entries.dedup_by_key(|entry| (entry.0.clone(), entry.1));
        let id_length = if format == git2::ObjectFormat::Sha1 { 20 } else { 32 };
        let mut after = Vec::new();
        if !is_odd && random.below(3) > 0 {
            after.extend(extension(b"TREE", &remembered(&entries, "", id_length, &mut random).0));
            trees += 1;
        }
        if random.below(4) == 0 {
            after.extend(extension(b"NAME", b"old name\0one\0\0"));
        }
        if random.below(4) == 0 {
            after.extend(extension(b"UNTR", b"of another program"));
        }
        let bytes = file_with(format, &entries, &after);

        // the edits: names that are there, in any spelling where capitals don't count, and others
        let mut some_name = || match random.below(4) {
            0 => name(&mut random),
            _ if entries.is_empty() => name(&mut random),
            at => {
                let name = &entries[random.below(entries.len())].0;
                if ignore_case && at == 1 { name.to_ascii_uppercase() } else { name.clone() }
            }
        };
        let mut gone: Vec<String> = (0..seed % 23).map(|_| some_name()).collect();
        let mut come: Vec<String> = (0..seed % 19).map(|_| some_name()).collect();
        come.extend(gone.iter().filter(|name| name.len() % 3 > 0).cloned());
        gone.sort_by_key(|name| order(name));
        gone.dedup_by_key(|name| order(name));
        let modes = [0o100644, 0o100644, 0o100755, 0o120000, 0o160000];
        let mut come: Vec<Come> = come
            .into_iter()
            .map(|name| {
                (name, random.below(9).saturating_sub(5) as u16, random.below(255) as u8 + 1, modes[random.below(5)])
            })
            .collect();
        if let Some(name) = &behind {
            gone.retain(|path| order(path) != order(name) && !is_folder_of(&order(path), &order(name)));
            come.retain(|one| order(&one.0) != order(name) && !is_folder_of(&order(&one.0), &order(name)));
            come.push((name.clone(), 1, 9, 0o100644));
        }
        come.sort_by_key(|one| (order(&one.0), one.1));
        come.dedup_by_key(|one| (order(&one.0), one.1));

        let map_after = [0, c_int::MAX, 1 + random.below(12) as c_int][random.below(3)];
        let read = || {
            let (index, error) = Index::read_as(format, &bytes, map_after, ignore_case);
            assert_eq!(error, 0, "seed {seed}");
            index
        };
        let (once, singly) = (read(), [read(), read()]);
        let what =
            format!("seed {seed}, capitals {ignore_case}, map {map_after}: {entries:?}, gone {gone:?}, come {come:?}");
        let before = once.places();
        let answer = once.edit(&gone, &come);
        if answer != 0 {
            let is_equal = |a: &str, b: &str| order(a) == order(b);
            let kept: Vec<_> = entries.iter().filter(|one| !gone.iter().any(|path| is_equal(path, &one.0))).collect();
            let is_twice = |name: &str, stage: u16| {
                entries.iter().filter(|one| one.1 == stage && is_equal(&one.0, name)).count() > 1
            };
            let is_in_the_way = |one: &Come| {
                let others =
                    kept.iter().map(|other| (&other.0, other.1)).chain(come.iter().map(|other| (&other.0, other.1)));
                others.into_iter().any(|(name, stage)| stage == one.1 && is_folder_of(&order(name), &order(&one.0)))
            };
            let has_reason = gone.iter().any(|name| (0..4).any(|stage| is_twice(name, stage)))
                || come.iter().any(|one| is_twice(&one.0, one.1) || is_in_the_way(one));
            assert!(answer == 1 && has_reason, "{answer}, {what}");
            assert!(once.places() == before, "changed, {what}");
            assert!(once.written(&folder) == read().written(&folder), "another file, {what}");
            refused += 1;
            continue;
        }
        for (index, path_by_path) in singly.iter().zip([false, true]) {
            index.edit_singly(&gone, &come, path_by_path, order);
            assert_eq!(once.all(), index.all(), "{path_by_path}, {what}");
        }
        for entry in once.places() {
            let is_new = come.iter().any(|one| order(&format!("{} {}", one.0, one.1)) == order(&entry.1));
            assert!(is_new || before.contains(&entry), "{} is another one, {what}", entry.1);
        }
        for name in entries.iter().map(|one| &one.0).chain(&gone).chain(come.iter().map(|one| &one.0)) {
            for stage in 0..4 {
                let answer = once.ask(name, stage);
                assert!(answer.is_none_or(|entry| once.all().contains(&entry)), "{name}, {what}");
                assert_eq!(once.ask(name, stage), singly[0].ask(name, stage), "{name}, {what}");
            }
        }
        let files = [&once, &singly[0], &singly[1]].map(|index| index.written(&folder));
        assert!(files[0] == files[1] && files[0] == files[2], "another file, {what}");
        done[usize::from(ignore_case) * 2 + seed as usize % 2] += 1;
        entered += come.len();
        passed_by += usize::from(behind.is_some());
    }
    println!(
        "EVIDENCE|{done:?} in one pass, {entered} entered, {refused} refused with a reason, {trees} with trees, {passed_by} passed by"
    );
    assert!(done.iter().all(|count| *count > 100) && refused > 100 && trees > 300 && entered > 2_000);
    // a file below the name that single edits do not see behind its other stages: the pass does not see it either
    assert!(passed_by > 5);
    std::fs::remove_dir_all(&folder).unwrap();
}

/// What the pass refuses, and what is just not that: each row leaves the index as it was, or does its edits.
#[test]
fn edits_in_one_pass_are_refused_whole() {
    unsafe extern "C" {
        fn git_error_last() -> *const *const c_char;
        fn git_error_clear();
    }
    const ONE_BY_ONE: Option<&str> = Some("");
    // (an add of the last of those that come, alone, says whether it is refused, and in which words)
    const AS_ALONE: Option<&str> = Some("as an add alone");
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let folder = common_folder("index_refused_edits");
    let there = [
        ("AB", 0),
        ("Ab", 0),
        ("dir/a", 0),
        ("dir/b/c", 0),
        ("file", 0),
        ("odd", 1),
        ("odd", 2),
        ("odd/x", 0),
        ("z", 0),
    ];
    let bytes = file(&there.map(|(name, stage)| (name.to_string(), stage, 1)));
    let not_in_order = Some("not in the order of the index");
    // (what goes, what comes with its stage, whether capitals count, the words of the refusal)
    type Row<'a> = (&'a [&'a str], &'a [(&'a str, u16, u32)], bool, Option<&'a str>);
    let mode = 0o100644;
    let rows: &[Row<'_>] = &[
        (&["z", "file"], &[], true, not_in_order),
        (&["file", "file"], &[], true, not_in_order),
        (&["FILE", "file"], &[], true, None),
        (&["FILE", "file"], &[], false, not_in_order),
        (&["Z", "file"], &[], true, None),
        (&["Z", "file"], &[], false, not_in_order),
        (&["file"], &[("n", 0, mode), ("m", 0, mode)], true, not_in_order),
        (&["file"], &[("n", 0, mode), ("n", 0, mode)], true, not_in_order),
        (&["file"], &[("n", 2, mode), ("n", 1, mode)], true, not_in_order),
        (&["file"], &[("n", 1, mode), ("n", 2, mode)], true, None),
        (&["file"], &[("N", 0, mode), ("n", 0, mode)], true, None),
        (&["file"], &[("N", 0, mode), ("n", 0, mode)], false, not_in_order),
        (&["file"], &[("m", 0, mode), ("n", 0, 0o040000)], true, Some("invalid entry mode")),
        (&["file"], &[("m", 0, mode), ("n/.git/x", 0, mode)], true, Some("invalid path")),
        (&["file"], &[("n/a", 0, mode), ("n/a/../b", 0, mode)], true, Some("invalid path")),
        (&["file"], &[("n//a", 0, mode)], true, AS_ALONE),
        (&["file"], &[("n", 0, mode), ("n//a", 2, mode)], true, AS_ALONE),
        (&["file"], &[("n/", 0, mode)], true, AS_ALONE),
        (&["file"], &[("", 0, mode)], true, AS_ALONE),
        (&["file"], &[("C:", 0, mode)], true, if cfg!(windows) { Some("invalid path: 'C:'") } else { AS_ALONE }),
        // a file where the index has a folder, and the other way round
        (&["file"], &[("dir", 0, mode)], true, ONE_BY_ONE),
        (&["file"], &[("dir/b", 0, mode)], true, ONE_BY_ONE),
        (&["file"], &[("dir", 1, mode)], true, None),
        (&["dir/a", "file"], &[("dir", 0, mode)], true, ONE_BY_ONE),
        (&["dir/a", "dir/b/c"], &[("dir", 0, mode)], true, None),
        (&["z"], &[("file/x", 0, mode)], true, ONE_BY_ONE),
        (&["z"], &[("file/x/y", 0, mode)], true, ONE_BY_ONE),
        (&["z"], &[("file/x/y", 3, mode)], true, None),
        (&["file"], &[("file/x/y", 0, mode)], true, None),
        (&["z"], &[("FILE/x", 0, mode)], true, None),
        (&["z"], &[("FILE/x", 0, mode)], false, ONE_BY_ONE),
        // among those that come
        (&["z"], &[("n", 0, mode), ("n-1", 0, mode), ("n/x", 0, mode)], true, ONE_BY_ONE),
        (&["z"], &[("n/x", 0, mode), ("n/x/y/z", 0, mode)], true, ONE_BY_ONE),
        (&["z"], &[("n", 1, mode), ("n/x", 0, mode)], true, None),
        // names that are there twice where capitals don't count
        (&["ab"], &[], false, ONE_BY_ONE),
        (&["AB"], &[], true, None),
        (&["z"], &[("ab", 0, mode)], false, ONE_BY_ONE),
        (&["z"], &[("ab", 1, mode)], false, None),
        // nothing to do, and an entry that takes the place of another
        (&["not there"], &[], true, None),
        (&[], &[("file", 0, 0o100755), ("odd", 1, mode)], true, None),
    ];
    for (gone, come, capitals_count, refusal) in rows {
        for map_after in [0, c_int::MAX] {
            let read = || Index::read(&bytes, map_after, !capitals_count).0;
            let (once, singly) = (read(), read());
            let gone: Vec<String> = gone.iter().map(|path| path.to_string()).collect();
            let come: Vec<Come> = come.iter().map(|(name, stage, mode)| (name.to_string(), *stage, 9, *mode)).collect();
            // SAFETY: no conditions, and the words are read before libgit2 is called again
            let asked = |ask: &dyn Fn() -> c_int| unsafe {
                git_error_clear();
                let answer = ask();
                (answer, CStr::from_ptr(*git_error_last()).to_str().unwrap().to_string())
            };
            let alone;
            let refusal = match *refusal {
                AS_ALONE => {
                    let (index, (_names, entries)) = (read(), Index::raw_entries(&come));
                    // SAFETY: the index and the entry live
                    let (answer, words) = asked(&|| unsafe { git_index_add(index.0, entries.last().unwrap()) });
                    alone = words;
                    (answer != 0).then_some(alone.as_str())
                }
                fixed => fixed,
            };
            let (answer, said) = asked(&|| once.edit(&gone, &come));
            let what = format!("{gone:?}, {come:?}, {capitals_count}, map {map_after}: {answer}, {said}");
            match refusal {
                None => {
                    assert_eq!(answer, 0, "{what}");
                    let order = |name: &str| if *capitals_count { name.to_string() } else { name.to_ascii_lowercase() };
                    singly.edit_singly(&gone, &come, false, order);
                }
                Some("") => assert_eq!(answer, 1, "{what}"),
                Some(words) => assert!(answer == -1 && said.contains(words), "{what}"),
            }
            assert_eq!(once.all(), singly.all(), "{what}");
            assert!(once.written(&folder) == singly.written(&folder), "{what}");
        }
    }
    // no path, and no entry
    let (index, _) = Index::read(&bytes, 0, false);
    let nothing = [std::ptr::null::<c_char>()];
    let no_entry = [std::ptr::null::<Entry>()];
    // SAFETY: the lists have these lengths, and that there is nothing in them is what is asked
    unsafe {
        assert_eq!(git_index__edit(index.0, nothing.as_ptr(), 1, std::ptr::null(), 0), -1);
        assert_eq!(git_index__edit(index.0, std::ptr::null(), 0, no_entry.as_ptr(), 1), -1);
        assert_eq!(git_index__edit(index.0, std::ptr::null(), 0, std::ptr::null(), 0), 0);
    }
    assert_eq!(index.all().len(), there.len());
    std::fs::remove_dir_all(&folder).unwrap();
}

/// The object of an entry has to be there where the index belongs to a repository, as for a single add, and an index that belongs
/// to none does not ask.
#[test]
fn an_edit_in_one_pass_asks_for_the_objects_as_an_add_does() {
    let folder = common_folder("index_edit_objects");
    let repo = git2::Repository::init(&folder).unwrap();
    let there = repo.blob(b"content").unwrap();
    let missing = git2::Oid::from_bytes(&[7; 20]).unwrap();
    let never = git2::IndexTime::new(0, 0);
    let entry = |path: &str, mode, id| git2::IndexEntry {
        ctime: never,
        mtime: never,
        dev: 0,
        ino: 0,
        mode,
        uid: 0,
        gid: 0,
        file_size: 0,
        id,
        flags: 0,
        flags_extended: 0,
        path: path.as_bytes().to_vec(),
    };
    let first = [entry("a", 0o100644, there), entry("module", 0o160000, missing)];
    let second = [entry("b", 0o100644, there), entry("c", 0o100644, missing)];
    let names = |index: &git2::Index| index.iter().map(|entry| entry.path).collect::<Vec<_>>();
    let mut index = repo.index().unwrap();
    assert!(index.edit(&[], &first).unwrap());
    assert!(index.edit(&[b"a"], &second).is_err());
    assert_eq!(names(&index), [b"a".to_vec(), b"module".to_vec()]);
    let mut index = git2::Index::new().unwrap();
    assert!(index.edit(&[], &first).unwrap());
    assert!(index.edit(&[b"a"], &second).unwrap());
    assert_eq!(names(&index), [b"b".to_vec(), b"c".to_vec(), b"module".to_vec()]);
    drop((index, repo));
    std::fs::remove_dir_all(&folder).unwrap();
}

/// When memory runs out, the pass leaves the index as it was: with every piece of memory refused in turn, for lists of several
/// lengths, in the list and in the map, and while somebody goes through the entries.
#[test]
fn without_memory_edits_in_one_pass_leave_the_index_as_it_was() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (mut refused, mut edited) = (0, 0);
    for (more, new) in [0, 3, 40].into_iter().flat_map(|more| [0, 1, 5, 90].map(|new| (more, new))) {
        let mut entries: Vec<(String, u16, u8)> = (0..more).map(|n| (format!("n{n:04}"), 0, 1)).collect();
        entries.extend((1..=3).map(|stage| ("conflict".to_string(), stage, 1)));
        entries.extend((0..60).map(|n| (format!("goes{n:02}"), 0, 1)));
        entries.sort();
        let bytes = file(&entries);
        let mut gone: Vec<String> = (0..60).map(|n| format!("goes{n:02}")).collect();
        gone.insert(0, "conflict".to_string());
        let mut come: Vec<Come> = (0..new).map(|n| (format!("new{n:03}"), 0, 2, 0o100644)).collect();
        come.insert(0, ("conflict".to_string(), 0, 2, 0o100644));
        for (is_mapped, is_read) in [(false, false), (true, false), (false, true), (true, true)] {
            for piece in 1.. {
                let (index, error) = Index::read(&bytes, if is_mapped { 0 } else { c_int::MAX }, false);
                assert_eq!(error, 0);
                let mut reader = std::ptr::null_mut();
                if is_read {
                    // SAFETY: the index lives longer than what goes through its entries
                    assert_eq!(unsafe { git_index_iterator_new(&mut reader, index.0) }, 0);
                }
                let before = index.places();
                let (answer, refusal) = allocator::without_piece(piece, None, || true, || index.edit(&gone, &come));
                let what = format!("{more} more, {new} new, map {is_mapped}, reader {is_read}, piece {piece}");
                let after = index.all();
                if answer < 0 {
                    assert!(refusal.is_some(), "{what}");
                    assert_eq!(index.places(), before, "{what}");
                } else {
                    assert_eq!(answer, 0, "{what}");
                    assert!(refusal.is_none(), "a refusal that nobody heard, {what}");
                    assert_eq!(after.len(), more + 1 + new, "{what}");
                    assert!(after.iter().filter(|entry| entry.ends_with(" 0 02")).count() == 1 + new, "{what}");
                }
                for entry in &after {
                    let (name, rest) = entry.split_once(' ').unwrap();
                    let stage = rest.split(' ').next().unwrap().parse().unwrap();
                    assert_eq!(index.ask(name, stage).as_ref(), Some(entry), "{what}");
                }
                assert_eq!(index.ask("goes07", 0).is_some(), answer < 0, "{what}");
                if !reader.is_null() {
                    // SAFETY: as above
                    unsafe { git_index_iterator_free(reader) };
                }
                if refusal.is_none() {
                    edited += 1;
                    break;
                }
                refused += 1;
            }
        }
    }
    println!("EVIDENCE|{edited} edits, {refused} pieces of memory refused, one at a time");
    assert!(refused > 5 * edited);
}
