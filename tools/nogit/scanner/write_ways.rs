//! Writes many small files in the way it is told, and says how long that took: which of the calls makes a virus scanner wait?
//! Not product code; built with `rustc -O` alone.
//!
//!   write_ways <folder> <files> <threads> files|new files|objects <seed> <step>+<step>+... [again]
//!
//! `prepare` as the only step makes the old files (or the folders of the objects). Each step is what one call or two of the
//! engine do to one file; they are carried out for every file in the order that is given. One line comes out:
//! `ms=<all of it> tenths=<ms of each tenth of the files>`.
//!
//! `<steps>,<steps>`: rounds of one process, each over all the files, and a line for each. `look-keep` leaves its file open for
//! `kept-delete` in a later round.
//!
//! `again`: after its line it waits for a line, and then writes as many other files.

use std::fs::{File, OpenOptions};
use std::io::{Error, Result, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

#[cfg(windows)]
mod system {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetFileInformationByHandle(file: *mut c_void, class: i32, data: *const c_void, size: u32) -> i32;
        fn GetFileInformationByHandleEx(file: *mut c_void, class: i32, data: *mut c_void, size: u32) -> i32;
        fn DeleteFileW(name: *const u16) -> i32;
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
        fn SetFileTime(file: *mut c_void, made: *const u64, read: *const u64, written: *const u64) -> i32;
        fn GetFileTime(file: *mut c_void, made: *mut u64, read: *mut u64, written: *mut u64) -> i32;
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtFlushBuffersFileEx(file: *mut c_void, flags: u32, more: *mut c_void, size: u32, status: *mut [usize; 2]) -> i32;
    }

    pub const DELETE: u32 = 0x0001_0000;
    pub const READ_ATTRIBUTES: u32 = 0x80;
    pub const WRITE_ATTRIBUTES: u32 = 0x100;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    fn answer(done: i32) -> Result<()> {
        if done == 0 { Err(Error::last_os_error()) } else { Ok(()) }
    }

    /// The file itself, a link as the link: with these rights, and everybody else may do what they like.
    pub fn open_as(path: &Path, access: u32) -> Result<File> {
        OpenOptions::new().access_mode(access).share_mode(7).custom_flags(0x0220_0000).open(path)
    }

    pub fn change_time(file: &File) -> Result<i64> {
        let mut info = [0i64; 5]; // FILE_BASIC_INFO
        // SAFETY: the structure has 40 bytes, and so has `info`.
        answer(unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), 0, info.as_mut_ptr().cast(), 40) })?;
        Ok(info[3])
    }

    /// The name goes at once, also of a read-only file.
    pub fn delete_held(file: File) -> Result<()> {
        let flags: u32 = 0x1 | 0x2 | 0x10;
        // SAFETY: FileDispositionInfoEx takes one number of 4 bytes.
        answer(unsafe { SetFileInformationByHandle(file.as_raw_handle(), 21, (&raw const flags).cast(), 4) })
    }

    pub fn delete_by_name(path: &Path) -> Result<()> {
        // SAFETY: a name that ends with 0.
        answer(unsafe { DeleteFileW(wide(path).as_ptr()) })
    }

    pub fn create(path: &Path, reads: bool, deletes: bool, share: u32, readonly: bool) -> Result<File> {
        let access = GENERIC_WRITE | if reads { GENERIC_READ } else { 0 } | if deletes { DELETE } else { 0 };
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).access_mode(access).share_mode(share);
        options.attributes(if readonly { 0x1 } else { 0x80 }).open(path)
    }

    /// What the engine does to each object: its bytes go to the drive, which may keep them in its own memory.
    pub fn write_out(file: &File) -> Result<()> {
        let mut status = [0usize; 2];
        // SAFETY: an open file, no more words (null, 0), and a status block of two words.
        match unsafe { NtFlushBuffersFileEx(file.as_raw_handle(), 1, std::ptr::null_mut(), 0, &mut status) } {
            0 => Ok(()),
            code => Err(Error::other(format!("NtFlushBuffersFileEx: {code:#x}"))),
        }
    }

    pub fn rename(from: &Path, to: &Path) -> Result<()> {
        // SAFETY: names that end with 0. (replace what is there)
        answer(unsafe { MoveFileExW(wide(from).as_ptr(), wide(to).as_ptr(), 0x1 | 0x2) })
    }

    pub fn rename_held(file: &File, to: &Path, replaces: bool) -> Result<()> {
        let name = wide(to);
        // FILE_RENAME_INFO: replaces 1 or 0 (4 bytes, 4 empty), no folder's handle (8), the length of the name (4), the name
        let mut info = vec![0u64; 3 + name.len().div_ceil(4)];
        info[0] = u64::from(replaces);
        info[2] = ((name.len() - 1) * 2) as u64;
        // SAFETY: `info` has room for the name behind its first 20 bytes.
        unsafe { std::ptr::copy_nonoverlapping(name.as_ptr(), info.as_mut_ptr().cast::<u16>().add(10), name.len()) };
        let size = (info.len() * 8) as u32;
        // SAFETY: the structure as it is described above, `size` bytes of it.
        answer(unsafe { SetFileInformationByHandle(file.as_raw_handle(), 3, info.as_ptr().cast(), size) })
    }

    /// The times it has already, set once more.
    pub fn set_times(file: &File) -> Result<()> {
        let (mut read, mut written) = (0u64, 0u64);
        // SAFETY: two numbers of 8 bytes; the first time isn't asked for.
        answer(unsafe { GetFileTime(file.as_raw_handle(), std::ptr::null_mut(), &mut read, &mut written) })?;
        answer(unsafe { SetFileTime(file.as_raw_handle(), std::ptr::null(), &read, &written) })
    }
}

