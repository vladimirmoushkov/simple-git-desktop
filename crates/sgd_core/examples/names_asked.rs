//! For a probe: what it takes on Windows to read all names of a folder, and to ask the disk for some of them one by one.
//!
//!   names_asked <folder> <off|on>
//!
//! All ways by turns, the first round is not counted. `listed_per_question`: so many names are read in the time of one question.
//! `begun_ms`: the first 4 * asked + 1,000 names of the folder are read, and the disk is asked then, as the app does it when a
//! question costs nothing; 0 where the folder has no more names than these.

#[cfg(not(windows))]
fn main() {
    println!("only on Windows");
}

#[cfg(windows)]
fn main() {
    use std::collections::HashSet;
    use std::ffi::{OsStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Path;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, WIN32_FIND_DATAW,
    };

    /// The name as the disk has it, or the number of the error.
    fn asked(folder: &Path, name: &str) -> Result<OsString, i32> {
        let path: Vec<u16> = folder.join(name).as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: a structure of plain numbers, for which zero is a value.
        let mut found: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
        let filter = std::ptr::null();
        // SAFETY: the path ends with a zero, and `found` is the structure that this level fills.
        let handle = unsafe {
            let found = std::ptr::from_mut(&mut found).cast();
            FindFirstFileExW(path.as_ptr(), FindExInfoBasic, found, FindExSearchNameMatch, filter, 0)
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(-1));
        }
        // SAFETY: the handle was opened just now.
        unsafe { FindClose(handle) };
        let length = found.cFileName.iter().position(|unit| *unit == 0).unwrap_or(found.cFileName.len());
        Ok(OsString::from_wide(&found.cFileName[..length]))
    }

    /// As the proof of a move reads a folder: each name in small letters against those that are wanted. Of `most` names.
    fn listed(folder: &Path, wanted: &HashSet<Vec<u8>>, most: usize) -> usize {
        let mut names = HashSet::new();
        for entry in std::fs::read_dir(folder).unwrap().take(most) {
            let name = entry.unwrap().file_name();
            if name.to_str().is_some_and(|name| wanted.contains(name.to_ascii_lowercase().as_bytes())) {
                names.insert(name);
            }
        }
        names.len()
    }

    fn middle(mut times: Vec<f64>) -> f64 {
        times.sort_by(f64::total_cmp);
        times[times.len() / 2]
    }

    let words: Vec<String> = std::env::args().collect();
    let (top, scanner) = (Path::new(&words[1]), &words[2]);
    const ROUNDS: usize = 15;
    for (kind, tail) in [("short", ""), ("long", "_and_forty_more_letters_in_the_name_of_it")] {
        for count in [1_000, 10_000, 100_000] {
            let folder = top.join(format!("{kind}-{count}"));
            std::fs::create_dir_all(&folder).unwrap();
            let name = |number: usize| format!("file_name_{number:06}{tail}.txt");
            (0..count).for_each(|number| std::fs::write(folder.join(name(number)), b"x\n").unwrap());
            for questions in [10, 100, 256, 1_000] {
                let there: Vec<String> = (0..questions).map(|at| name(at * (count / questions))).collect();
                let missing: Vec<String> = there.iter().map(|name| format!("no_{name}")).collect();
                let wanted: HashSet<Vec<u8>> = there.iter().map(|name| name.as_bytes().to_vec()).collect();
                let first = 4 * questions + 1_000;
                let mut times = [const { Vec::new() }; 4];
                for round in 0..=ROUNDS {
                    for turn in 0..4 {
                        let way = (round + turn) % 4;
                        let all = || {
                            there
                                .iter()
                                .for_each(|name| assert_eq!(asked(&folder, name).as_deref(), Ok(OsStr::new(name))))
                        };
                        let begun = Instant::now();
                        match way {
                            0 => assert_eq!(listed(&folder, &wanted, usize::MAX), questions),
                            1 => all(),
                            2 if count <= first => {}
                            2 => {
                                listed(&folder, &wanted, first);
                                all();
                            }
                            _ => missing.iter().for_each(|name| assert_eq!(asked(&folder, name), Err(2))),
                        }
                        if round > 0 {
                            times[way].push(begun.elapsed().as_secs_f64() * 1000.0);
                        }
                    }
                }
                let [list, ask, begun, miss] = times.map(middle);
                println!(
                    "EVIDENCE|names {kind} in_folder={count} asked={questions} scanner={scanner} list_ms={list:.2} ask_ms={ask:.2} begun_ms={begun:.2} \
                     ask_missing_ms={miss:.2} listed_per_question={:.0}",
                    (ask / questions as f64) / (list / count as f64)
                );
            }
        }
    }
}
