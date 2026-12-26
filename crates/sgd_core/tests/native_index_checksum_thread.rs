//! The number at the end of a large index file is made by a thread of its own while the entries are read (libgit2, patch 93).
//! Every index, right or damaged in whatever way, has to get the same answer as without the thread. This is a program of its
//! own because it sets what counts for the whole process.

use git2::{Index, ObjectFormat};
use sha1::Digest;

unsafe extern "C" {
    /// The size of a file from which the thread is used (`index.c`).
    static mut git_index__checksum_thread_from: usize;
    /// How many threads can be started for it from now on.
    static mut git_index__checksum_threads_to_be_had: i32;
}

const FORMATS: [ObjectFormat; 2] = [ObjectFormat::Sha1, ObjectFormat::Sha256];

fn number(format: ObjectFormat, bytes: &[u8]) -> Vec<u8> {
    match format {
        ObjectFormat::Sha256 => sha2::Sha256::digest(bytes).to_vec(),
        _ => sha1::Sha1::digest(bytes).to_vec(),
    }
}

/// An index file of version 2 with `count` entries.
fn file(format: ObjectFormat, count: usize) -> Vec<u8> {
    let mut out = [b"DIRC".as_slice(), &2u32.to_be_bytes(), &(count as u32).to_be_bytes()].concat();
    let id_length = number(format, b"").len();
    for entry in 0..count {
        let path = format!("folder{:04}/file{entry:07}.txt", entry / 100);
        let begun = out.len();
        for word in [1, 2, 3, 4, 5, 6, 0o100644, 7, 8, 9u32] {
            out.extend(word.to_be_bytes());
        }
        out.extend(&number(format, path.as_bytes())[..id_length]);
        out.extend((path.len() as u16).to_be_bytes());
        out.extend(path.as_bytes());
        // (one to eight zeros, so that an entry's length is a multiple of eight)
        out.resize(begun + (out.len() - begun) / 8 * 8 + 8, 0);
    }
    out.extend(number(format, &out));
    out
}

/// What reading `bytes` gives: the entries, or the words of the refusal.
fn read(format: ObjectFormat, bytes: &[u8], from: usize) -> Result<Vec<(Vec<u8>, String)>, String> {
    // SAFETY: the tests of this program are one function, and no index is read while this is written
    unsafe { git_index__checksum_thread_from = from };
    answer(format, bytes)
}

fn answer(format: ObjectFormat, bytes: &[u8]) -> Result<Vec<(Vec<u8>, String)>, String> {
    let mut index = Index::new_ext(format).unwrap();
    match index.read_from(&mut bytes.to_vec()) {
        Ok(()) => Ok(index.iter().map(|entry| (entry.path, entry.id.to_string())).collect()),
        Err(error) => Err(error.message().to_string()),
    }
}

/// As the app reads it, with `to_be_had` threads: the answer, and how many threads were started.
fn read_as_it_is(format: ObjectFormat, bytes: &[u8], to_be_had: i32) -> (Result<usize, String>, i32) {
    // SAFETY: as above
    unsafe { git_index__checksum_threads_to_be_had = to_be_had };
    let answer = answer(format, bytes).map(|entries| entries.len());
    (answer, to_be_had - unsafe { git_index__checksum_threads_to_be_had })
}

/// A small index has no thread and a large one has. A wrong number is refused in the same words by both, and also where no
/// thread can be started.
fn the_number_is_compared_with_and_without_a_thread() {
    for format in FORMATS {
        for (count, started) in [(2000, 0), (5000, 1)] {
            let mut bytes = file(format, count);
            assert_eq!(bytes.len() >= 256 * 1024, started == 1);
            assert_eq!(read_as_it_is(format, &bytes, 9), (Ok(count), started));
            assert_eq!(read_as_it_is(format, &bytes, 0), (Ok(count), 0));
            *bytes.last_mut().unwrap() ^= 1;
            let words = "invalid data in index - calculated checksum does not match expected";
            assert_eq!(read_as_it_is(format, &bytes, 9), (Err(words.into()), started));
            assert_eq!(read_as_it_is(format, &bytes, 0), (Err(words.into()), 0));
        }
    }
    unsafe { git_index__checksum_threads_to_be_had = i32::MAX };
}

fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").map_or(0, Iterator::count)
}

#[test]
fn a_large_index_gets_the_same_answer_with_a_thread_for_its_number() {
    let before = threads();
    the_number_is_compared_with_and_without_a_thread();
    let mut seen = std::collections::BTreeMap::<String, usize>::new();
    for format in FORMATS {
        let right = file(format, 400);
        let length = number(format, b"").len();
        let both = |what: &str, bytes: &[u8]| {
            let without = read(format, bytes, usize::MAX);
            let with = read(format, bytes, 0);
            assert_eq!(with, without, "{format:?}: {what}");
            with
        };
        assert_eq!(both("as it should be", &right).unwrap().len(), 400);

        // no number (`index.skipHash`)
        let mut none = right.clone();
        let at = none.len() - length;
        none[at..].fill(0);
        assert!(both("no number", &none).is_ok());

        // what is wrong with the entries is said first, as before, whether or not the number is right
        let mut wrong = right.clone();
        *wrong.last_mut().unwrap() ^= 1;
        assert!(both("a wrong number", &wrong).unwrap_err().contains("checksum"));
        let mut entry = right.clone();
        let path = entry.windows(6).position(|part| part == b"folder").unwrap();
        entry[path..path + 5].copy_from_slice(b".git/");
        let of_the_entry = both("a wrong entry and a wrong number", &entry).unwrap_err();
        assert!(!of_the_entry.contains("checksum"), "{of_the_entry}");
        let sum = number(format, &entry[..at]);
        entry[at..].copy_from_slice(&sum);
        assert_eq!(both("a wrong entry and a right number", &entry).unwrap_err(), of_the_entry);

        // damage of every kind, always the same
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below as u64) as usize
        };
        for round in 0..1000 {
            let mut bytes = right.clone();
            match round % 4 {
                0 => bytes.truncate(next(right.len())),
                1 => drop(bytes.drain(next(right.len() / 2)..right.len() / 2 + next(400))),
                2 => bytes[next(12)] ^= 1 << next(8),
                _ => {
                    for _ in 0..=next(3) {
                        let at = next(bytes.len());
                        bytes[at] ^= 1 << next(8);
                    }
                }
            }
            // (for every second one the number fits the damage: only the entries can tell)
            if round % 8 >= 4 && bytes.len() > length {
                let at = bytes.len() - length;
                let sum = number(format, &bytes[..at]);
                bytes[at..].copy_from_slice(&sum);
            }
            let said = both(&format!("round {round}"), &bytes).err().unwrap_or("taken".into());
            *seen.entry(said).or_default() += 1;
        }
    }
    assert!(seen.len() >= 5 && seen.contains_key("taken"), "the damage must be of many kinds: {seen:?}");
    // whoever refuses an index has waited for the thread
    assert_eq!(threads(), before, "threads were left behind");
}

/// How long reading takes with and without the thread, by size. Not a test of anything.
#[test]
#[ignore = "a measurement"]
fn by_size() {
    for format in FORMATS {
        for count in [500, 1000, 2000, 3000, 5000, 7000, 10_000, 20_000, 50_000, 100_000] {
            let bytes = file(format, count);
            let mut index = Index::new_ext(format).unwrap();
            let mut times = [Vec::new(), Vec::new()];
            for _ in 0..41 {
                for (times, from) in times.iter_mut().zip([usize::MAX, 0]) {
                    unsafe { git_index__checksum_thread_from = from };
                    let mut copy = bytes.clone();
                    let begun = std::time::Instant::now();
                    index.read_from(&mut copy).unwrap();
                    times.push(begun.elapsed().as_secs_f64() * 1e3);
                }
            }
            times.iter_mut().for_each(|times| times.sort_by(f64::total_cmp));
            println!(
                "{format:?} {count:6} entries {:6} KiB: alone {:7.3} ms, with a thread {:7.3} ms",
                bytes.len() / 1024,
                times[0][20],
                times[1][20]
            );
        }
    }
}