/// Something like it, so that the program and its script can be tried elsewhere. Nothing is measured with it.
#[cfg(not(windows))]
mod system {
    use super::*;
    pub const DELETE: u32 = 0;
    pub const READ_ATTRIBUTES: u32 = 0;
    pub const WRITE_ATTRIBUTES: u32 = 0;
    pub fn open_as(path: &Path, _: u32) -> Result<File> {
        File::open(path)
    }
    pub fn change_time(file: &File) -> Result<i64> {
        file.metadata().map(|_| 0)
    }
    pub fn delete_held(_: File) -> Result<()> {
        Err(Error::other("by its name"))
    }
    pub fn delete_by_name(path: &Path) -> Result<()> {
        std::fs::remove_file(path)
    }
    pub fn create(path: &Path, _: bool, _: bool, _: u32, _: bool) -> Result<File> {
        OpenOptions::new().write(true).create_new(true).open(path)
    }
    pub fn rename(from: &Path, to: &Path) -> Result<()> {
        std::fs::rename(from, to)
    }
    pub fn write_out(file: &File) -> Result<()> {
        file.sync_data()
    }
    pub fn rename_held(_: &File, _: &Path, _: bool) -> Result<()> {
        Err(Error::other("by its name"))
    }
    pub fn set_times(file: &File) -> Result<()> {
        file.metadata().map(|_| ())
    }
}

struct Task {
    top: PathBuf,
    are_objects: bool,
    seed: u64,
    /// what `look-keep` has left open
    kept: Vec<Mutex<Option<File>>>,
}

impl Task {
    fn number(&self, file: usize) -> u64 {
        // (splitmix64: names and contents that look like those of objects)
        let mut z = (file as u64).wrapping_add(self.seed.wrapping_mul(0x1_0000_0001)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn path(&self, file: usize) -> PathBuf {
        if self.are_objects {
            let name = format!("{:016x}{:016x}{:08x}", self.number(file), self.number(file + 1_000_000), file);
            return self.top.join(&name[..2]).join(&name[2..]);
        }
        self.top.join(format!("dir{:03}/sub{}/file{file:05}.txt", file / 100, file % 3))
    }

    fn content(&self, file: usize) -> Vec<u8> {
        if self.are_objects {
            // (as compressed text of that length would be: bytes without a pattern behind the two of its beginning)
            let numbers = (0..40).flat_map(|at| self.number(file * 64 + at).to_le_bytes());
            return [0x78, 0x01].into_iter().chain(numbers).collect();
        }
        let line = |line| format!("file {file} version {} line {line}: the quick brown fox jumps over the lazy dog\n", self.seed);
        (0..8).map(line).collect::<String>().into_bytes()
    }

    /// Every step for one file.
    fn work(&self, file: usize, steps: &[&str]) -> Result<()> {
        let path = self.path(file);
        let number = file;
        let content = self.content(file);
        let beside = path.with_file_name(format!("tmp_{file}"));
        let above = self.top.join(format!("tmp_{file}"));
        let mut open: Option<File> = None;
        let mut is_at = path.clone();
        for step in steps {
            let held = |open: &Option<File>| open.as_ref().map(File::try_clone).unwrap_or(Err(Error::other("no open file")));
            match *step {
                // ---- the old file
                "stat" => drop(path.symlink_metadata()?),
                "look" => {
                    let file = system::open_as(&path, system::DELETE | system::READ_ATTRIBUTES)?;
                    (file.metadata()?, system::change_time(&file)?);
                }
                "look-attributes" => {
                    let file = system::open_as(&path, system::READ_ATTRIBUTES)?;
                    (file.metadata()?, system::change_time(&file)?);
                }
                "look-keep" => {
                    let access = system::DELETE | system::READ_ATTRIBUTES | system::WRITE_ATTRIBUTES;
                    let file = system::open_as(&path, access)?;
                    (file.metadata()?, system::change_time(&file)?);
                    *self.kept[number].lock().unwrap() = Some(file);
                }
                "kept-delete" => {
                    let kept = self.kept[number].lock().unwrap().take();
                    let file = kept.ok_or_else(|| Error::other("not kept open"))?;
                    // (what the engine asks before it deletes: is it still the file that was looked at?)
                    (file.metadata()?, system::change_time(&file)?);
                    if cfg!(windows) { system::delete_held(file)? } else { system::delete_by_name(&path)? }
                }
                "read-open" => drop(system::change_time(&File::open(&path)?)?),
                "read" => drop(std::fs::read(&path)?),
                "held-delete" => {
                    let access = system::DELETE | system::READ_ATTRIBUTES | system::WRITE_ATTRIBUTES;
                    let file = system::open_as(&path, access)?;
                    (file.metadata()?, system::change_time(&file)?);
                    if cfg!(windows) { system::delete_held(file)? } else { system::delete_by_name(&path)? }
                }
                "delete" => system::delete_by_name(&path)?,
                // ---- the new one: how it is made
                "create" => open = Some(system::create(&path, false, false, 7, false)?),
                "create-reads" => open = Some(system::create(&path, true, false, 7, false)?),
                "create-share-3" => open = Some(system::create(&path, false, false, 3, false)?),
                "create-share-0" => open = Some(system::create(&path, false, false, 0, false)?),
                "create-reads-share-3" => open = Some(system::create(&path, true, false, 3, false)?),
                "create-deletes" => open = Some(system::create(&path, false, true, 7, false)?),
                "create-readonly" => open = Some(system::create(&path, true, false, 3, true)?),
                "truncate" => open = Some(File::create(&path)?),
                "temp" => (open, is_at) = (Some(system::create(&beside, false, false, 7, false)?), beside.clone()),
                "temp-deletes" => (open, is_at) = (Some(system::create(&beside, false, true, 7, false)?), beside.clone()),
                "temp-readonly" => (open, is_at) = (Some(system::create(&beside, true, false, 3, true)?), beside.clone()),
                "temp-deletes-readonly" => (open, is_at) = (Some(system::create(&beside, true, true, 3, true)?), beside.clone()),
                "temp-above" => (open, is_at) = (Some(system::create(&above, true, false, 3, false)?), above.clone()),
                "temp-above-readonly" => (open, is_at) = (Some(system::create(&above, true, false, 3, true)?), above.clone()),
                // ---- and what is done with it
                "write" => open.as_mut().ok_or_else(|| Error::other("no open file"))?.write_all(&content)?,
                "write-halves" => {
                    let file = open.as_mut().ok_or_else(|| Error::other("no open file"))?;
                    let (one, other) = content.split_at(content.len() / 2);
                    file.write_all(one)?;
                    file.write_all(other)?;
                }
                "stat-open" => drop(open.as_ref().ok_or_else(|| Error::other("no open file"))?.metadata()?),
                "times" => system::set_times(open.as_ref().ok_or_else(|| Error::other("no open file"))?)?,
                "flush" => held(&open)?.sync_all()?,
                "write-out" => system::write_out(open.as_ref().ok_or_else(|| Error::other("no open file"))?)?,
                "close" => drop(open.take()),
                "rename" => system::rename(&is_at, &path)?,
                "rename-held" | "rename-held-new" => {
                    let file = open.as_ref().ok_or_else(|| Error::other("no open file"))?;
                    let replaces = *step == "rename-held";
                    if cfg!(windows) { system::rename_held(file, &path, replaces)? } else { system::rename(&is_at, &path)? }
                }
                "stat-after" => drop(path.symlink_metadata()?),
                "read-open-after" => drop(File::open(&path)?),
                other => return Err(Error::other(format!("no step {other}"))),
            }
        }
        Ok(())
    }
}

fn main() {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let ([top, files, threads, kind, seed, steps] | [top, files, threads, kind, seed, steps, _]) = &words[..] else {
        panic!("six words or seven: see the head of the source")
    };
    let (files, threads): (usize, usize) = (files.parse().unwrap(), threads.parse().unwrap());
    let kept = (0..files).map(|_| Mutex::new(None)).collect();
    let task = Task { top: PathBuf::from(top), are_objects: kind == "objects", seed: seed.parse().unwrap(), kept };
    if steps == "prepare" {
        for folder in 0..if task.are_objects { 256 } else { 0 } {
            std::fs::create_dir_all(task.top.join(format!("{folder:02x}"))).unwrap();
        }
        for file in 0..if task.are_objects { 0 } else { files } {
            let path = task.path(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            if kind == "files" {
                std::fs::write(&path, task.content(file)).unwrap();
            }
        }
        return;
    }
    if steps.contains(',') {
        return steps.split(',').for_each(|round| write(&task, 0, files, threads, &round.split('+').collect::<Vec<_>>()));
    }
    let steps: Vec<&str> = steps.split('+').collect();
    write(&task, 0, files, threads, &steps);
    if words.len() == 7 {
        std::io::stdin().read_line(&mut String::new()).unwrap();
        write(&task, files, files, threads, &steps);
    }
}

/// `files` files from the number `first` on.
fn write(task: &Task, first: usize, files: usize, threads: usize, steps: &[&str]) {
    let (next, wrong) = (AtomicUsize::new(0), Mutex::new(None));
    let ends: Vec<AtomicUsize> = (0..10).map(|_| AtomicUsize::new(0)).collect();
    let begun = Instant::now();
    if steps == ["one-file"] {
        // (all the contents in one file, as a pack has them)
        let written = File::create(task.top.join("all.pack")).and_then(|file| {
            let mut file = std::io::BufWriter::with_capacity(1 << 17, file);
            (0..files).try_for_each(|number| file.write_all(&task.content(number)))?;
            file.flush()
        });
        written.unwrap();
    } else {
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    loop {
                        let file = next.fetch_add(1, Ordering::Relaxed);
                        if file >= files || wrong.lock().unwrap().is_some() {
                            return;
                        }
                        if let Err(error) = task.work(first + file, steps) {
                            *wrong.lock().unwrap() = Some(format!("{}: {error}", task.path(first + file).display()));
                        }
                        ends[file * 10 / files].fetch_max(begun.elapsed().as_micros() as usize, Ordering::Relaxed);
                    }
                });
            }
        });
    }
    let all = begun.elapsed().as_micros() as f64 / 1000.0;
    if let Some(error) = wrong.into_inner().unwrap() {
        eprintln!("{error}");
        std::process::exit(1);
    }
    let mut last = 0;
    let tenths = ends.iter().map(|end| {
        let end = end.load(Ordering::Relaxed);
        let took = end.saturating_sub(last);
        last = last.max(end);
        format!("{:.0}", took as f64 / 1000.0)
    });
    println!("ms={all:.1} tenths={}", tenths.collect::<Vec<_>>().join(","));
}
